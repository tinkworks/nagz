//! `main_recursion`, ported from clippy 1.100.1's `main_recursion.rs`: a call of the program's `main` with no arguments,
//! in a program that doesn't say it is `no_std`.
//!
//! What a call names is for [`crate::names`], which knows the crate's modules: so a file makes a [`Candidate`] of each
//! call of something called `main`, and [`crate::gated`] asks whether it is the root's.

use crate::Lint;
use crate::gated::{Candidate, Via, When};
use crate::krate::Crate;
use crate::names::Names;
use crate::outline::Item;
use crate::syntax::segments;
use ra_ap_syntax::ast::{self, HasArgList, HasAttrs, HasName};
use ra_ap_syntax::{AstNode, NodeOrToken, SyntaxKind, SyntaxNode, SyntaxToken};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;

/// A call and the names of its callee's path.
type Call = (SyntaxNode, Vec<String>);

thread_local! {
    static CALLS: RefCell<Option<(SyntaxNode, Rc<Vec<Call>>)>> = const { RefCell::new(None) };
}

/// The calls with no argument in a file of a path that ends in `main`, or in a name that a `use` gives to one, with the
/// names of the path: found once for the file.
fn calls_of_main(item: &SyntaxNode) -> Rc<Vec<Call>> {
    let root = item.ancestors().last().unwrap_or_else(|| item.clone());
    CALLS.with(|last| {
        let mut last = last.borrow_mut();
        if let Some((_, calls)) = last.as_ref().filter(|(known, _)| *known == root) {
            return Rc::clone(calls);
        }
        let idents = |name: &str| -> Vec<SyntaxToken> {
            root.descendants_with_tokens()
                .filter_map(NodeOrToken::into_token)
                .filter(|t| t.kind() == SyntaxKind::IDENT && t.text() == name)
                .collect()
        };
        let mut names: HashSet<String> = HashSet::new();
        let mut tokens = idents("main");
        if !tokens.is_empty() {
            names.insert("main".to_string());
            for tree in root.descendants().filter_map(ast::UseTree::cast) {
                let renamed = tree.rename().and_then(|r| r.name());
                if let (Some(path), Some(name)) = (tree.path().and_then(|p| segments(&p)), renamed)
                    && path.last().is_some_and(|n| n == "main")
                {
                    names.insert(name.text().to_string());
                }
            }
            for name in names.iter().filter(|n| *n != "main") {
                tokens.extend(idents(name));
            }
        }
        let mut calls = Vec::new();
        let mut seen: HashSet<SyntaxNode> = HashSet::new();
        for token in tokens {
            // The name of a segment of the path of a call's callee.
            let Some(call) = token.parent_ancestors().find_map(ast::CallExpr::cast) else { continue };
            let no_arguments = call.arg_list().is_some_and(|a| a.args().next().is_none());
            let Some(ast::Expr::PathExpr(callee)) = call.expr().filter(|_| no_arguments) else { continue };
            let Some(path) = callee.path() else { continue };
            let Some(path_names) = segments(&path) else { continue };
            let last_segment = path.segment().and_then(|s| s.name_ref());
            // The last segment is the token itself.
            if last_segment.is_some_and(|n| n.syntax().text_range() == token.text_range()) && seen.insert(call.syntax().clone()) {
                calls.push((call.syntax().clone(), path_names));
            }
        }
        let calls = Rc::new(calls);
        *last = Some((root, Rc::clone(&calls)));
        calls
    })
}

/// Does a block between `call` and `item` have something called `name`, which the call may mean instead? `known` has
/// what each block said of a name, so that the calls in one block read it once.
fn shadowed(call: &SyntaxNode, item: &SyntaxNode, name: &str, known: &mut HashMap<(SyntaxNode, String), bool>) -> bool {
    call.ancestors().take_while(|a| a != item).filter(|a| a.kind() == SyntaxKind::STMT_LIST).any(|block| {
        *known.entry((block.clone(), name.to_string())).or_insert_with(|| {
            block.descendants().any(|n| match n.kind() {
                SyntaxKind::NAME => {
                    n.parent().is_some_and(|p| p.parent().as_ref() == Some(&block) || p.kind() == SyntaxKind::IDENT_PAT) && n.text() == name
                }
                _ => false,
            })
        })
    })
}

/// The calls of `main` in an item, not those in the modules inside it (their items are their own).
pub(crate) fn candidates(item: &SyntaxNode, out: &mut Vec<Candidate>) {
    if !matches!(item.kind(), SyntaxKind::FN | SyntaxKind::IMPL | SyntaxKind::TRAIT | SyntaxKind::CONST | SyntaxKind::STATIC) {
        return;
    }
    let calls = calls_of_main(item);
    let mut known = HashMap::new();
    for (call, names) in calls.iter() {
        // In this item, and in no module of it.
        let mut around = call.ancestors().skip(1).take_while(|a| a != item);
        if !call.ancestors().any(|a| a == *item) || around.any(|a| a.kind() == SyntaxKind::MODULE) {
            continue;
        }
        let Some(callee) = ast::CallExpr::cast(call.clone()).and_then(|c| c.expr()) else { continue };
        if shadowed(call, item, names.last().map_or("", String::as_str), &mut known) {
            continue;
        }
        out.push(Candidate {
            lint: Lint::MainRecursion,
            node: call.clone(),
            start: callee.syntax().text_range().start(),
            message: format!("recursing into entrypoint `{}`", callee.syntax().text()),
            when: When::Always,
            via: Via::Entry(names.clone()),
            traits: Vec::new(),
            hides: Vec::new(),
            asks: None,
            unbuilt: None,
            spare: false,
        });
    }
}

/// Is the call `path`, in the module `m`, one of the root's `main` in a program that starts there?
pub(crate) fn is_the_entry(
    krate: &Crate<'_>,
    names: &Names<'_, '_>,
    m: usize,
    path: &[String],
    read: &dyn Fn(&Path) -> Option<String>,
) -> bool {
    if !krate.entry || krate.modules.is_empty() {
        return false;
    }
    let root = &krate.modules[0];
    let at = names.values(m, path);
    // Under a `cfg`, two of them are in no build together.
    let is_main = |&(module, i): &(usize, usize)| module == 0 && matches!(&root.items[i], Item::Fn { name, .. } if name == "main");
    if at.is_empty() || !at.iter().all(is_main) {
        return false;
    }
    !root_says_no_main(root.file, read)
}

/// `#![no_std]` (clippy's own reason) or `#![no_main]` (there is no entry point then) in the crate's root, or either one
/// under a `cfg_attr`.
fn root_says_no_main(file: &Path, read: &dyn Fn(&Path) -> Option<String>) -> bool {
    let Some(text) = read(file) else { return false };
    if !text.contains("no_std") && !text.contains("no_main") {
        return false;
    }
    // One that nests too deep may say it.
    crate::nesting::tree(&text).is_none_or(|file| {
        file.attrs().any(|a| {
            let text = crate::modtree::attr_text(&a);
            text.contains("no_std") || text.contains("no_main")
        })
    })
}

#[cfg(test)]
mod tests {
    use crate::Lint;
    use crate::crate_lints::tests::found;

    fn of(files: &[(&str, &str)]) -> Vec<String> {
        found(files, Lint::MainRecursion)
    }

    #[test]
    fn only_a_program_has_an_entry_point() {
        let main = "fn main() {\n    main();\n}\n";
        assert_eq!(of(&[("src/main.rs", main)]), ["src/main.rs:2"]);
        assert_eq!(of(&[("src/lib.rs", main)]), [""; 0]);
        assert_eq!(of(&[("src/bin/x.rs", main)]), ["src/bin/x.rs:2"]);
        // An example is a program, and clippy reports in it.
        assert_eq!(of(&[("examples/x.rs", main)]), ["examples/x.rs:2"]);
        assert_eq!(of(&[("build.rs", main)]), ["build.rs:2"]);
        assert_eq!(of(&[("tests/x.rs", main)]), [""; 0]);
        // Without the harness, a test and a benchmark start at their own.
        let no_harness = "[package]\nname = \"a\"\nedition = \"2024\"\n[[test]]\nname = \"x\"\nharness = false\n[[bench]]\nname = \"y\"\nharness = false\n";
        let files = [("Cargo.toml", no_harness), ("tests/x.rs", main), ("benches/y.rs", main)];
        assert_eq!(of(&files), ["benches/y.rs:2", "tests/x.rs:2"]);
    }

    #[test]
    fn an_example_built_as_a_library_has_no_entry_point() {
        let main = "fn main() {\n    main();\n}\n";
        let manifest = "[package]\nname = \"a\"\nedition = \"2024\"\n[[example]]\nname = \"x\"\ncrate-type = [\"lib\"]\n";
        assert_eq!(of(&[("Cargo.toml", manifest), ("examples/x.rs", main)]), [""; 0]);
        let underscore = manifest.replace("crate-type", "crate_type");
        assert_eq!(of(&[("Cargo.toml", &underscore), ("examples/x.rs", main)]), [""; 0]);
        let both = manifest.replace("[\"lib\"]", "[\"bin\"]");
        assert_eq!(of(&[("Cargo.toml", &both), ("examples/x.rs", main)]), ["examples/x.rs:2"]);
    }

    #[test]
    fn a_no_std_or_no_main_program_has_none() {
        let main = "fn main() {\n    main();\n}\n";
        assert_eq!(of(&[("src/main.rs", &format!("#![no_std]\n{main}"))]), [""; 0]);
        assert_eq!(of(&[("src/main.rs", &format!("#![no_main]\n{main}"))]), [""; 0]);
        assert_eq!(of(&[("src/main.rs", &format!("#![cfg_attr(not(test), no_std)]\n{main}"))]), [""; 0]);
        assert_eq!(of(&[("src/main.rs", &format!("#![allow(dead_code)]\n{main}"))]), ["src/main.rs:3"]);
    }

    #[test]
    fn a_call_is_the_entry_when_the_roots_main_is_what_it_names() {
        let files = [
            ("src/main.rs", "mod a;\nmod b;\nfn main() {}\n"),
            ("src/a.rs", "pub fn f() {\n    crate::main();\n    super::main();\n    main();\n}\nfn main() {}\n"),
            ("src/b.rs", "use crate::main as start;\nuse crate::main;\npub fn f() {\n    start();\n    main();\n    main(1);\n}\n"),
        ];
        assert_eq!(of(&files), ["src/a.rs:2", "src/a.rs:3", "src/b.rs:4", "src/b.rs:5"]);
    }

    #[test]
    fn what_is_shadowed_in_a_block_is_another_main() {
        let text = "fn main() {\n    fn main() {}\n    main();\n}\nfn other() {\n    let main = || {};\n    main();\n}\n";
        assert_eq!(of(&[("src/main.rs", text)]), [""; 0]);
    }
}
