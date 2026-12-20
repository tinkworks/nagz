//! `unused_self`: a method of an `impl` that doesn't use its `self`.

use super::super::{Sink, bare};
use super::is_stub;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, HasName, HasVisibility};
use ra_ap_syntax::{NodeOrToken, SyntaxKind, SyntaxNode, SyntaxToken};

/// Run the lint on a function `node`.
pub(super) fn check(node: &SyntaxNode, config: &Config, sink: &mut Sink<'_>) {
    let Some(function) = ast::Fn::cast(node.clone()) else { return };
    // A method of an `impl` of no trait. An `async` one uses its `self` in what `async` makes of it.
    let Some(imp) = node.parent().filter(|p| p.kind() == SyntaxKind::ASSOC_ITEM_LIST).and_then(|p| p.parent()).and_then(ast::Impl::cast)
    else {
        return;
    };
    if imp.trait_().is_some() || function.async_token().is_some() {
        return;
    }
    let Some(self_param) = function.param_list().and_then(|l| l.self_param()) else { return };
    let Some(body) = function.body() else { return };
    if is_stub(&body) || uses_self(body.syntax()) || (config.avoid_breaking_exported_api && may_be_exported(&function, &imp)) {
        return;
    }
    sink(Lint::UnusedSelf, node, crate::source::head_start(self_param.syntax()), "unused `self` argument".into());
}

/// Does `body` mention the `self` of the method? Any `self` token that isn't the start of a path (`self::f()`), and a format
/// string that has `{self`, which captures it; the tokens of a macro too, as they may be used by it.
fn uses_self(body: &SyntaxNode) -> bool {
    crate::work::counted(body.descendants_with_tokens()).filter_map(NodeOrToken::into_token).any(|t| match t.kind() {
        SyntaxKind::SELF_KW => !starts_a_path(&t),
        SyntaxKind::STRING | SyntaxKind::BYTE_STRING => t.text().contains("{self"),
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
/// one that is, is when its type is, and a type that is declared in the file with no plain `pub` is not exported. Where this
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
    let Some(file) = function.syntax().ancestors().last() else { return true };
    let declared: Vec<SyntaxNode> = crate::work::counted(file.descendants())
        .filter(|n| matches!(n.kind(), SyntaxKind::STRUCT | SyntaxKind::ENUM | SyntaxKind::UNION | SyntaxKind::TYPE_ALIAS))
        .filter(|n| ast::AnyHasName::cast(n.clone()).and_then(|d| d.name()).is_some_and(|d| bare(d.text()) == name))
        .collect();
    // An alias is the type that it names, which isn't read here.
    if declared.is_empty() || declared.iter().any(|n| n.kind() == SyntaxKind::TYPE_ALIAS) {
        return true;
    }
    // A type in a private module is out of reach unless something re-exports it: a `pub use` of its name, or a glob of a
    // module that it is in, or a module of another file.
    let reexported = |ty: &SyntaxNode| {
        let modules: Vec<String> =
            ty.ancestors().filter_map(ast::Module::cast).filter_map(|m| m.name()).map(|n| bare(n.text()).to_string()).collect();
        crate::work::counted(file.descendants()).any(|n| match n.kind() {
            SyntaxKind::USE => ast::Use::cast(n).is_some_and(|u| {
                let words: Vec<SyntaxToken> = u
                    .syntax()
                    .descendants_with_tokens()
                    .filter_map(NodeOrToken::into_token)
                    .filter(|t| matches!(t.kind(), SyntaxKind::IDENT | SyntaxKind::STAR))
                    .collect();
                is_pub(u.visibility())
                    && words.iter().any(|t| {
                        t.text() == name || (t.kind() == SyntaxKind::STAR && words.iter().any(|w| modules.iter().any(|m| m == w.text())))
                    })
            }),
            SyntaxKind::MODULE => ast::Module::cast(n).is_some_and(|m| m.item_list().is_none()),
            _ => false,
        })
    };
    declared.iter().any(|n| {
        let public = ast::AnyHasVisibility::cast(n.clone()).is_some_and(|d| is_pub(d.visibility()));
        let in_private = n.ancestors().filter_map(ast::Module::cast).any(|m| !is_pub(m.visibility()));
        public && (!in_private || reexported(n))
    })
}

/// Is `visibility` a plain `pub`?
fn is_pub(visibility: Option<ast::Visibility>) -> bool {
    visibility.is_some_and(|v| v.syntax().children().next().is_none())
}

#[cfg(test)]
mod tests {
    use super::super::super::tests::places;
    use crate::{Config, Level, Lint, lint_source};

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
        assert_eq!(unused("mod m { pub struct S; impl S { pub fn f(&self) {} } }\nmod other;\n").len(), 0);
        assert_eq!(unused("pub mod m { pub struct S; impl S { pub fn f(&self) {} } }\n").len(), 0);
        // An alias is another type.
        assert_eq!(unused("pub struct T;\ntype S = T;\nimpl S { pub fn f(&self) {} }\n").len(), 0);
        // The type is not `pub`.
        assert_eq!(unused("struct S;\nimpl S { pub fn f(&self) {} }\n").len(), 1);
        assert_eq!(unused("pub(crate) struct S;\nimpl S { pub fn f(&self) {} }\n").len(), 1);
    }

    #[test]
    fn the_option_lets_an_exported_method_be_found() {
        let mut config = Config::default();
        for &lint in Lint::ALL {
            config.set(lint, Level::Allow);
        }
        config.set(Lint::UnusedSelf, Level::Warn);
        config.avoid_breaking_exported_api = false;
        assert_eq!(lint_source("pub struct S;\nimpl S { pub fn f(&self) {} }\n", &config).len(), 1);
    }

    #[test]
    fn a_level_applies() {
        assert_eq!(unused("struct S;\nimpl S {\n    #[allow(clippy::unused_self)]\n    fn f(&self) {}\n}\n").len(), 0);
        assert_eq!(unused("struct S;\n#[allow(clippy::unused_self)]\nimpl S {\n    fn f(&self) {}\n}\n").len(), 0);
    }
}
