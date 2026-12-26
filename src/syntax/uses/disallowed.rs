//! `disallowed_methods`: a function or a method that clippy.toml's `disallowed-methods` names.
//!
//! clippy resolves each path of an expression, and each method call, to the item it names, and looks that up among the
//! items of the configured paths. This resolves a path as far as the file's `use`s say and as a library of the tree
//! or one that the tree depends on hands it on ([`mod@crate::reexports`]; where that can't be told, the run says so and there is no finding), and a method call when the type of the receiver is on the page; both are compared with the configured path, written in its one form ([`super::paths`]).

use super::super::idioms::resolve::{Mode, Ns, hides_a_crate, resolve};
use super::super::{Place, Sink, bare};
use super::around;
use super::paths::canonical;
use crate::config::DisallowedPath;
use crate::reexports::UNDECIDED;
use crate::tokens::expr_start;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, HasArgList, HasGenericParams, HasName, RangeItem};
use ra_ap_syntax::{SyntaxKind, SyntaxNode, TextSize};

/// Run the lint on `node`, a path or a method call.
pub(super) fn check(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    if config.disallowed_methods.is_empty() {
        return;
    }
    let found = match node.kind() {
        SyntaxKind::PATH_EXPR => path(node, config, outside).map(|said| (said, expr_start(node))),
        SyntaxKind::METHOD_CALL_EXPR => method(node, config, outside).map(|(entry, start)| (say("method", entry), start)),
        _ => None,
    };
    if let Some((said, start)) = found {
        sink(Lint::DisallowedMethods, node, start, said.into());
    }
}

/// What clippy says of a disallowed `kind`: the path as configured, and the reason as a note, or with a replacement as a suggestion.
pub(crate) fn say(kind: &str, entry: &DisallowedPath) -> String {
    let mut text = format!("use of a disallowed {kind} `{}`", entry.path);
    if let Some(replacement) = &entry.replacement {
        text.push_str(&format!("\n  = help: {}: `{replacement}`", entry.reason.as_deref().unwrap_or("use")));
    } else if let Some(reason) = &entry.reason {
        text.push_str(&format!("\n  = note: {reason}"));
    }
    text
}

/// The name that an entry ends in.
pub(super) fn last(entry: &DisallowedPath) -> &str {
    entry.path.rsplit("::").next().unwrap_or_default()
}

/// The entry of the disallowed methods that `path` is.
fn entry<'a>(config: &'a Config, path: &[String]) -> Option<&'a DisallowedPath> {
    find(&config.disallowed_methods, config, path)
}

/// The entry of the configured paths in `list` that `path`, in its one form, is: the last of them, as clippy keeps the last of
/// several that name one item.
pub(super) fn find<'a>(list: &'a [DisallowedPath], config: &Config, path: &[String]) -> Option<&'a DisallowedPath> {
    let path = canonical(path)?;
    // In a `#![no_std]` crate no path of std's names anything for clippy (it looks it up among the crates that are loaded), so
    // those entries find nothing there.
    let gone = |d: &DisallowedPath| config.no_std && d.path.starts_with("std::");
    let name = path.last()?;
    list.iter()
        .rev()
        .filter(|d| last(d) == name && !gone(d))
        .find(|d| canonical(&d.path.split("::").collect::<Vec<_>>()).as_ref() == Some(&path))
}

/// What is said of a path of an expression that names a configured function, or that may.
fn path(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>) -> Option<String> {
    let path = ast::PathExpr::cast(node.clone())?.path()?;
    let name = bare(path.segment()?.name_ref()?.text()).to_string();
    // A path of several names is read before it is resolved. A single name may be one that `use .. as` gives.
    if path.qualifier().is_some() && !config.disallowed_methods.iter().any(|d| last(d) == name) && !config.reexports.renamed.contains(&name)
    {
        return None;
    }
    let mut crates = crates(&config.disallowed_methods);
    crates.extend(config.reexports.crates.iter().cloned());
    let wanted = |p: &[String]| entry(config, p).is_some();
    let mode = Mode { prelude: true, crates: &crates };
    let found = resolve(&path, Ns::Value, node, outside, &wanted, &mode)?;
    let entry = entry(config, &found).or_else(|| handed_on(&found, node, config, outside));
    let said = entry.map(|entry| say("method", entry)).or_else(|| undecided(&found, node, config, outside))?;
    // Asked last: nearly no path is a listed one.
    (!starts_with_generic(&path, node, outside)).then_some(said)
}

/// What the run says of `path` when the crate that it starts in may hand on a configured function by it, and nagz can't tell
/// ([`crate::reexports::UNDECIDED`]).
fn undecided(path: &[String], node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>) -> Option<String> {
    // Types say what it is.
    if config.types {
        return None;
    }
    let (mut items, is_missing) = config.reexports.may_be(path)?;
    let entry = items.find_map(|item| entry(config, item)).filter(|_| !hides_a_crate(node, outside, &path[0]))?;
    let why = if is_missing {
        "whose source isn't where cargo puts it for the root's `Cargo.lock`, as after `cargo fetch`"
    } else {
        "which may hand it on by a `pub use` or another name for its type that nagz can't follow"
    };
    Some(format!("{UNDECIDED}`{}` is the disallowed method `{}` hangs on the crate `{}`, {why}", path.join("::"), entry.path, path[0]))
}

/// The entry that `path` is by a `pub use` of the crate that it starts in ([`crate::reexports`]).
fn handed_on<'a>(path: &[String], node: &SyntaxNode, config: &'a Config, outside: Option<&Place<'_>>) -> Option<&'a DisallowedPath> {
    entry(config, &config.reexports.of_std(path)?).filter(|_| !hides_a_crate(node, outside, &path[0]))
}

/// Does a generic parameter of the item around `node` have the name `name`? It hides what the name would be.
fn is_generic(node: &SyntaxNode, outside: Option<&Place<'_>>, name: &str) -> bool {
    around(node, outside).into_iter().filter_map(ast::AnyHasGenericParams::cast).filter_map(|g| g.generic_param_list()).any(|list| {
        list.generic_params().any(|p| match p {
            ast::GenericParam::TypeParam(t) => t.name().is_some_and(|n| bare(n.text()) == name),
            ast::GenericParam::ConstParam(c) => c.name().is_some_and(|n| bare(n.text()) == name),
            ast::GenericParam::LifetimeParam(_) => false,
        })
    })
}

/// Does `path` start with the name of a generic parameter?
pub(super) fn starts_with_generic(path: &ast::Path, node: &SyntaxNode, outside: Option<&Place<'_>>) -> bool {
    let first = std::iter::successors(Some(path.clone()), ast::Path::qualifier).last();
    first.and_then(|p| p.segment()?.name_ref()).is_some_and(|n| is_generic(node, outside, bare(n.text())))
}

/// The crates of the configured paths other than std's, which a path may start in.
pub(super) fn crates(list: &[DisallowedPath]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for d in list {
        let root = d.path.split("::").next().unwrap_or_default();
        if !matches!(root, "std" | "core" | "alloc" | "") && !out.iter().any(|c| c == root) {
            out.push(root.to_string());
        }
    }
    out
}

/// The traits whose methods are the same item for any receiver that has them: those that no type of std has an inherent
/// method of the name of.
fn trait_method(name: &str) -> Option<[&'static str; 4]> {
    Some(match name {
        "clone" => ["std", "clone", "Clone", "clone"],
        "to_string" => ["std", "string", "ToString", "to_string"],
        "to_owned" => ["std", "borrow", "ToOwned", "to_owned"],
        "into" => ["std", "convert", "Into", "into"],
        "into_iter" => ["std", "iter", "IntoIterator", "into_iter"],
        _ => return None,
    })
}

/// A method call on a receiver whose type is on the page, and the method is one that the type has of its own (or one of
/// the traits above), when it is a configured one: the entry, and where clippy points, at the method's name.
fn method<'a>(node: &SyntaxNode, config: &'a Config, outside: Option<&Place<'_>>) -> Option<(&'a DisallowedPath, TextSize)> {
    let call = ast::MethodCallExpr::cast(node.clone())?;
    let name_ref = call.name_ref()?;
    let name = bare(name_ref.text()).to_string();
    if !config.disallowed_methods.iter().any(|d| last(d) == name) {
        return None;
    }
    let ty = type_of(&call.receiver()?, node, outside, 8)?;
    let own: Vec<String> = ty.iter().cloned().chain([name.clone()]).collect();
    let found = entry(config, &own).or_else(|| {
        let by_trait = trait_method(&name)?.map(str::to_string);
        entry(config, &by_trait)
    })?;
    Some((found, name_ref.syntax().text_range().start()))
}

/// The constructors whose result is the type that they are called on.
const CONSTRUCTORS: &[&str] = &["new", "with_capacity", "default", "from", "now", "from_secs", "from_millis", "from_micros", "from_nanos"];

/// Types that those constructors are not a constructor of, or that are traits.
const NOT_CONSTRUCTED: &[&str] = &["Path", "OsStr", "CStr", "Default", "From", "TryFrom", "Pin"];

/// The type that `expr` has, from what is written: a literal, a constructor of a type of std, a binding with a written type
/// or one that is a constructor's result. A type of std is a path in its one form, a primitive type is its name.
pub(super) fn type_of(expr: &ast::Expr, node: &SyntaxNode, outside: Option<&Place<'_>>, depth: u8) -> Option<Vec<String>> {
    if depth == 0 {
        return None;
    }
    match expr {
        ast::Expr::ParenExpr(p) => type_of(&p.expr()?, node, outside, depth),
        ast::Expr::RefExpr(r) => type_of(&r.expr()?, node, outside, depth),
        ast::Expr::Literal(l) => match l.kind() {
            ast::LiteralKind::String(_) => Some(vec!["str".into()]),
            ast::LiteralKind::Char(_) => Some(vec!["char".into()]),
            ast::LiteralKind::Bool(_) => Some(vec!["bool".into()]),
            ast::LiteralKind::IntNumber(n) => n.suffix().filter(|s| super::paths::is_primitive(s)).map(|s| vec![s.to_string()]),
            ast::LiteralKind::FloatNumber(n) => n.suffix().filter(|s| super::paths::is_primitive(s)).map(|s| vec![s.to_string()]),
            _ => None,
        },
        ast::Expr::CallExpr(call) => {
            let ast::Expr::PathExpr(callee) = call.expr()? else { return None };
            let path = callee.path()?;
            let mode = Mode { prelude: true, crates: &[] };
            let name = bare(path.segment()?.name_ref()?.text()).to_string();
            if path.qualifier().is_none() {
                // `Some(..)` and `Ok(..)`.
                let found = resolve(&path, Ns::Value, node, outside, &|_| false, &mode)?;
                return match found.as_slice() {
                    [a, b, c, d] if a == "std" && (d == "Some" || d == "Ok" || d == "Err") => Some(vec![a.clone(), b.clone(), c.clone()]),
                    _ => None,
                };
            }
            if !CONSTRUCTORS.contains(&name.as_str()) {
                return None;
            }
            let qualifier = path.qualifier()?;
            if starts_with_generic(&qualifier, node, outside) {
                return None;
            }
            let ty = resolve(&qualifier, Ns::Type, node, outside, &|_| false, &mode)?;
            constructed(&ty)
        }
        ast::Expr::MethodCallExpr(call) => {
            let name = bare(call.name_ref()?.text()).to_string();
            if call.arg_list()?.args().next().is_some() {
                return None;
            }
            match name.as_str() {
                "clone" => type_of(&call.receiver()?, node, outside, depth - 1),
                "to_string" => {
                    type_of(&call.receiver()?, node, outside, depth - 1).map(|_| ["std", "string", "String"].map(String::from).to_vec())
                }
                _ => None,
            }
        }
        ast::Expr::RangeExpr(r) => {
            let name = match (r.start().is_some(), r.end().is_some(), r.op_kind()?) {
                (true, true, ast::RangeOp::Exclusive) => "Range",
                (true, true, ast::RangeOp::Inclusive) => "RangeInclusive",
                (true, false, _) => "RangeFrom",
                (false, true, ast::RangeOp::Exclusive) => "RangeTo",
                (false, true, ast::RangeOp::Inclusive) => "RangeToInclusive",
                (false, false, _) => "RangeFull",
            };
            Some(["std", "ops", name].map(String::from).to_vec())
        }
        ast::Expr::RecordExpr(r) => {
            let path = r.path().filter(|p| !starts_with_generic(p, node, outside))?;
            constructed(&resolve(&path, Ns::Type, node, outside, &|_| false, &Mode { prelude: true, crates: &[] })?)
        }
        ast::Expr::PathExpr(p) => {
            let path = p.path()?;
            if path.qualifier().is_some() {
                return None;
            }
            binding_type(bare(path.segment()?.name_ref()?.text()), node, outside, depth - 1)
        }
        _ => None,
    }
}

/// The type of std that a path names, when it is one that a constructor is called on.
fn constructed(path: &[String]) -> Option<Vec<String>> {
    let path = canonical(path)?;
    let last = path.last()?;
    let is_type = path.first().is_some_and(|f| f == "std") && path.len() >= 3 && last.starts_with(|c: char| c.is_ascii_uppercase());
    (is_type && !NOT_CONSTRUCTED.contains(&last.as_str())).then_some(path)
}

/// The one binding of `name` in the function around `node`.
pub(super) fn binding(name: &str, node: &SyntaxNode, outside: Option<&Place<'_>>) -> Option<ast::IdentPat> {
    // The outermost function, which is in the file's own tree, and those that the arguments of each macro around `node` were put in.
    let mut functions: Vec<SyntaxNode> = Vec::new();
    let (mut at, mut place) = (node, outside);
    loop {
        functions.push(at.ancestors().filter(|n| n.kind() == SyntaxKind::FN).last()?);
        let Some(p) = place else { break };
        (at, place) = (p.call, p.outside);
    }
    let (file, arguments) = functions.split_last()?;
    let of_arguments = arguments.iter().map(|f| (f, super::facts::of_arguments(f, file)));
    let mut named = of_arguments.chain([(file, super::facts::of(file))]).flat_map(|(f, facts)| {
        crate::work::counted(facts.bindings.get(&(f.text_range().start(), name.to_string())).cloned().unwrap_or_default().into_iter())
    });
    let (pat, rest) = (named.next()?, named.next());
    rest.is_none().then_some(pat)
}

/// The type that is written for the parameter or the variable `pat`.
pub(super) fn written_type(pat: &ast::IdentPat) -> Option<ast::Type> {
    let parent = pat.syntax().parent()?;
    match ast::Param::cast(parent.clone()) {
        Some(param) => param.ty(),
        None => ast::LetStmt::cast(parent)?.ty(),
    }
}

/// The type that the one binding of `name` in the function has, when it is written or its value is a constructor's.
fn binding_type(name: &str, node: &SyntaxNode, outside: Option<&Place<'_>>, depth: u8) -> Option<Vec<String>> {
    let pat = binding(name, node, outside)?;
    if let Some(ty) = written_type(&pat) {
        return type_of_written(&ty, node, outside, &[]);
    }
    let stmt = ast::LetStmt::cast(pat.syntax().parent()?).filter(|s| s.let_else().is_none())?;
    type_of(&stmt.initializer()?, node, outside, depth)
}

/// The type that a type written as `ty` is, without the references: one of std's, or a path of one of the `crates`.
pub(super) fn type_of_written(ty: &ast::Type, node: &SyntaxNode, outside: Option<&Place<'_>>, crates: &[String]) -> Option<Vec<String>> {
    match ty {
        ast::Type::RefType(r) => type_of_written(&r.ty()?, node, outside, crates),
        ast::Type::ParenType(p) => type_of_written(&p.ty()?, node, outside, crates),
        ast::Type::PathType(p) => {
            if starts_with_generic(&p.path()?, node, outside) {
                return None;
            }
            let found = resolve(&p.path()?, Ns::Type, node, outside, &|_| false, &Mode { prelude: true, crates })?;
            match found.as_slice() {
                [prim] if super::paths::is_primitive(prim) => Some(found),
                [root, _, ..] if crates.contains(root) => Some(found),
                _ => constructed(&found),
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use crate::config::DisallowedPath;
    use crate::{Config, Level, Lint, lint_source};

    fn entry(path: &str) -> DisallowedPath {
        DisallowedPath { path: path.to_string(), reason: None, replacement: None, allow_invalid: false }
    }

    /// Where `text` has findings (line and column) with `paths` configured.
    fn found(paths: &[&str], text: &str) -> Vec<(u32, u32)> {
        found_with(paths.iter().map(|p| entry(p)).collect(), text).into_iter().map(|(l, c, _)| (l, c)).collect()
    }

    fn found_with(entries: Vec<DisallowedPath>, text: &str) -> Vec<(u32, u32, String)> {
        let mut config = Config::default();
        for &lint in Lint::ALL {
            config.set(lint, Level::Allow);
        }
        config.set(Lint::DisallowedMethods, Level::Warn);
        config.disallowed_methods = entries;
        lint_source(text, &config).into_iter().map(|f| (f.line, f.column, f.message)).collect()
    }

    #[test]
    fn a_path_of_std_names_nothing_in_a_no_std_crate() {
        let mut config = Config::default();
        config.set(Lint::DisallowedMethods, Level::Warn);
        config.no_std = true;
        config.disallowed_methods = vec![entry("std::mem::forget"), entry("core::mem::swap")];
        let text = "fn f(a: &mut u8, b: &mut u8) { core::mem::forget(1); core::mem::swap(a, b); }\n";
        assert_eq!(lint_source(text, &config).len(), 1);
        config.no_std = false;
        assert_eq!(lint_source(text, &config).len(), 2);
    }

    #[test]
    fn nothing_configured_is_nothing_found() {
        assert_eq!(found(&[], "fn f() { std::env::var(\"A\"); }\n").len(), 0);
    }

    #[test]
    fn a_path_is_found_as_written_or_imported() {
        let env = ["std::env::var"];
        assert_eq!(found(&env, "fn f() {\n    let _ = std::env::var(\"A\");\n}\n"), [(2, 13)]);
        assert_eq!(found(&env, "use std::env;\nfn f() { env::var(\"A\"); }\n"), [(2, 10)]);
        assert_eq!(found(&env, "use std::env::var;\nfn f() { var(\"A\"); }\n"), [(2, 10)]);
        assert_eq!(found(&env, "use std::env::var as v;\nfn f() { v(\"A\"); }\n"), [(2, 10)]);
        assert_eq!(found(&env, "use std::{env, io};\nfn f() { env::var(\"A\"); }\n"), [(2, 10)]);
        assert_eq!(found(&env, "fn f() { let g = std::env::var::<&str>; }\n"), [(1, 18)]);
        assert_eq!(found(&env, "fn f() { [\"a\"].map(std::env::var); }\n"), [(1, 20)]);
        assert_eq!(found(&env, "use std::env::*;\nfn f() { var(\"A\"); }\n"), [(2, 10)]);
    }

    #[test]
    fn another_function_of_the_name_is_not_found() {
        let env = ["std::env::var"];
        assert_eq!(found(&env, "mod env { pub fn var(_: &str) {} }\nfn f() { env::var(\"A\"); }\n").len(), 0);
        assert_eq!(found(&env, "fn var(_: &str) {}\nfn f() { var(\"A\"); }\n").len(), 0);
        assert_eq!(found(&env, "fn f(var: fn()) { var(); }\n").len(), 0);
        assert_eq!(found(&env, "use other::var;\nfn f() { var(); }\n").len(), 0);
        assert_eq!(found(&env, "use other::*;\nfn f() { var(); }\n").len(), 0);
        assert_eq!(found(&env, "fn f() { std::env::vars(); std::env::var_os(\"A\"); }\n").len(), 0);
        assert_eq!(found(&env, "use std::env::var;\nfn f() { let var = 1; var(); }\n").len(), 0);
    }

    #[test]
    fn the_crates_of_std_are_one() {
        assert_eq!(found(&["std::vec::Vec::new"], "fn f() { alloc::vec::Vec::<u8>::new(); }\n"), [(1, 10)]);
        assert_eq!(found(&["alloc::vec::Vec::new"], "fn f() { std::vec::Vec::<u8>::new(); }\n"), [(1, 10)]);
        assert_eq!(found(&["core::time::Duration::from_secs"], "fn f() { std::time::Duration::from_secs(1); }\n"), [(1, 10)]);
        assert_eq!(
            found(&["std::collections::HashMap::new"], "use std::collections::hash_map::HashMap;\nfn f() { HashMap::<u8, u8>::new(); }\n"),
            [(2, 10)]
        );
        assert_eq!(
            found(&["std::collections::hash_map::HashMap::new"], "use std::collections::HashMap as M;\nfn f() { M::<u8, u8>::new(); }\n"),
            [(2, 10)]
        );
        // `core` has no `vec`: the entry names nothing.
        assert_eq!(found(&["core::vec::Vec::new"], "fn f() { std::vec::Vec::<u8>::new(); }\n").len(), 0);
    }

    #[test]
    fn the_prelude_is_std() {
        assert_eq!(found(&["std::vec::Vec::new"], "fn f() { let _ = Vec::<u8>::new(); }\n"), [(1, 18)]);
        assert_eq!(found(&["alloc::boxed::Box::new"], "fn f() { let _ = Box::new(1); }\n"), [(1, 18)]);
        assert_eq!(found(&["std::mem::drop"], "fn f(x: u8) { drop(x); }\n"), [(1, 15)]);
        assert_eq!(found(&["core::option::Option::Some"], "fn f() { let _ = Some(1); }\n"), [(1, 18)]);
        assert_eq!(found(&["std::clone::Clone::clone"], "fn f(x: &u8) { Clone::clone(x); }\n"), [(1, 16)]);
        assert_eq!(found(&["std::vec::Vec::new"], "struct Vec;\nimpl Vec { fn new() {} }\nfn f() { Vec::new(); }\n").len(), 0);
        assert_eq!(found(&["std::vec::Vec::new"], "use other::Vec;\nfn f() { Vec::new(); }\n").len(), 0);
        assert_eq!(found(&["std::vec::Vec::new"], "use other::*;\nfn f() { Vec::new(); }\n").len(), 0);
    }

    #[test]
    fn a_crate_that_the_entry_names_is_a_path_as_written() {
        assert_eq!(found(&["tokio::spawn"], "fn f() { tokio::spawn(async {}); }\n"), [(1, 10)]);
        assert_eq!(found(&["tokio::spawn"], "use tokio::spawn;\nfn f() { spawn(async {}); }\n"), [(2, 10)]);
        assert_eq!(found(&["tokio::spawn"], "use tokio as t;\nfn f() { t::spawn(async {}); }\n"), [(2, 10)]);
        assert_eq!(found(&["tokio::spawn"], "mod tokio { pub fn spawn() {} }\nfn f() { tokio::spawn(); }\n").len(), 0);
        assert_eq!(found(&["tokio::spawn"], "fn f() { async_std::spawn(); smol::spawn(); }\n").len(), 0);
        assert_eq!(found(&["tokio::spawn"], "use tokio::*;\nfn f() { spawn(); }\n").len(), 0);
    }

    #[test]
    fn a_method_call_needs_a_receiver_of_a_type_on_the_page() {
        let leak = ["std::vec::Vec::leak"];
        assert_eq!(found(&leak, "fn f() {\n    let v: Vec<u8> = Vec::new();\n    v\n        .leak();\n}\n"), [(4, 10)]);
        assert_eq!(found(&leak, "fn f(v: Vec<u8>) { v.leak(); }\n"), [(1, 22)]);
        assert_eq!(found(&leak, "fn f(v: &mut Vec<u8>) { v.leak(); }\n"), [(1, 27)]);
        assert_eq!(found(&leak, "fn f() { Vec::<u8>::new().leak(); }\n"), [(1, 27)]);
        assert_eq!(found(&leak, "fn f() { let v = Vec::<u8>::with_capacity(1); v.leak(); }\n"), [(1, 49)]);
        assert_eq!(found(&leak, "fn f() { let v = Vec::<u8>::new(); let w = v.clone(); w.leak(); }\n"), [(1, 57)]);
        // Nothing says what `v` is.
        assert_eq!(found(&leak, "fn f(v: impl Sized) { v.leak(); }\n").len(), 0);
        assert_eq!(found(&leak, "fn f() { let v = g(); v.leak(); }\n").len(), 0);
        assert_eq!(found(&leak, "fn f() { let v = vec![1]; v.leak(); }\n").len(), 0);
        assert_eq!(found(&leak, "fn f(v: Vec<u8>) { let v = g(); v.leak(); }\n").len(), 0);
        assert_eq!(found(&leak, "fn f(v: Vec<u8>) { |v| v.leak(); }\n").len(), 0);
        assert_eq!(found(&leak, "fn f<Vec>(v: Vec) { v.leak(); }\n").len(), 0);
        assert_eq!(found(&leak, "struct Vec;\nfn f(v: Vec) { v.leak(); }\n").len(), 0);
        assert_eq!(found(&leak, "fn f(v: Vec<u8>) { v.leak_not(); v.clone(); }\n").len(), 0);
    }

    #[test]
    fn a_literal_has_its_type() {
        assert_eq!(found(&["str::trim"], "fn f() { \"a\".trim(); }\n"), [(1, 14)]);
        assert_eq!(found(&["u8::pow"], "fn f() { 2u8.pow(2); }\n"), [(1, 14)]);
        assert_eq!(found(&["u8::pow"], "fn f() { 2.pow(2); }\n").len(), 0);
        assert_eq!(found(&["char::is_alphabetic"], "fn f() { 'a'.is_alphabetic(); }\n"), [(1, 14)]);
    }

    #[test]
    fn a_trait_method_is_the_trait_s_for_a_receiver_of_std() {
        let clone = ["std::clone::Clone::clone"];
        assert_eq!(found(&clone, "fn f(s: String) { s.clone(); }\n"), [(1, 21)]);
        assert_eq!(found(&["std::string::ToString::to_string"], "fn f() { \"a\".to_string(); }\n"), [(1, 14)]);
        assert_eq!(found(&clone, "fn f(s: S) { s.clone(); }\n").len(), 0);
        assert_eq!(found(&clone, "fn f() { let s = S::new(); s.clone(); }\n").len(), 0);
    }

    #[test]
    fn an_inherent_method_of_an_option_is_found_through_its_constructor() {
        assert_eq!(found(&["std::option::Option::take"], "fn f() { let mut o = Some(1); o.take(); }\n"), [(1, 33)]);
        assert_eq!(found(&["core::result::Result::unwrap"], "fn f() { Ok::<u8, u8>(1).unwrap(); }\n").len(), 1);
    }

    #[test]
    fn the_reason_is_in_the_message_and_the_replacement_is_suggested() {
        let with = |reason: Option<&str>, replacement: Option<&str>| {
            let entry = DisallowedPath {
                path: "std::env::var".into(),
                reason: reason.map(String::from),
                replacement: replacement.map(String::from),
                allow_invalid: false,
            };
            // The second is in the arguments of a macro, where there is no suggestion yet: the message has the help.
            let mut found = found_with(vec![entry], "fn f() { std::env::var(\"A\"); dbg!(std::env::var(\"A\")); }\n");
            (found.remove(0).2, found.remove(0).2)
        };
        let said = |more: &str| format!("use of a disallowed method `std::env::var`{more}");
        assert_eq!(with(None, None), (said(""), said("")));
        assert_eq!(with(Some("no env"), None), (said("\n  = note: no env"), said("\n  = note: no env")));
        assert_eq!(with(Some("use ours"), Some("ours::var")), (said(""), said("\n  = help: use ours: `ours::var`")));
        assert_eq!(with(None, Some("ours::var")), (said(""), said("\n  = help: use: `ours::var`")));
    }

    #[test]
    fn the_last_of_two_entries_for_one_item_speaks() {
        let mut first = entry("std::env::var");
        first.reason = Some("first".into());
        let mut second = entry("std::env::var");
        second.reason = Some("second".into());
        let found = found_with(vec![first, second], "fn f() { std::env::var(\"A\"); }\n");
        assert_eq!(found.len(), 1);
        assert!(found[0].2.ends_with("second"));
    }

    #[test]
    fn an_allow_applies() {
        let env = ["std::env::var"];
        assert_eq!(found(&env, "#[allow(clippy::disallowed_methods)]\nfn f() { std::env::var(\"A\"); }\n").len(), 0);
    }
}
