//! `disallowed_types`, `disallowed_macros` and `disallowed_fields`: what clippy.toml's lists of the same names have.
//!
//! clippy compares the item that a name resolves to with those of the configured paths. This compares paths, as
//! `disallowed_methods` does ([`super::disallowed`]), and says nothing of a name that may be of something else.

use super::super::arguments::{Above, Inner, OwnMacros, is_format_string, is_std};
use super::super::idioms::resolve::{Mode, Ns, resolve};
use super::super::{Place, Sink, bare};
use super::disallowed::{crates, find, last, say, starts_with_generic, type_of};
use super::paths::{canonical, is_primitive, is_std_type};
use super::renames::{imported, last_name};
use crate::config::DisallowedPath;
use crate::source::head_start;
use crate::tokens::expr_start;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode};
use ra_ap_syntax::{NodeOrToken, SyntaxKind, SyntaxNode, SyntaxToken, TextSize};

/// `disallowed_types` on `node`: a type, a path of an expression, or a `use`.
pub(super) fn types(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    if config.disallowed_types.is_empty() {
        return;
    }
    let found = match node.kind() {
        SyntaxKind::PATH_TYPE => written(node, config, outside).map(|e| (e, node.text_range().start())),
        SyntaxKind::PATH_EXPR => qualifier(node, config, outside).map(|e| (e, expr_start(node))),
        SyntaxKind::USE => import(node, config, outside).map(|e| (e, head_start(node))),
        _ => None,
    };
    if let Some((entry, start)) = found {
        sink(Lint::DisallowedTypes, node, start, say("type", entry).into());
    }
}

/// The entry that `path`, which is a type's or a trait's, names.
fn type_entry<'a>(path: &ast::Path, node: &SyntaxNode, config: &'a Config, outside: Option<&Place<'_>>) -> Option<&'a DisallowedPath> {
    let list = &config.disallowed_types;
    let name = bare(path.segment()?.name_ref()?.text()).to_string();
    // A path of several names is read before it is resolved. A single name may be one that `use .. as` gives.
    if path.qualifier().is_some() && !list.iter().any(|d| last(d) == name) {
        return None;
    }
    let crates = crates(list);
    let wanted = |p: &[String]| find(list, config, p).is_some();
    let entry = find(list, config, &resolve(path, Ns::Type, node, outside, &wanted, &Mode { prelude: true, crates: &crates })?)?;
    (!starts_with_generic(path, node, outside)).then_some(entry)
}

/// Whether the type `node` is the trait of an `impl` or of `<T as Trait>`, which clippy doesn't look at.
pub(crate) fn is_trait_of(node: &SyntaxNode) -> bool {
    let near = |t: Option<SyntaxToken>, step: fn(&SyntaxToken) -> Option<SyntaxToken>| {
        std::iter::successors(t, step).find(|t| !t.kind().is_trivia()).map(|t| t.kind())
    };
    let parent = node.parent().map(|n| n.kind());
    let after = || near(node.last_token().and_then(|t| t.next_token()), SyntaxToken::next_token);
    let before = || near(node.first_token().and_then(|t| t.prev_token()), SyntaxToken::prev_token);
    (parent == Some(SyntaxKind::IMPL) && after() == Some(SyntaxKind::FOR_KW))
        || (parent != Some(SyntaxKind::CAST_EXPR) && before() == Some(SyntaxKind::AS_KW))
}

/// A path that is written as a type, or as a bound.
fn written<'a>(node: &SyntaxNode, config: &'a Config, outside: Option<&Place<'_>>) -> Option<&'a DisallowedPath> {
    if is_trait_of(node) {
        return None;
    }
    type_entry(&ast::PathType::cast(node.clone())?.path()?, node, config, outside)
}

/// The type in `Type::function` or `Type::CONSTANT`. Not that of `Enum::Variant` or `Trait::function`, which are paths of an item
/// to clippy: so only a type that is known not to be a trait, with a name after it that no variant has.
fn qualifier<'a>(node: &SyntaxNode, config: &'a Config, outside: Option<&Place<'_>>) -> Option<&'a DisallowedPath> {
    let path = ast::PathExpr::cast(node.clone())?.path()?;
    let ty = path.qualifier()?;
    let name = path.segment()?.name_ref()?;
    let name = bare(name.text());
    let is_variant = name.starts_with(char::is_uppercase) && (name.len() < 3 || name.contains(char::is_lowercase));
    if is_variant {
        return None;
    }
    let entry = type_entry(&ty, node, config, outside)?;
    let of_type = canonical(&entry.path.split("::").collect::<Vec<_>>())?;
    (is_std_type(&of_type) || matches!(of_type.as_slice(), [one] if is_primitive(one))).then_some(entry)
}

/// The item of a `use` of one item. clippy is silent on the ones in a `{ .. }`.
fn import<'a>(node: &SyntaxNode, config: &'a Config, outside: Option<&Place<'_>>) -> Option<&'a DisallowedPath> {
    let tree = ast::Use::cast(node.clone())?.use_tree()?;
    let list = &config.disallowed_types;
    if tree.use_tree_list().is_some() || tree.star_token().is_some() {
        return None;
    }
    let name = last_name(&tree)?;
    // Not a module, a function, a constant or a macro.
    if !looks_like_a_type(&name) || !list.iter().any(|d| last(d) == name) {
        return None;
    }
    let crates = crates(list);
    let path = imported(&tree, outside, &crates.iter().map(String::as_str).collect::<Vec<_>>())?;
    // A variant is in an enum.
    let is_variant = path.len() > 1 && looks_like_a_type(&path[path.len() - 2]);
    find(list, config, &path).filter(|_| !is_variant)
}

fn looks_like_a_type(name: &str) -> bool {
    name.starts_with(char::is_uppercase) && name.contains(char::is_lowercase)
}

/// The macros of std that a finding is given for, and whether `core` and `alloc` have the same one. Not `file!`, `line!` and
/// `column!`, whose expansion clippy can't tell from a literal.
const MACROS: &[(&str, &str)] = &[
    ("assert", "core"),
    ("assert_eq", "core"),
    ("assert_ne", "core"),
    ("cfg", "core"),
    ("concat", "core"),
    ("dbg", ""),
    ("debug_assert", "core"),
    ("debug_assert_eq", "core"),
    ("debug_assert_ne", "core"),
    ("env", "core"),
    ("eprint", ""),
    ("eprintln", ""),
    ("format", "alloc"),
    ("format_args", "core"),
    ("include_bytes", "core"),
    ("include_str", "core"),
    ("matches", "core"),
    ("module_path", "core"),
    ("option_env", "core"),
    ("panic", ""),
    ("print", ""),
    ("println", ""),
    ("stringify", "core"),
    ("thread_local", ""),
    ("todo", "core"),
    ("unimplemented", "core"),
    ("unreachable", "core"),
    ("vec", "alloc"),
    ("write", "core"),
    ("writeln", "core"),
];

/// `disallowed_macros` on `call`, a call of a macro named `name`.
pub(super) fn macros(
    call: &SyntaxNode,
    (name, tree): (&SyntaxToken, &SyntaxNode),
    config: &Config,
    own: &OwnMacros<'_>,
    outside: Option<&Place<'_>>,
    sink: &mut Inner<'_>,
) {
    let list = &config.disallowed_macros;
    if list.is_empty() {
        return;
    }
    let Some(node) = ast::MacroCall::cast(call.clone()) else { return };
    let name = own.alias(&node).unwrap_or(bare(name.text())).to_string();
    if !list.iter().any(|d| last(d) == name) {
        return;
    }
    let Some(&(_, twin)) = MACROS.iter().find(|(n, _)| *n == name) else { return };
    let is_it = |d: &&DisallowedPath| {
        let root = d.path.strip_suffix(&name).and_then(|p| p.strip_suffix("::"));
        root.is_some_and(|root| (root == "std" && !config.no_std) || (!root.is_empty() && root == twin))
    };
    let Some(entry) = list.iter().rev().find(is_it) else { return };
    let from_root = node.path().and_then(|p| p.qualifier()).map(|q| q.to_string().trim_start_matches("::").to_string());
    // `core::panic!` is another macro than `std::panic!`.
    let another = twin.is_empty() && from_root.is_some_and(|root| root != "std");
    if another || !(own.alias(&node).is_some() || is_std(&node, own)) {
        return;
    }
    // Nothing is left of a call in an attribute, or of a `thread_local!` with nothing in it.
    let in_attribute = call.ancestors().skip(1).any(|n| n.kind() == SyntaxKind::ATTR);
    let is_empty = name == "thread_local" && tree.children_with_tokens().filter(|t| !t.kind().is_trivia()).count() <= 2;
    // Whether clippy sees one that is a format string depends on what it gives.
    let is_format = call.parent().is_some_and(|expr| is_format_string(&expr, outside));
    if !in_attribute && !is_empty && !is_format {
        sink(Lint::DisallowedMacros, head_start(call), say("macro", entry).into(), Above::default());
    }
}

/// `disallowed_fields` on `node`: `value.field`, or a pattern of a struct.
pub(super) fn fields(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    let list = &config.disallowed_fields;
    if list.is_empty() {
        return;
    }
    let mut report = |of: &[String], name: &str, at: &SyntaxNode, start: TextSize| {
        let path: Vec<String> = of.iter().cloned().chain([name.to_string()]).collect();
        if let Some(entry) = find(list, config, &path) {
            sink(Lint::DisallowedFields, at, start, say("field", entry).into());
        }
    };
    if let Some(field) = ast::FieldExpr::cast(node.clone()) {
        let Some(name) = field.name_ref() else { return };
        let text = bare(name.text());
        if list.iter().any(|d| last(d) == text)
            && let Some(ty) = field.expr().and_then(|e| type_of(&e, node, outside, 8))
        {
            report(&ty, text, node, name.syntax().text_range().start());
        }
    } else if let Some(pat) = ast::RecordPat::cast(node.clone()) {
        let fields = || pat.record_pat_field_list().into_iter().flat_map(|l| l.fields());
        let named = |f: &ast::RecordPatField| Some(bare(f.field_name()?.text()).to_string());
        if !fields().any(|f| named(&f).is_some_and(|n| list.iter().any(|d| last(d) == n))) {
            return;
        }
        let Some(path) = pat.path().filter(|p| !starts_with_generic(p, node, outside)) else { return };
        let crates = crates(list);
        let wanted = |p: &[String]| list.iter().any(|d| d.path.rsplit_once("::").is_some_and(|(of, _)| super::paths::same(of, p)));
        let Some(of) = resolve(&path, Ns::Type, node, outside, &wanted, &Mode { prelude: true, crates: &crates }) else { return };
        // The fields of a variant of another crate's enum are no fields that clippy finds for a path.
        if of.len() > 1 && looks_like_a_type(&of[of.len() - 2]) {
            return;
        }
        for field in fields() {
            if let Some(name) = named(&field) {
                report(&of, &name, field.syntax(), head_start(field.syntax()));
            }
        }
    }
}

/// Is a name in the arguments `tree` of a macro that ends one of the lists' paths, or that a `use .. as` of the file gives to
/// such a one? Most arguments aren't parsed. `of_file` says that `tree` is in the file's own tree.
pub(super) fn may_find(tree: &SyntaxNode, config: &Config, own: &OwnMacros<'_>, of_file: bool) -> bool {
    let lists = [&config.disallowed_types, &config.disallowed_macros, &config.disallowed_fields, &config.disallowed_methods];
    if lists.iter().all(|l| l.is_empty()) {
        return false;
    }
    let listed = own.listed(|| lists.into_iter().flatten().map(last).chain(config.reexports.renamed.iter().map(String::as_str)));
    let is_listed = |name: &str| listed.contains(name);
    // Its text says no for most, for less than its tokens cost.
    let text = if of_file { own.text_of(tree) } else { None };
    if text.is_some_and(|text| !text.split(|c: char| c != '_' && !c.is_alphanumeric()).any(is_listed)) {
        return false;
    }
    let mut names = tree.descendants_with_tokens().filter_map(NodeOrToken::into_token).filter(|t| t.kind() == SyntaxKind::IDENT);
    names.any(|t| is_listed(bare(t.text())))
}

#[cfg(test)]
mod tests {
    use super::super::tests::{entry, with};
    use crate::Lint;

    fn types(paths: &[&str], text: &str) -> Vec<(u32, u32)> {
        with(Lint::DisallowedTypes, text, |c| c.disallowed_types = paths.iter().map(|p| entry(p)).collect())
    }

    fn macros(paths: &[&str], text: &str) -> Vec<(u32, u32)> {
        with(Lint::DisallowedMacros, text, |c| c.disallowed_macros = paths.iter().map(|p| entry(p)).collect())
    }

    fn fields(paths: &[&str], text: &str) -> Vec<(u32, u32)> {
        with(Lint::DisallowedFields, text, |c| c.disallowed_fields = paths.iter().map(|p| entry(p)).collect())
    }

    #[test]
    fn a_type_is_found_where_it_is_written() {
        let map = ["std::collections::HashMap"];
        assert_eq!(
            types(&map, "use std::collections::HashMap as M;\nfn f(m: &M<u8, u8>) { M::<u8, u8>::new(); }\n"),
            [(1, 1), (2, 10), (2, 23)]
        );
        assert_eq!(types(&["u128"], "const A: u128 = u128::MAX as u128;\n"), [(1, 10), (1, 17), (1, 30)]);
        assert_eq!(types(&["std::marker::Copy"], "fn f<T: Copy + ?Sized>(t: impl Copy) {}\n"), [(1, 9), (1, 32)]);
        assert_eq!(types(&map, "fn f() { println!(\"{:?}\", std::collections::HashMap::<u8, u8>::new()); }\n"), [(1, 27)]);
        // By a name that the file gives it, which isn't the one of the list.
        assert_eq!(
            types(&map, "use std::collections::HashMap as M;\nfn f() { println!(\"{:?}\", M::<u8, u8>::new()); }\n"),
            [(1, 1), (2, 27)]
        );
    }

    #[test]
    fn what_is_no_type_to_clippy_is_not_found() {
        for (path, text) in [
            ("std::default::Default", "impl Default for S { }"),
            ("std::default::Default", "fn f() { <u8 as Default>::default(); Default::default() }"),
            ("std::option::Option", "fn f() { Option::Some(1); }"),
            ("std::net::IpAddr", "use std::net::IpAddr;\n#[allow(clippy::all)] fn f() { }\nfn g() { IpAddr::V4(1); }"),
            ("std::collections::HashMap", "use std::{collections::HashMap};"),
            ("std::collections::HashMap", "struct HashMap; fn f(h: HashMap) {}"),
            ("std::collections::HashMap", "fn f<HashMap>(h: HashMap) {}"),
            ("std::collections::HashMap", "use other::*; fn f(h: HashMap) {}"),
            ("other::Trait", "fn f() { other::Trait::new(); }"),
            ("std::vec", "use std::vec;"),
        ] {
            let found = types(&[path], text);
            assert_eq!(found.len(), usize::from(text.contains("use std::net")), "{path} {text}: {found:?}");
        }
    }

    #[test]
    fn a_macro_of_std_is_found_by_its_path() {
        assert_eq!(macros(&["std::println"], "fn f() { println!(); std::println!(); }\n"), [(1, 10), (1, 22)]);
        assert_eq!(macros(&["std::println"], "use std::println as p;\nfn f() { p!(); }\n"), [(2, 10)]);
        assert_eq!(macros(&["alloc::format"], "fn f() { println!(\"{}\", format!(\"a\")); }\n"), [(1, 25)]);
        assert_eq!(macros(&["core::assert"], "fn f() { assert!(true); }\n"), [(1, 10)]);
        // Where the call starts, not its attributes.
        assert_eq!(macros(&["std::thread_local"], "#[cfg(test)]\nthread_local! { static A: u8 = 1; }\n"), [(2, 1)]);
        for (path, text) in [
            ("std::println", "macro_rules! println { () => {} }\nfn f() { println!(); }"),
            ("std::println", "use other::println;\nfn f() { println!(); }"),
            ("core::println", "fn f() { println!(); }"),
            ("std::panic", "fn f() { core::panic!(); }"),
            ("core::panic", "fn f() { panic!(); }"),
            ("std::line", "fn f() { line!(); }"),
            ("std::thread_local", "thread_local! { }"),
            ("std::concat", "fn f() { println!(concat!(\"{}\", \"a\"), 1); }"),
            ("std::env", "fn f() { include_str!(concat!(env!(\"A\"), \"/a\")); }"),
            ("std::include_str", "#[doc = include_str!(\"a\")]\nfn f() {}"),
            ("other::println", "fn f() { println!(); }"),
        ] {
            assert_eq!(macros(&[path], text), [], "{path} {text}");
        }
    }

    #[test]
    fn a_field_is_found_where_the_type_is_on_the_page() {
        let start = ["std::ops::Range::start"];
        assert_eq!(fields(&start, "use std::ops::Range;\nfn f(r: &Range<u8>) { r.start; (1..2).start; }\n"), [(2, 25), (2, 39)]);
        assert_eq!(fields(&start, "use std::ops::Range;\nfn f(r: Range<u8>) { let Range { end, start: 1 } = r; }\n"), [(2, 39)]);
        for text in
            ["fn f(r: R) { r.start; }", "fn f() { (1..).start; (1..2).end; }", "struct Range; fn f(r: Range) { let Range { start } = r; }"]
        {
            assert_eq!(fields(&start, text), [], "{text}");
        }
    }
}
