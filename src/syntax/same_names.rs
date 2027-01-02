//! `same_name_method` of clippy's `restriction` group: a method of a type that has the name of one of a trait that the type implements.
//!
//! Ported from the file of its name in clippy (rust-clippy at `rust-1.100.0`), which looks at a whole crate. This looks at the `impl`s of one file.

use super::constructs::is_checked;
use super::options::facts::{Facts, facts};
use super::options::ty::path_names;
use super::restrictions::is_built;
use super::scan::wanted;
use super::scope::declares_parameter;
use super::trait_names::{functions_of, functions_of_std};
use super::{Place, Sink, bare, leading};
use crate::source::{head_start, own_attrs};
use crate::work::counted;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, HasName};
use ra_ap_syntax::{SyntaxKind, SyntaxNode};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// The lints of this module.
pub(super) const LINTS: &[Lint] = &[Lint::SameNameMethod];

const LINT: Lint = Lint::SameNameMethod;

/// The kinds of node that [`check`] is for.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    kind == SyntaxKind::IMPL
}

/// Run the lint on `node`.
pub(super) fn check(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    if !wants(node.kind()) || !wanted(LINT) || outside.is_some() {
        return;
    }
    let Some(this) = ast::Impl::cast(node.clone()).filter(|i| i.for_token().is_none()) else { return };
    let mut functions = functions(&this).peekable();
    if functions.peek().is_none() {
        return;
    }
    let facts = facts(node, None);
    let Some(ty) = type_of(&this, &facts) else { return };
    let names = of_traits(node, ty, &facts, config);
    if names.is_empty() || !is_checked(node, config, None) {
        return;
    }
    for (name, function) in functions {
        if names.contains(&name) && is_checked(function.syntax(), config, None) {
            let start = head_start(function.syntax());
            sink(LINT, function.syntax(), start, "method's name is the same as an existing method in a trait".into());
        }
    }
}

/// The functions that `imp` has, and their names.
fn functions(imp: &ast::Impl) -> impl Iterator<Item = (String, ast::Fn)> {
    let items = imp.assoc_item_list().into_iter().flat_map(|l| counted(l.syntax().children()));
    items.filter_map(ast::Fn::cast).filter_map(|f| Some((bare(f.name()?.text()).to_string(), f)))
}

/// A type that `impl`s are for: one of the file by its name, and any other by its path and the module that has the path.
type Type = (Option<SyntaxNode>, String);

/// The type that `imp` is for, if it is written as a path and is no parameter of `imp`. An alias is a type of its own to clippy.
fn type_of(imp: &ast::Impl, facts: &Facts) -> Option<Type> {
    let mut ty = imp.self_ty()?;
    while let ast::Type::ParenType(inner) = ty {
        ty = inner.ty()?;
    }
    let ast::Type::PathType(path) = ty else { return None };
    let names = path_names(&path.path()?)?;
    // `impl<T> Trait for T` is for no type by the name `T`, of this file or imported.
    if names.len() == 1 && declares_parameter(imp.syntax(), &names[0]) {
        return None;
    }
    if facts.adt_at(&names, imp.syntax()).is_some() {
        return Some((None, names[names.len() - 1].clone()));
    }
    let is_a_scope = |n: &SyntaxNode| matches!(n.kind(), SyntaxKind::ITEM_LIST | SyntaxKind::SOURCE_FILE);
    let module = counted(imp.syntax().ancestors()).find(is_a_scope);
    Some((module, names.join("::")))
}

/// The traits of std's that rustc can derive, but for those without a function, by their lines in `params-of-std.txt` and what those leave out.
const DERIVED: &[(&str, &str, &[&str])] = &[
    ("Clone", "clone::Clone", &["clone"]),
    ("Debug", "fmt::Debug", &[]),
    ("Default", "", &["default"]),
    ("Hash", "hash::Hash", &[]),
    ("Ord", "cmp::Ord", &[]),
    ("PartialEq", "cmp::PartialEq", &[]),
    ("PartialOrd", "cmp::PartialOrd", &[]),
];

/// The names of the functions of the traits that the type `ty` of the file that `node` is in has an `impl` of, read once for all of its `impl`s.
fn of_traits(node: &SyntaxNode, ty: Type, facts: &Facts, config: &Config) -> Rc<HashSet<String>> {
    type Known = HashMap<Type, Rc<HashSet<String>>>;
    thread_local! {
        static LAST: RefCell<Option<(SyntaxNode, Known)>> = const { RefCell::new(None) };
    }
    let root = node.ancestors().last().unwrap_or_else(|| node.clone());
    LAST.with(|last| {
        let mut last = last.borrow_mut();
        if last.as_ref().is_none_or(|(known, _)| *known != root) {
            *last = Some((root, Known::new()));
        }
        let Some((_, known)) = last.as_mut() else { return Rc::default() };
        if let Some(names) = known.get(&ty) {
            return Rc::clone(names);
        }
        let mut names = HashSet::new();
        let name = ty.1.rsplit("::").next().unwrap_or_default();
        for imp in counted(facts.impls.get(name).into_iter().flatten()).filter(|i| i.for_token().is_some()) {
            if type_of(imp, facts).as_ref() == Some(&ty) && is_checked(imp.syntax(), config, None) {
                // What is around the function was asked of the `impl`.
                let is_there = |f: &ast::Fn| leading(f.syntax()).next().is_none() || is_built(f.syntax(), config, None);
                names.extend(functions(imp).filter(|(_, f)| is_there(f)).map(|(name, _)| name));
                names.extend(functions_of(imp, is_there));
            }
        }
        // One of another file has none that is seen here.
        let item = ty.0.is_none().then(|| facts.adt(name)).flatten();
        for attribute in item.into_iter().flat_map(own_attrs) {
            let Some(list) = attribute.strip_prefix("derive(").and_then(|a| a.strip_suffix(')')) else { continue };
            let named = list.split(',').filter_map(|path| path.rsplit("::").next()).map(str::trim);
            for (_, line, others) in named.filter_map(|n| DERIVED.iter().find(|(of, ..)| *of == n)) {
                names.extend(functions_of_std(line).chain(others.iter().copied()).map(String::from));
            }
        }
        let names = Rc::new(names);
        known.insert(ty, Rc::clone(&names));
        names
    })
}

/// What the lint gets wrong ([`Lint::gap`]).
pub(crate) const GAP: &str = "an `impl` in another file is missed, and so is one for a type by a path that this file doesn't have all the modules of (`crate::A` outside of the root), a trait of another file or crate, but for the functions that the `impl` has: of std's public stable traits those with a parameter are known; \
     an `impl` that a macro or a `derive` that isn't rustc's writes, and code under a `cfg` that nagz can't tell to be on here";

#[cfg(test)]
mod tests {
    use super::super::tests::places;
    use crate::Lint;

    // The answers in these tests are clippy 1.100.1's (2026-12-31).

    /// The lines of the findings in `text`, below a trait with a `foo` and a `bar`, which it has a body for.
    fn lines(text: &str) -> Vec<u32> {
        let found = places(Lint::SameNameMethod, &format!("trait T {{ fn foo(); fn bar() {{}} }}\n{text}\n"));
        found.into_iter().map(|(line, _)| line - 1).collect()
    }

    #[test]
    fn a_method_with_the_name_of_a_trait_s_is_found() {
        assert_eq!(lines("struct A;\nimpl A {\n fn foo() {}\n pub fn bar(&self) {}\n fn b() {}\n}\nimpl T for A { fn foo() {} }"), [3, 4]);
        assert_eq!(lines("struct A;\nimpl T for A { fn foo() {} }\nimpl A {\n fn bar() {}\n}"), [4]);
        assert_eq!(lines("struct A<X>(X);\nimpl A<u8> {\n fn bar() {}\n}\nimpl<X> T for A<X> {}"), [3]);
        assert_eq!(lines("struct A;\nmod m {\n impl super::A {\n fn bar() {}\n }\n impl super::T for super::A {}\n}"), [4]);
        // The attributes of the method set the level.
        assert_eq!(lines("struct A;\nimpl A {\n #[allow(clippy::same_name_method)]\n fn bar() {}\n}\nimpl T for A {}"), Vec::<u32>::new());
    }

    #[test]
    fn another_type_or_trait_has_none() {
        assert_eq!(lines("struct A;\nstruct B;\nimpl A {\n fn bar() {}\n}\nimpl T for B {}"), Vec::<u32>::new());
        assert_eq!(lines("struct A;\nimpl A {\n fn bar() {}\n}\nimpl T for &A {}"), Vec::<u32>::new());
        assert_eq!(lines("struct A;\ntype B = A;\nimpl A {\n fn bar() {}\n}\nimpl T for B {}"), Vec::<u32>::new());
        assert_eq!(lines("struct A;\nimpl A {\n const bar: u8 = 1;\n}\nimpl T for A {}"), Vec::<u32>::new());
    }

    #[test]
    fn a_parameter_is_no_type_of_the_file() {
        assert_eq!(lines("struct A;\nimpl A {\n fn bar() {}\n}\nimpl<A> T for A {}"), Vec::<u32>::new());
        // The type is in another file.
        assert_eq!(lines("use crate::m::A;\nimpl A {\n fn bar() {}\n}\nimpl<A> T for A { fn foo() {} }"), Vec::<u32>::new());
        assert_eq!(lines("use crate::m::A;\nimpl A {\n fn bar() {}\n}\nimpl T for A { fn foo() {} }"), [3]);
        // A raw identifier is the same name.
        let raw = "use crate::m::r#type;\nimpl r#type {\n fn bar() {}\n}\nimpl<r#type> T for r#type { fn foo() {} }";
        assert_eq!(lines(raw), Vec::<u32>::new());
    }

    #[test]
    fn a_function_that_a_cfg_leaves_out_is_none_of_the_trait_s() {
        let of = |cfg: &str| lines(&format!("struct A;\nimpl A {{\n fn w() {{}}\n}}\ntrait W {{ {cfg} fn w() {{}} }}\nimpl W for A {{}}"));
        assert_eq!(of("#[cfg(all())]"), [3]);
        assert_eq!(of("#[cfg(any())]"), Vec::<u32>::new());
    }

    #[test]
    fn a_path_is_followed_to_the_type() {
        let of = |path: &str| {
            lines(&format!(
                "mod m {{\n pub struct A;\n impl A {{\n  fn bar() {{}}\n }}\n pub mod n {{ impl crate::T for {path} {{ fn bar() {{}} }} }}\n}}"
            ))
        };
        for path in ["super::A", "self::super::A", "super::super::m::A", "crate::m::A"] {
            assert_eq!(of(path), [4], "{path}");
        }
        // Another type of the name, which this file doesn't have.
        for path in ["super::super::A", "self::A", "super::n::A", "crate::A", "other::A"] {
            assert_eq!(of(path), Vec::<u32>::new(), "{path}");
        }
        assert_eq!(lines("mod m {\n pub struct A;\n impl A {\n  fn bar() {}\n }\n}\nimpl T for m::A {}"), [4]);
        assert_eq!(lines("mod m;\nstruct A;\nimpl A {\n fn bar() {}\n}\nimpl T for m::A {}"), Vec::<u32>::new());
    }

    #[test]
    fn a_path_from_the_crate_is_followed_in_its_root_alone() {
        use crate::{Cache, Config, Memory, lint_files};
        use std::path::PathBuf;
        let text = "pub trait T { fn bar() {} }\npub struct A;\nimpl A {\n    pub fn bar() {}\n}\nimpl T for crate::A { fn bar() {} }\n";
        let files = Memory::new([
            (PathBuf::from("Cargo.toml"), b"[package]\nname = \"x\"\nedition = \"2024\"\n".to_vec()),
            (PathBuf::from("src/lib.rs"), format!("#![warn(clippy::same_name_method)]\n{text}mod other;\n").into_bytes()),
            (PathBuf::from("src/other.rs"), text.into()),
        ]);
        let run = lint_files(&files, &Config::with_every_preview(), &mut Cache::default(), 1);
        let found = run.findings.iter().filter(|(_, f)| f.lint == Lint::SameNameMethod).map(|(path, f)| (path.as_str(), f.line));
        assert_eq!(found.collect::<Vec<_>>(), [("src/lib.rs", 5)]);
    }

    #[test]
    fn the_traits_of_std_are_known() {
        assert_eq!(
            lines(
                "struct A;\nimpl A {\n fn map(&self) {}\n fn len(&self) {}\n}\nimpl Iterator for A { fn next(&mut self) -> Option<u8> { None } }"
            ),
            [3]
        );
        assert_eq!(
            lines("#[derive(Clone, PartialEq, Eq)]\nstruct A;\nimpl A {\n fn clone(&self) {}\n fn ne(&self) {}\n fn cmp(&self) {}\n}"),
            [4, 5]
        );
        assert_eq!(lines("struct A;\nimpl A {\n fn fmt(&self) {}\n}\nimpl std::fmt::Display for A { fn fmt(&self) {} }"), [3]);
    }
}
