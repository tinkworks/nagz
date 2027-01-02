//! `unused_self`: a method of an `impl` that doesn't use its `self`.

use super::super::{Sink, bare};
use super::facts::{Facts, Import};
use super::is_stub;
use crate::gated::{Candidate, Via, When, exportable_method, in_modules};
use crate::outline::type_path;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, HasName, HasVisibility};
use ra_ap_syntax::{NodeOrToken, SyntaxKind, SyntaxNode, SyntaxToken, TextSize};

const MESSAGE: &str = "unused `self` argument";

/// Run the lint on a function `node`. One that only the crate can tell is exported is for [`candidates`].
pub(super) fn check(node: &SyntaxNode, config: &Config, sink: &mut Sink<'_>) {
    let Some((function, imp, start)) = without_self(node) else { return };
    if config.items.avoid_breaking_exported_api && may_be_exported(&function, &imp) {
        return;
    }
    sink(Lint::UnusedSelf, node, start, MESSAGE.into());
}

/// The methods of the `impl` `item` that its file doesn't tell whether they are exported: [`crate::gated`] does, by their type.
pub(crate) fn candidates(item: &SyntaxNode, out: &mut Vec<Candidate>) {
    let Some(imp) = ast::Impl::cast(item.clone()).filter(|i| i.trait_().is_none()) else { return };
    for method in imp.assoc_item_list().into_iter().flat_map(|l| l.assoc_items()) {
        let node = method.syntax();
        if !matches!(method, ast::AssocItem::Fn(_)) || !exportable_method(node) {
            continue;
        }
        let Some((function, imp, start)) = without_self(node) else { continue };
        // The file has reported the others.
        if may_be_exported(&function, &imp) {
            let of = type_path(imp.self_ty());
            if of.is_empty() {
                return;
            }
            out.push(Candidate {
                lint: Lint::UnusedSelf,
                node: node.clone(),
                start,
                message: MESSAGE.into(),
                when: When::AvoidsBreaking,
                via: Via::Method(of),
                traits: Vec::new(),
                asks: None,
                hides: Vec::new(),
                unbuilt: None,
                spare: true,
            });
        }
    }
}

/// The method `node` of an `impl` of no trait, when it doesn't use its `self`, with that `impl` and where the `self` is.
fn without_self(node: &SyntaxNode) -> Option<(ast::Fn, ast::Impl, TextSize)> {
    let function = ast::Fn::cast(node.clone())?;
    let imp = node.parent().filter(|p| p.kind() == SyntaxKind::ASSOC_ITEM_LIST)?.parent().and_then(ast::Impl::cast)?;
    // An `async` one uses its `self` in what `async` makes of it.
    if imp.trait_().is_some() || function.async_token().is_some() {
        return None;
    }
    let self_param = function.param_list()?.self_param()?;
    let body = function.body()?;
    (!is_stub(&body) && !uses_self(body.syntax())).then(|| (function, imp, crate::source::head_start(self_param.syntax())))
}

/// Does `body` mention the `self` of the method? Any `self` token that isn't the start of a path (`self::f()`), and a format
/// string that has `{self`, which captures it; the tokens of a macro too, as they may be used by it.
fn uses_self(body: &SyntaxNode) -> bool {
    crate::work::counted(body.descendants_with_tokens()).filter_map(NodeOrToken::into_token).any(|t| match t.kind() {
        SyntaxKind::SELF_KW => !starts_a_path(&t),
        // One that is an expression captures nothing.
        SyntaxKind::STRING | SyntaxKind::BYTE_STRING => {
            t.text().contains("{self") && t.parent().is_none_or(|p| p.kind() != SyntaxKind::LITERAL)
        }
        _ => false,
    })
}

/// Is `token`, a `self`, the first segment of a longer path: `self::helper`?
fn starts_a_path(token: &SyntaxToken) -> bool {
    std::iter::successors(token.next_token(), SyntaxToken::next_token)
        .find(|t| !t.kind().is_trivia())
        .is_some_and(|t| t.kind() == SyntaxKind::COLON2)
}

/// Could the method be exported from the crate, as clippy's `effective_visibilities` says? One that isn't plain `pub` is not;
/// one that is, is when its type is, and a type that is declared beside the `impl` with no plain `pub` is not exported. Where this
/// doesn't know the type, it says that the method may be.
fn may_be_exported(function: &ast::Fn, imp: &ast::Impl) -> bool {
    if !is_pub(function.visibility()) {
        return false;
    }
    let Some(ast::Type::PathType(ty)) = imp.self_ty() else { return true };
    let Some(name) = ty.path().and_then(|p| p.segment()).and_then(|s| s.name_ref()).map(|n| bare(n.text()).to_string()) else {
        return true;
    };
    if ty.path().is_some_and(|p| p.qualifier().is_some()) {
        return true;
    }
    let facts = super::facts::of(function.syntax());
    let all: Vec<&SyntaxNode> = facts.declared.get(&name).into_iter().flatten().collect();
    // One of another scope may be another type of the name than what a `use` beside the `impl` gives. An `impl` in a body, which the
    // crate isn't asked about, sees those of the scopes around it; without any there, each of the file's may be its type.
    let in_a_body = !in_modules(imp.syntax());
    let scopes = imp.syntax().ancestors().skip(1).take(if in_a_body { usize::MAX } else { 1 });
    let mut near = scopes.map(|s| all.iter().copied().filter(|n| n.parent().as_ref() == Some(&s)).collect::<Vec<_>>());
    let declared = near.find(|found| !found.is_empty()).unwrap_or(if in_a_body { all.clone() } else { Vec::new() });
    if declared.is_empty() && !in_a_body && imports_a_private_type(imp.syntax(), &name, &facts) {
        return false;
    }
    // An alias is the type that it names, which isn't read here.
    if declared.is_empty() || declared.iter().any(|n| n.kind() == SyntaxKind::TYPE_ALIAS) {
        return true;
    }
    // A type in a private module is out of reach unless something re-exports it: a `pub use` of its name, or a glob of a
    // module that it is in, or a module of another file.
    let reexported = |ty: &SyntaxNode| {
        facts.any_out_of_line
            || facts.pub_use_words.contains(&name)
            || ty.ancestors().filter_map(ast::Module::cast).filter_map(|m| m.name()).any(|m| facts.glob_use_words.contains(bare(m.text())))
    };
    declared.iter().any(|n| {
        let public = ast::AnyHasVisibility::cast((*n).clone()).is_some_and(|d| is_pub(d.visibility()));
        let in_private = n.ancestors().filter_map(ast::Module::cast).any(|m| !is_pub(m.visibility()));
        // Nothing names a type that is in a body from outside of it.
        public && in_modules(n) && (!in_private || reexported(n))
    })
}

/// Does a `use` beside `imp`, an `impl` in a module that declares no `name`, give that name to a type of the file with no plain `pub`,
/// which no `pub use` can hand on? Only a path that starts in `self` or `super` is followed, through the modules written in the file: in
/// the 2015 edition another starts at the crate's root. Every `use` of the name there has to say so, as a `cfg` may choose between them.
fn imports_a_private_type(imp: &SyntaxNode, name: &str, facts: &Facts) -> bool {
    let Some(here) = imp.parent() else { return false };
    let mut beside = facts.imports(name).iter().filter(|i| i.scope == here).peekable();
    beside.peek().is_some() && beside.all(|import| !facts.a_glob_may_stand_in(&import.item, &here) && names_a_private_type(import, facts))
}

/// Is what `import` names a type of the file with no plain `pub`, in each place where the file declares it?
fn names_a_private_type(import: &Import, facts: &Facts) -> bool {
    let path = import.path.names();
    let Some((name, modules)) = path.split_last() else { return false };
    let ups = modules.iter().take_while(|m| matches!(**m, "self" | "super")).count();
    let (start, modules) = modules.split_at(ups);
    let outer = |scope: SyntaxNode| scope.parent().filter(|m| m.kind() == SyntaxKind::MODULE)?.parent();
    let start = start.iter().filter(|m| **m == "super").try_fold(import.scope.clone(), |scope, _| outer(scope));
    // A module of the path may be a file too, under another `cfg`.
    let Some(start) = start.filter(|_| ups > 0 && (modules.is_empty() || !facts.any_out_of_line)) else { return false };
    let is_there = |ty: &&SyntaxNode| {
        let scope = modules.iter().rev().try_fold(ty.parent()?, |scope, module| {
            let named = ast::Module::cast(scope.parent()?)?.name()?;
            (bare(named.text()) == *module).then(|| outer(scope)).flatten()
        });
        (scope? == start).then_some(())
    };
    let types: Vec<&SyntaxNode> = facts.declared.get(*name).into_iter().flatten().filter(|ty| is_there(ty).is_some()).collect();
    !types.is_empty()
        && types.iter().all(|ty| {
            let public = ast::AnyHasVisibility::cast((*ty).clone()).is_some_and(|d| is_pub(d.visibility()));
            // A `use` beside the type may give its name under another `cfg`, and an alias is the type that it names.
            let or_another = facts.imports(name).iter().any(|i| Some(&i.scope) == ty.parent().as_ref());
            let or_another = or_another || ty.parent().is_some_and(|scope| facts.a_glob_may_stand_in(ty, &scope));
            let on_the_path = ty.ancestors().filter(|a| a.kind() == SyntaxKind::MODULE).take(modules.len());
            let or_another =
                or_another || on_the_path.zip(modules.iter().rev()).any(|(m, name)| another_may_stand_in(&m, name, &types, facts));
            !public && !or_another && ty.kind() != SyntaxKind::TYPE_ALIAS
        })
}

/// May `module`, named `name`, be left out of a build in which something else beside it gives that name: a glob, a `use` of the name, or
/// a module of the name with none of `types` in it, which may hand on a type of another place?
fn another_may_stand_in(module: &SyntaxNode, name: &str, types: &[&SyntaxNode], facts: &Facts) -> bool {
    let Some(scope) = module.parent().filter(|_| super::under::may_be_left_out(module)) else { return false };
    let named = |m: &SyntaxNode| ast::Module::cast(m.clone()).and_then(|m| m.name()).is_some_and(|n| bare(n.text()) == name);
    let has_one = |m: &SyntaxNode| types.iter().any(|ty| ty.ancestors().any(|a| a == *m));
    facts.a_glob_may_stand_in(module, &scope)
        || facts.imports(name).iter().any(|i| i.scope == scope)
        || crate::work::counted(scope.children()).any(|m| named(&m) && !has_one(&m))
}

/// Is `visibility` a plain `pub`?
fn is_pub(visibility: Option<ast::Visibility>) -> bool {
    visibility.is_some_and(|v| v.syntax().children().next().is_none())
}

#[cfg(test)]
mod tests {
    use super::super::super::tests::places;
    use crate::{Config, Level, Lint, lint_source};
    use ra_ap_syntax::{Edition, SourceFile, SyntaxKind};

    fn unused(text: &str) -> Vec<(u32, u32)> {
        places(Lint::UnusedSelf, text)
    }

    #[test]
    fn a_method_that_does_not_use_self_is_found_at_the_self() {
        assert_eq!(unused("struct S;\nimpl S {\n    fn f(&self) {}\n}\n"), [(3, 10)]);
        assert_eq!(unused("struct S;\nimpl S { fn f(&mut self) {} }\n"), [(2, 15)]);
        assert_eq!(unused("struct S;\nimpl S { fn f(self) {} }\n"), [(2, 15)]);
        assert_eq!(unused("struct S;\nimpl S { fn f(mut self) {} }\n"), [(2, 15)]);
        assert_eq!(unused("struct S;\nimpl S { fn f<'a>(&'a self) {} }\n"), [(2, 19)]);
        assert_eq!(unused("struct S;\nimpl S { fn f(self: &Self) {} }\n"), [(2, 15)]);
        assert_eq!(unused("struct S;\nimpl S { fn f(self: Box<Self>, x: u8) {} }\n"), [(2, 15)]);
        assert_eq!(unused("struct S;\nimpl<T> S<T> { fn f(&self) -> u8 { Self::K } }\n"), [(2, 21)]);
    }

    #[test]
    fn a_method_that_uses_it_is_not() {
        assert_eq!(unused("struct S;\nimpl S { fn f(&self) { self.x; } }\n").len(), 0);
        assert_eq!(unused("struct S;\nimpl S { fn f(&self) { let _ = || self.x; } }\n").len(), 0);
        assert_eq!(unused("struct S;\nimpl S { fn f(&self) { g(self); } }\n").len(), 0);
        assert_eq!(unused("struct S;\nimpl S { fn f(self) { drop(self); } }\n").len(), 0);
        assert_eq!(unused("struct S;\nimpl S { fn f(&self) { m!(self); } }\n").len(), 0);
        assert_eq!(unused("struct S;\nimpl S { fn f(&self) { dbg!(self); } }\n").len(), 0);
        assert_eq!(unused("struct S;\nimpl S { fn f(&self) { println!(\"{self:?}\"); } }\n").len(), 0);
        assert_eq!(unused("struct S;\nimpl S { fn f(&self) -> &str { \"{self:?}\" } }\n").len(), 1);
        assert_eq!(unused("struct S;\nimpl S { fn f(&self) { match self { _ => () } } }\n").len(), 0);
    }

    #[test]
    fn a_path_that_starts_in_the_module_is_no_use() {
        assert_eq!(unused("struct S;\nimpl S { fn f(&self) { self::g() } }\n").len(), 1);
        assert_eq!(unused("struct S;\nimpl S { fn f(&self) { self::g(self) } }\n").len(), 0);
    }

    #[test]
    fn what_is_not_a_method_of_an_impl_is_not() {
        assert_eq!(unused("struct S;\nimpl S { fn f() {} fn g(_: &Self) {} }\n").len(), 0);
        assert_eq!(unused("trait T { fn f(&self) {} }\n").len(), 0);
        assert_eq!(unused("struct S;\nimpl T for S { fn f(&self) {} }\n").len(), 0);
        assert_eq!(unused("fn f() {}\n").len(), 0);
        assert_eq!(unused("struct S;\nimpl S { fn f(&self); }\n").len(), 0);
        assert_eq!(unused("struct S;\nimpl S { async fn f(&self) {} }\n").len(), 0);
        assert_eq!(unused("struct S;\nimpl S { fn f(&self) { fn inner() {} } }\n").len(), 1);
    }

    #[test]
    fn a_stub_is_left_alone() {
        assert_eq!(unused("struct S;\nimpl S { fn f(&self) { todo!() } }\n").len(), 0);
        assert_eq!(unused("struct S;\nimpl S { fn f(&self) { unimplemented!(); } }\n").len(), 0);
        assert_eq!(unused("struct S;\nimpl S { fn f(&self) { let _ = 1; todo!(); } }\n").len(), 0);
        assert_eq!(unused("struct S;\nimpl S { fn f(&self) { todo!(); let _ = 1; } }\n").len(), 1);
    }

    #[test]
    fn a_method_that_may_be_exported_is_left_alone() {
        assert_eq!(unused("pub struct S;\nimpl S { pub fn f(&self) {} }\n").len(), 0);
        assert_eq!(unused("pub enum S {}\nimpl S { pub fn f(&self) {} }\n").len(), 0);
        // Not declared here: what the type is, is not known.
        assert_eq!(unused("impl S { pub fn f(&self) {} }\n").len(), 0);
        assert_eq!(unused("impl a::S { pub fn f(&self) {} }\n").len(), 0);
        // Not `pub`.
        assert_eq!(unused("pub struct S;\nimpl S { fn f(&self) {} }\n").len(), 1);
        assert_eq!(unused("pub struct S;\nimpl S { pub(crate) fn f(&self) {} }\n").len(), 1);
        assert_eq!(unused("pub struct S;\nimpl S { pub(super) fn f(&self) {} }\n").len(), 1);
        // A type in a private module is not exported unless something re-exports it.
        assert_eq!(unused("mod m { pub struct S; impl S { pub fn f(&self) {} } }\n").len(), 1);
        assert_eq!(unused("mod m { pub struct S; impl S { pub fn f(&self) {} } }\npub use m::S;\n").len(), 0);
        // What a private module of a file of its own has, the crate says: nothing here hands on what it may name.
        assert_eq!(unused("mod m { pub struct S; impl S { pub fn f(&self) {} } }\nmod other;\n").len(), 1);
        assert_eq!(unused("mod m { pub struct S; impl S { pub fn f(&self) {} } }\npub use m::*;\nmod other;\n").len(), 0);
        assert_eq!(unused("pub mod m { pub struct S; impl S { pub fn f(&self) {} } }\n").len(), 0);
        // An alias is another type.
        assert_eq!(unused("pub struct T;\ntype S = T;\nimpl S { pub fn f(&self) {} }\n").len(), 0);
        // The type is not `pub`.
        assert_eq!(unused("struct S;\nimpl S { pub fn f(&self) {} }\n").len(), 1);
        assert_eq!(unused("pub(crate) struct S;\nimpl S { pub fn f(&self) {} }\n").len(), 1);
    }

    #[test]
    fn a_private_type_that_a_use_beside_the_impl_names_is_not_exported() {
        // What the file alone says: the crate's pass finds the most of the others, but where a macro may write a `pub use`.
        let there = |ty: &str, import: &str| {
            let text = format!("{ty}\nmod z {{ {import} impl Q {{ pub fn f(&self) {{}} }} }}\n");
            let file = SourceFile::parse(&text, Edition::Edition2021);
            assert_eq!(file.errors(), [], "{text}");
            let method = file.syntax_node().descendants().find(|n| n.kind() == SyntaxKind::FN).expect("a method");
            let (function, imp, _) = super::without_self(&method).expect("a finding");
            usize::from(!super::may_be_exported(&function, &imp))
        };
        assert_eq!(there("struct Q;", "use super::Q;"), 1);
        assert_eq!(there("pub(crate) enum Q {}", "use super::{Q, R};"), 1);
        assert_eq!(there("struct P;", "use super::P as Q;"), 1);
        assert_eq!(there("mod a { pub(super) struct Q; }", "use super::a::Q;"), 1);
        assert_eq!(there("", "use self::a::Q; mod a { pub(super) struct Q; }"), 1);
        assert_eq!(there("struct Q;", "mod y { use super::super::Q; impl Q { pub fn f(&self) {} } } use x::Q;"), 1);
        // One of the same name that the `use` doesn't name says nothing of it.
        assert_eq!(there("struct Q;", ""), 0);
        assert_eq!(there("struct Q;", "use super::super::Q;"), 0);
        assert_eq!(there("struct Q;", "use crate::a::Q;"), 0);
        assert_eq!(there("struct Q;", "use super::a::Q;"), 0);
        assert_eq!(there("struct Q; mod a { pub struct Q; }", "use super::a::Q;"), 0);
        assert_eq!(there("pub struct Q; mod a { struct Q; }", "use super::Q;"), 0);
        assert_eq!(there("struct Q; pub struct P;", "use super::P as Q;"), 0);
        // In the 2015 edition this one is at the crate's root.
        assert_eq!(there("", "use a::Q; mod a { pub(super) struct Q; }"), 0);
        // Under another `cfg` it may be another type.
        assert_eq!(there("#[cfg(a)] struct Q; #[cfg(b)] pub struct Q;", "use super::Q;"), 0);
        assert_eq!(there("#[cfg(a)] struct Q; #[cfg(b)] pub use b::Q;", "use super::Q;"), 0);
        assert_eq!(there("struct Q;", "#[cfg(a)] use super::Q; #[cfg(b)] use b::Q;"), 0);
        assert_eq!(there("#[cfg(a)] mod a { pub(super) struct Q; } #[cfg(b)] mod a;", "use super::a::Q;"), 0);
        // A glob gives the name only where the item that would hide it is left out.
        assert_eq!(there("#[cfg(a)] struct Q; #[cfg(b)] pub use b::*;", "use super::Q;"), 0);
        assert_eq!(there("#[cfg_attr(b, cfg(a))] struct Q; pub use b::*;", "use super::Q;"), 0);
        assert_eq!(there("struct Q;", "#[cfg(a)] use super::Q; #[cfg(b)] use b::*;"), 0);
        assert_eq!(there("struct Q; pub use b::*;", "use super::Q; use b::*;"), 1);
        assert_eq!(there("#[cfg(a)] struct Q;", "use super::Q; use b::*;"), 1);
        // So may a module of the path (#306): by a glob, a `use` of its name, or another module of the name that hands on a type.
        let m = "#[cfg(a)] mod m { pub(super) struct Q; }";
        assert_eq!(there(&format!("{m} #[cfg(b)] pub use b::*;"), "use super::m::Q;"), 0);
        assert_eq!(there(&format!("{m} #[cfg(b)] pub use b::m;"), "use super::m::Q;"), 0);
        assert_eq!(there(&format!("{m} #[cfg(b)] pub use b::n as m;"), "use super::m::Q;"), 0);
        assert_eq!(there(&format!("{m} #[cfg(b)] mod m {{ pub use b::Q; }}"), "use super::m::Q;"), 0);
        assert_eq!(there(&format!("mod n {{ {m} pub use b::*; }}"), "use super::n::m::Q;"), 0);
        assert_eq!(there("#[cfg(a)] mod n { pub mod m { pub(crate) struct Q; } } pub use b::*;", "use super::n::m::Q;"), 0);
        assert_eq!(there(m, "use super::m::Q;"), 1);
        assert_eq!(there(&format!("{m} #[cfg(b)] mod m {{ pub(super) struct Q; }}"), "use super::m::Q;"), 1);
        assert_eq!(there(&format!("{m} pub use b::n; mod o {{ pub use b::*; }}"), "use super::m::Q;"), 1);
        assert_eq!(there("mod m { pub(super) struct Q; } pub use b::*;", "use super::m::Q;"), 1);
        // A module has its `cfg` inside its braces too (#359).
        let m = "mod m { #![cfg(a)] pub(super) struct Q; }";
        assert_eq!(there(&format!("{m} #[cfg(not(a))] pub use b::*;"), "use super::m::Q;"), 0);
        assert_eq!(there(&format!("{m} #[cfg(not(a))] pub use b::m;"), "use super::m::Q;"), 0);
        assert_eq!(there(&format!("{m} #[cfg(not(a))] mod m {{ pub use b::Q; }}"), "use super::m::Q;"), 0);
        assert_eq!(there("mod m { #![cfg_attr(b, cfg(a))] pub(super) struct Q; } pub use b::*;", "use super::m::Q;"), 0);
        assert_eq!(there(m, "use super::m::Q;"), 1);
        assert_eq!(there("mod m { #![allow(unused)] pub(super) struct Q; } pub use b::*;", "use super::m::Q;"), 1);
        assert_eq!(there("mod m { #[cfg(a)] struct P; pub(super) struct Q; } pub use b::*;", "use super::m::Q;"), 1);
        // An alias is another type.
        assert_eq!(there("pub struct T; type Q = T;", "use super::Q;"), 0);
    }

    #[test]
    fn the_option_lets_an_exported_method_be_found() {
        let mut config = Config::default();
        for &lint in Lint::ALL {
            config.set(lint, Level::Allow);
        }
        config.set(Lint::UnusedSelf, Level::Warn);
        config.items.avoid_breaking_exported_api = false;
        assert_eq!(lint_source("pub struct S;\nimpl S { pub fn f(&self) {} }\n", &config).len(), 1);
    }

    #[test]
    fn a_level_applies() {
        assert_eq!(unused("struct S;\nimpl S {\n    #[allow(clippy::unused_self)]\n    fn f(&self) {}\n}\n").len(), 0);
        assert_eq!(unused("struct S;\n#[allow(clippy::unused_self)]\nimpl S {\n    fn f(&self) {}\n}\n").len(), 0);
    }
}
