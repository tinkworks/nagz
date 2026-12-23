//! `items_after_statements`: an item in a block after a statement that isn't one.

use super::{Sink, statements};
use crate::Lint;
use crate::source::head_start;
use crate::syntax::walk::nodes;
use ra_ap_syntax::SyntaxNode;
use ra_ap_syntax::ast::{self, AstNode};
use std::cell::RefCell;
use std::collections::HashSet;

/// Run the lint on `node`, the statements of a block.
pub(super) fn check(node: &SyntaxNode, sink: &mut Sink<'_>) {
    // Only an item among the statements can be found, and most blocks have none.
    if !node.children().any(|c| ast::Item::can_cast(c.kind())) {
        return;
    }
    let Some(list) = ast::StmtList::cast(node.clone()) else { return };
    // Whether an attribute macro rewrites the function is asked only of a block that has something to report.
    let rewritten = std::cell::OnceCell::new();
    let rewritten = || *rewritten.get_or_init(|| body_of_a_rewritten_function(node));
    let mut statements = crate::work::counted(statements(&list));
    // Those before the first statement are skipped: what may be an item or a statement, and is no more known than that,
    // isn't one.
    if !statements.by_ref().any(|stmt| what_it_is(&stmt) == What::Statement) {
        return;
    }
    for stmt in statements {
        match (what_it_is(&stmt), &stmt) {
            (What::Item, ast::Stmt::Item(item)) => {
                if rewritten() {
                    return;
                }
                sink(
                    Lint::ItemsAfterStatements,
                    item.syntax(),
                    head_start(item.syntax()),
                    "adding items after statements is confusing, since items exist from the start of the scope".into(),
                );
            }
            (What::Item | What::Macro | What::Statement, _) => {}
            // clippy stops at an item that a macro writes, and this doesn't know whether one does.
            (What::Unknown, _) => return,
            // The item is found, and the impls that its `derive` writes are what clippy stops at.
            (What::Derives, _) => {
                if let ast::Stmt::Item(item) = &stmt
                    && !rewritten()
                {
                    sink(
                        Lint::ItemsAfterStatements,
                        item.syntax(),
                        head_start(item.syntax()),
                        "adding items after statements is confusing, since items exist from the start of the scope".into(),
                    );
                }
                return;
            }
        }
    }
}

#[derive(PartialEq)]
enum What {
    /// An item that is in the source.
    Item,
    /// A `macro_rules!`, which clippy doesn't count.
    Macro,
    /// A statement, or a call of a macro of std's that writes expressions.
    Statement,
    /// A call of a macro that may write items, or an item that an attribute macro may replace.
    Unknown,
    /// An item that is in the source and has a `derive`, which writes an item after it.
    Derives,
}

fn what_it_is(stmt: &ast::Stmt) -> What {
    match stmt {
        ast::Stmt::LetStmt(_) => What::Statement,
        ast::Stmt::ExprStmt(e) => match e.expr() {
            Some(ast::Expr::MacroExpr(m)) => m.macro_call().map_or(What::Unknown, |c| of_call(&c)),
            _ => What::Statement,
        },
        ast::Stmt::Item(ast::Item::MacroRules(_) | ast::Item::MacroDef(_)) => What::Macro,
        ast::Stmt::Item(ast::Item::MacroCall(call)) => of_call(call),
        ast::Stmt::Item(item) => of_attributes(item),
    }
}

fn of_call(call: &ast::MacroCall) -> What {
    let known = call.path().is_some_and(|p| {
        let std = p.qualifier().is_none_or(|q| matches!(q.to_string().as_str(), "std" | "core" | "alloc" | "::std" | "::core"));
        std && p.segment().and_then(|s| s.name_ref()).is_some_and(|n| EXPRESSIONS.contains(&n.text()))
    });
    // The logging macros of `log` and `tracing` write statements: by their path, or by a name that the file imports from them.
    // A name that nothing says is of them may be a macro of the package that writes nothing (clap's `debug!`).
    let logging = call.path().is_some_and(|p| match p.qualifier() {
        Some(q) => matches!(q.to_string().as_str(), "log" | "tracing" | "::log" | "::tracing"),
        None => p.segment().and_then(|s| s.name_ref()).is_some_and(|n| imports_logging(call.syntax(), n.text())),
    }) && call.path().and_then(|p| p.segment()).and_then(|s| s.name_ref()).is_some_and(|n| LOGGING.contains(&n.text()));
    if known || logging { What::Statement } else { What::Unknown }
}

thread_local! {
    /// The last file asked about, and the names that it imports from `log` and `tracing`: one scan of a file.
    static IMPORTED: RefCell<Option<(SyntaxNode, HashSet<String>)>> = const { RefCell::new(None) };
}

/// Does the file of `node` import `name` from `log` or `tracing`?
fn imports_logging(node: &SyntaxNode, name: &str) -> bool {
    let Some(root) = crate::work::counted(node.ancestors()).last() else { return false };
    IMPORTED.with_borrow_mut(|last| {
        if !last.as_ref().is_some_and(|(cached, _)| *cached == root) {
            let mut names = HashSet::new();
            for tree in nodes(&root, ast::Use::can_cast).filter_map(ast::Use::cast).filter_map(|u| u.use_tree()) {
                collect(&tree, false, &mut names);
            }
            *last = Some((root.clone(), names));
        }
        last.as_ref().is_some_and(|(_, names)| names.contains(name))
    })
}

/// The names that `tree` brings in, when it is of `log` or `tracing`, which `from` says of the path so far.
fn collect(tree: &ast::UseTree, from: bool, names: &mut HashSet<String>) {
    let first = tree.path().and_then(|p| std::iter::successors(Some(p), ast::Path::qualifier).last());
    let first_name = first.and_then(|p| p.segment()).and_then(|s| s.name_ref()).map(|n| n.text().to_string());
    let from = from || first_name.as_deref().is_some_and(|n| matches!(n, "log" | "tracing"));
    if let Some(list) = tree.use_tree_list() {
        list.use_trees().for_each(|t| collect(&t, from, names));
    } else if from {
        let leaf = tree.path().and_then(|p| p.segment()).and_then(|s| s.name_ref());
        names.extend(leaf.map(|n| n.text().to_string()));
    }
}

/// The macros of `log` and `tracing` that write a statement.
const LOGGING: &[&str] = &[
    "debug",
    "debug_span",
    "error",
    "error_span",
    "event",
    "info",
    "info_span",
    "log",
    "span",
    "trace",
    "trace_span",
    "warn",
    "warn_span",
];

/// The macros of std that write an expression and no item.
const EXPRESSIONS: &[&str] = &[
    "assert",
    "assert_eq",
    "assert_ne",
    "cfg",
    "column",
    "compile_error",
    "concat",
    "dbg",
    "debug_assert",
    "debug_assert_eq",
    "debug_assert_ne",
    "env",
    "eprint",
    "eprintln",
    "file",
    "format",
    "format_args",
    "include_bytes",
    "include_str",
    "line",
    "matches",
    "module_path",
    "option_env",
    "panic",
    "print",
    "println",
    "stringify",
    "todo",
    "try",
    "unimplemented",
    "unreachable",
    "vec",
    "write",
    "writeln",
];

/// Is `node` the body of a function that an attribute macro may rewrite? One that wraps the body in a block of its own,
/// as `#[tracing::instrument]` does, leaves clippy nothing to lint in that block's items (the blocks in it are still
/// linted). `#[tokio::main]`, `#[tokio::test]`, `#[async_trait]` and `#[test]` don't.
fn body_of_a_rewritten_function(node: &SyntaxNode) -> bool {
    use ast::HasAttrs;
    let Some(function) = node.parent().and_then(|block| block.parent()).and_then(ast::Fn::cast) else { return false };
    function.attrs().any(|attr| !is_known(&name_of(&attr)))
}

/// The name of an attribute, with its path: `tokio::main`, `allow`.
fn name_of(attr: &ast::Attr) -> String {
    let text = attr.syntax().text().to_string();
    text.trim_start_matches('#')
        .trim_start_matches('!')
        .trim_start_matches('[')
        .chars()
        .take_while(|c| !matches!(c, '(' | '=' | ']'))
        .filter(|c| !c.is_whitespace())
        .collect()
}

/// An attribute that rustc has, or a macro whose effect on a function's body is known.
fn is_known(name: &str) -> bool {
    matches!(
        name,
        "allow"
            | "warn"
            | "deny"
            | "forbid"
            | "expect"
            | "cfg"
            | "cfg_attr"
            | "doc"
            | "inline"
            | "must_use"
            | "deprecated"
            | "repr"
            | "non_exhaustive"
            | "track_caller"
            | "cold"
            | "no_mangle"
            | "link"
            | "link_name"
            | "export_name"
            | "used"
            | "automatically_derived"
            | "macro_use"
            | "path"
            | "unsafe"
            | "target_feature"
            | "ignore"
            | "should_panic"
            | "test"
            | "bench"
            | "instruction_set"
            | "naked"
            | "tokio::main"
            | "tokio::test"
            | "async_trait"
            | "async_trait::async_trait"
    ) || name.starts_with("rustfmt::")
        || name.starts_with("clippy::")
}

/// What the attributes of `item` do to it: an attribute that isn't one of rustc's own may be a macro that writes other items
/// or none, and `derive` writes the impls.
fn of_attributes(item: &ast::Item) -> What {
    use ast::HasAttrs;
    let mut out = What::Item;
    for attr in item.attrs() {
        let name = name_of(&attr);
        if matches!(name.as_str(), "derive" | "cfg_attr") && attr.syntax().text().to_string().contains("derive") {
            if attr.syntax().text().to_string().split_whitespace().collect::<String>() != "#[derive()]" {
                out = What::Derives;
            }
        } else if !is_known(&name) && !matches!(out, What::Derives) {
            // `#[serde(..)]` and the like are helpers of a `derive`, and nothing else is known here.
            return What::Unknown;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use crate::Lint;
    use crate::syntax::tests::places;

    fn found(body: &str) -> Vec<(u32, u32)> {
        places(Lint::ItemsAfterStatements, &format!("fn f() {{\n{body}\n}}\n"))
    }

    #[test]
    fn the_body_that_an_attribute_macro_rewrites_is_left_alone() {
        let found = |attr: &str, body: &str| places(Lint::ItemsAfterStatements, &format!("{attr}\nfn f() {{\n{body}\n}}\n"));
        // Verified with clippy and the macros: `#[tracing::instrument]` wraps the body in a block of its own.
        assert_eq!(found("#[tracing::instrument]", "g();\nfn h() {}"), []);
        assert_eq!(found("#[instrument(skip(a))]", "g();\nfn h() {}"), []);
        assert_eq!(found("#[tracing::instrument]", "if a {\ng();\nfn h() {}\n}"), [(5, 1)]);
        assert_eq!(found("#[tracing::instrument]", "let c = || {\ng();\nfn h() {}\n};"), [(5, 1)]);
        assert_eq!(found("#[tracing::instrument]\n#[inline]", "g();\nfn h() {}"), []);
        for attr in [
            "#[tokio::main]",
            "#[tokio::test]",
            "#[test]",
            "#[inline]",
            "#[allow(unused)]",
            "#[rustfmt::skip]",
            "#[async_trait::async_trait]",
        ] {
            assert_eq!(found(attr, "g();\nfn h() {}"), [(4, 1)], "{attr}");
        }
    }

    #[test]
    fn a_logging_macro_is_a_statement() {
        assert_eq!(found("debug!(\"a\");\nfn h() {}"), []);
        assert_eq!(found("tracing::info!(\"a\");\nfn h() {}"), [(3, 1)]);
        assert_eq!(places(Lint::ItemsAfterStatements, "use tracing::{debug, info};\nfn f() {\ninfo!(\"a\");\nfn h() {}\n}\n"), [(4, 1)]);
        assert_eq!(places(Lint::ItemsAfterStatements, "use log::debug;\nfn f() {\ndebug!(\"a\");\nfn h() {}\n}\n"), [(4, 1)]);
        assert_eq!(places(Lint::ItemsAfterStatements, "use crate::debug;\nfn f() {\ndebug!(\"a\");\nfn h() {}\n}\n"), []);
        assert_eq!(found("my::debug!(\"a\");\nfn h() {}"), []);
        assert_eq!(found("mine!(\"a\");\nfn h() {}"), []);
    }

    #[test]
    fn what_a_derive_writes_ends_the_lint_after_its_item() {
        // clippy stops at the first item that a macro wrote: the impl after the item that has the `derive`.
        assert_eq!(found("g();\n#[derive(Debug)]\nstruct S;\nimpl S {}\nfn h() {}"), [(4, 1)]);
        assert_eq!(found("g();\nfn h() {}\n#[derive(Clone, Debug)]\nenum E {}\nconst C: u8 = 1;"), [(3, 1), (5, 1)]);
        assert_eq!(found("g();\n#[derive(Debug)]\n#[allow(unused)]\nstruct S;\nfn h() {}"), [(5, 1)]);
        assert_eq!(found("g();\n#[cfg_attr(test, derive(Debug))]\nstruct S;\nfn h() {}"), [(4, 1)]);
        // Nothing is written by an empty `derive`, or one that is before the first statement.
        assert_eq!(found("g();\n#[derive()]\nstruct S;\nfn h() {}"), [(4, 1), (5, 1)]);
        assert_eq!(found("#[derive(Debug)]\nstruct S;\ng();\nfn h() {}"), [(5, 1)]);
        // An attribute that isn't rustc's may be a macro that replaces the item.
        assert_eq!(found("g();\n#[wasm_bindgen]\nfn h() {}\nfn i() {}"), []);
        assert_eq!(found("g();\n#[my_attribute]\nfn h() {}\nfn i() {}"), []);
    }

    #[test]
    fn an_item_after_a_statement_is_found_where_it_starts() {
        assert_eq!(found("let a = 1;\nfn g() {}"), [(3, 1)]);
        assert_eq!(
            found(
                "g();\nstruct S;\nenum E {}\nuse std::io;\nconst C: u8 = 1;\nstatic D: u8 = 1;\nimpl S {}\nmod m {}\ntrait T {}\ntype A = u8;"
            ),
            [(3, 1), (4, 1), (5, 1), (6, 1), (7, 1), (8, 1), (9, 1), (10, 1), (11, 1)]
        );
        assert_eq!(found("let a = 1;\n#[inline]\npub fn g() {}"), [(4, 1)]);
        assert_eq!(found("let a = 1;\n/// doc\nfn g() {}"), [(4, 1)]);
        assert_eq!(found("let a = 1; fn g() {} fn h() {}"), [(2, 12), (2, 22)]);
        assert_eq!(found("let a = 1;\nfn g() {}\na"), [(3, 1)]);
        assert_eq!(found("fn g() {}\nlet a = 1;\nfn h() {}"), [(4, 1)]);
        assert_eq!(found("use std::io;\nlet a = 1;\nuse std::fmt;"), [(4, 1)]);
        assert_eq!(found("g();\nfn g() {}"), [(3, 1)]);
        assert_eq!(found("if a() {\n    g();\n    fn h() {}\n}"), [(4, 5)]);
        assert_eq!(found("let c = || {\n    g();\n    fn h() {}\n};"), [(4, 5)]);
        assert_eq!(found("println!();\nfn g() {}"), [(3, 1)]);
        assert_eq!(found("assert!(true);\nfn g() {}"), [(3, 1)]);
    }

    #[test]
    fn an_item_before_every_statement_or_alone_is_not() {
        assert_eq!(found("fn g() {}\nfn h() {}\ng();"), []);
        assert_eq!(found("fn g() {}\nlet a = 1;"), []);
        assert_eq!(found("fn g() {}"), []);
        assert_eq!(found("fn g() {}\nuse std::io;\nstruct S;"), []);
        assert_eq!(found("g();\n1"), []);
        assert_eq!(found(""), []);
        assert_eq!(found("macro_rules! m { () => {} }\nfn g() {}\ng();"), []);
        assert_eq!(found(";\nfn g() {}\ng();"), []);
        assert_eq!(found("fn g() {}\n;\nlet a = 1;"), []);
    }

    #[test]
    fn a_macro_is_no_item_of_its_own() {
        // `macro_rules!` is no item to clippy here, before or after.
        assert_eq!(found("let a = 1;\nmacro_rules! m { () => {} }"), []);
        assert_eq!(found("let a = 1;\nmacro_rules! m { () => {} }\nfn g() {}"), [(4, 1)]);
        assert_eq!(found("macro_rules! m { () => {} }\nlet a = 1;\nfn g() {}"), [(4, 1)]);
    }

    #[test]
    fn a_call_of_a_macro_that_may_write_items_ends_the_lint() {
        assert_eq!(found("let a = 1;\nm!();\nfn g() {}"), []);
        assert_eq!(found("let a = 1;\nfn g() {}\nm!{}\nfn h() {}"), [(3, 1)]);
        assert_eq!(found("let a = 1;\nfn g() {}\nthread_local! { static X: u8 = 1; }\nfn h() {}"), [(3, 1)]);
        // Before the first statement, what it writes may be items or statements: the items after it are no more known.
        assert_eq!(found("m!{}\nfn g() {}\nlet a = 1;\nfn h() {}"), [(5, 1)]);
        assert_eq!(found("m!{}\nfn g() {}"), []);
        assert_eq!(found("m!();\nfn g() {}\nlet a = 1;\nfn h() {}"), [(5, 1)]);
    }

    #[test]
    fn a_level_on_the_item_applies() {
        assert_eq!(found("let a = 1;\n#[allow(clippy::items_after_statements)]\nfn g() {}\nfn h() {}"), [(5, 1)]);
        assert_eq!(found("#[allow(clippy::items_after_statements)]\nlet a = 1;\nfn g() {}"), [(4, 1)]);
    }
}
