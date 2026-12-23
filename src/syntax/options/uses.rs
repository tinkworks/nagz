//! Where a name is used: the mentions of locals in an expression and before it, and whether a use may mutate the local.
//!
//! clippy asks the compiler which local each path is and which places a use borrows mutably. This has the names: a mention is
//! a path of one segment, or an identifier in the arguments of a macro, and a use mutates unless what is around it says it can't.

use super::super::Place;
use super::super::idioms::around;
use super::ty::{Cx, Ty};
use ra_ap_syntax::ast::{self, AstNode};
use ra_ap_syntax::{NodeOrToken, SyntaxKind, SyntaxNode, SyntaxToken, TextRange};

/// A use of a name that may be a local.
pub(super) struct Mention {
    pub(super) name: String,
    /// The path expression, or the macro call's token tree that the name is in.
    pub(super) node: SyntaxNode,
    /// The macro whose arguments the name is in.
    pub(super) macro_name: Option<String>,
}

/// The mentions of names that may be locals in `root`.
pub(super) fn mentions(root: &SyntaxNode) -> Vec<Mention> {
    mentions_where(root, &|_| true)
}

/// The mentions in `root` whose place `wanted` takes.
fn mentions_where(root: &SyntaxNode, wanted: &dyn Fn(TextRange) -> bool) -> Vec<Mention> {
    let mut out = Vec::new();
    for element in crate::work::counted(root.descendants_with_tokens()) {
        if !wanted(element.text_range()) {
            continue;
        }
        match element {
            NodeOrToken::Node(node) if node.kind() == SyntaxKind::NAME_REF => {
                let Some(segment) = node.parent().filter(|p| p.kind() == SyntaxKind::PATH_SEGMENT) else {
                    // `Foo { x }`.
                    if let Some(field) = node.parent().filter(|p| p.kind() == SyntaxKind::RECORD_EXPR_FIELD)
                        && field.children_with_tokens().all(|c| c.kind() != SyntaxKind::COLON)
                    {
                        push(&mut out, &node.text().to_string(), field, None);
                    }
                    continue;
                };
                let Some(path) = segment.parent().filter(|p| p.kind() == SyntaxKind::PATH) else { continue };
                let Some(expr) = path.parent().filter(|p| p.kind() == SyntaxKind::PATH_EXPR) else { continue };
                if ast::Path::cast(path).is_some_and(|p| p.qualifier().is_none()) {
                    push(&mut out, &node.text().to_string(), expr, None);
                }
            }
            NodeOrToken::Token(token) => {
                let Some(tree) = token.parent().filter(|p| p.kind() == SyntaxKind::TOKEN_TREE) else { continue };
                let macro_name = tree
                    .parent()
                    .and_then(ast::MacroCall::cast)
                    .and_then(|m| m.path())
                    .and_then(|p| p.segment())
                    .map(|s| s.syntax().text().to_string());
                match token.kind() {
                    SyntaxKind::IDENT => {
                        let before = std::iter::successors(token.prev_token(), SyntaxToken::prev_token).find(|t| !t.kind().is_trivia());
                        let after = std::iter::successors(token.next_token(), SyntaxToken::next_token).find(|t| !t.kind().is_trivia());
                        let path_part = before.is_some_and(|b| matches!(b.kind(), SyntaxKind::DOT | SyntaxKind::COLON2))
                            || after.is_some_and(|a| a.kind() == SyntaxKind::COLON2);
                        if !path_part {
                            push(&mut out, token.text(), tree.clone(), macro_name);
                        }
                    }
                    SyntaxKind::SELF_KW => push(&mut out, "self", tree.clone(), macro_name),
                    SyntaxKind::STRING => {
                        // `{name}` and `{name:?}` in a format string name a local.
                        let text = token.text();
                        for (at, _) in text.match_indices('{') {
                            let name: String = text[at + 1..].chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
                            if !name.is_empty() {
                                push(&mut out, &name, tree.clone(), macro_name.clone());
                            }
                        }
                    }
                    _ => {}
                }
            }
            NodeOrToken::Node(_) => {}
        }
    }
    out
}

fn push(out: &mut Vec<Mention>, name: &str, node: SyntaxNode, macro_name: Option<String>) {
    let name = name.strip_prefix("r#").unwrap_or(name);
    if name == "self" || name.starts_with(|c: char| c.is_lowercase() || c == '_') {
        out.push(Mention { name: name.to_string(), node, macro_name });
    }
}

/// Is `node` what a body is made of: the code that a function, a closure, a constant or an `async` block holds?
fn is_body(node: &SyntaxNode) -> bool {
    match node.kind() {
        SyntaxKind::FN | SyntaxKind::CLOSURE_EXPR | SyntaxKind::CONST | SyntaxKind::STATIC | SyntaxKind::CONST_ARG => true,
        SyntaxKind::BLOCK_EXPR => {
            ast::BlockExpr::cast(node.clone()).is_some_and(|b| b.async_token().is_some() || b.const_token().is_some())
        }
        _ => false,
    }
}

/// Is one of `names` mentioned in the body around `node` before `arg`, the range of the argument in `node`'s tree? A mention is
/// before when its span is less: it starts earlier, or starts where `arg` does and is shorter. A macro's arguments are another
/// tree, so what is before the macro call in its tree counts too.
pub(super) fn mentioned_before(names: &[String], node: &SyntaxNode, outside: Option<&Place<'_>>, arg: TextRange) -> bool {
    let body = around(node, outside).into_iter().find(is_body);
    let body_root = body.as_ref().and_then(|b| b.ancestors().last());
    let (mut at, mut place) = (node.clone(), outside);
    let mut before: Box<dyn Fn(TextRange) -> bool> =
        Box::new(move |r| r.start() < arg.start() || (r.start() == arg.start() && r.end() < arg.end()));
    loop {
        let root = at.ancestors().last().unwrap_or_else(|| at.clone());
        let in_body = body_root.as_ref() == Some(&root);
        let scan = match &body {
            Some(b) if in_body => b.clone(),
            _ => root,
        };
        if mentions_where(&scan, &*before).iter().any(|m| names.contains(&m.name)) {
            return true;
        }
        match place {
            Some(p) if !in_body => {
                at = p.call.clone();
                let start = p.call.text_range().start();
                before = Box::new(move |r| r.end() <= start);
                place = p.outside;
            }
            _ => return false,
        }
    }
}

/// The macros whose arguments are only read.
fn reads_only(macro_name: &str) -> bool {
    let name = macro_name.rsplit("::").next().unwrap_or(macro_name).trim();
    matches!(
        name,
        "format"
            | "print"
            | "println"
            | "eprint"
            | "eprintln"
            | "write"
            | "writeln"
            | "assert"
            | "assert_eq"
            | "assert_ne"
            | "debug_assert"
            | "debug_assert_eq"
            | "debug_assert_ne"
            | "panic"
            | "format_args"
            | "unreachable"
            | "todo"
            | "unimplemented"
            | "matches"
            | "dbg"
    )
}

/// The methods of std that take `&self` or consume the value, whatever it is, unless the file has a method of the name that
/// takes `&mut self`.
const READS: &[&str] = &[
    "len",
    "is_empty",
    "clone",
    "iter",
    "chars",
    "bytes",
    "as_str",
    "as_bytes",
    "as_slice",
    "as_ref",
    "as_deref",
    "as_path",
    "to_string",
    "to_owned",
    "to_vec",
    "to_lowercase",
    "to_uppercase",
    "is_some",
    "is_none",
    "is_ok",
    "is_err",
    "get",
    "first",
    "last",
    "contains",
    "contains_key",
    "starts_with",
    "ends_with",
    "keys",
    "values",
    "trim",
    "lines",
    "split",
    "borrow",
    "display",
    "exists",
    "is_dir",
    "is_file",
    "parent",
    "file_name",
    "extension",
    "to_str",
    "to_string_lossy",
    "join",
    "cloned",
    "copied",
    "unwrap",
    "expect",
    "unwrap_or",
    "unwrap_or_else",
    "unwrap_or_default",
    "map",
    "and_then",
    "ok",
    "err",
    "is_some_and",
    "eq",
    "ne",
    "cmp",
    "partial_cmp",
    "hash",
    "fmt",
    "min",
    "max",
    "abs",
    "pow",
    "checked_add",
    "checked_sub",
    "saturating_sub",
    "saturating_add",
    "wrapping_add",
    "wrapping_sub",
    "is_ascii",
    "eq_ignore_ascii_case",
    "find",
    "rfind",
    "matches",
    "char_indices",
    "split_whitespace",
    "strip_prefix",
    "strip_suffix",
    "get_key_value",
    "metadata",
    "canonicalize",
    "read_to_string",
];

/// Does the use `mention` of a local mutate it, or borrow it mutably: can it, as far as what is written says?
pub(super) fn mutates(cx: &Cx<'_>, mention: &Mention) -> bool {
    if let Some(name) = &mention.macro_name {
        return !reads_only(name);
    }
    if mention.node.kind() != SyntaxKind::PATH_EXPR {
        return true;
    }
    // The place that the use is the base of: `a.b[c].d`.
    let mut place = mention.node.clone();
    while let Some(parent) = place.parent() {
        let first = parent.first_child().as_ref() == Some(&place);
        let continues = match parent.kind() {
            SyntaxKind::FIELD_EXPR | SyntaxKind::INDEX_EXPR => first,
            SyntaxKind::PAREN_EXPR => true,
            SyntaxKind::PREFIX_EXPR => ast::PrefixExpr::cast(parent.clone()).and_then(|p| p.op_kind()) == Some(ast::UnaryOp::Deref),
            _ => false,
        };
        if !continues {
            break;
        }
        place = parent;
    }
    let type_of_place = || ast::Expr::cast(place.clone()).map(|e| cx.expr(&e));
    let value_use = || !matches!(type_of_place(), Some(t) if !matches!(t, Ty::Unknown | Ty::Named | Ty::Ref(_, true)));
    let Some(parent) = place.parent() else { return true };
    match parent.kind() {
        SyntaxKind::METHOD_CALL_EXPR => {
            let Some(call) = ast::MethodCallExpr::cast(parent) else { return true };
            if call.receiver().is_none_or(|r| *r.syntax() != place) {
                return value_use();
            }
            let Some(name) = call.name_ref().map(|n| n.text().to_string()) else { return true };
            // A receiver of a type of the file has its method, whatever std's of the name does.
            if let Some(Ty::Adt(adt)) = type_of_place().map(Ty::peeled) {
                let found = cx.methods_of(&adt, &name);
                if !found.is_empty() {
                    return found.iter().any(takes_mut_self);
                }
            }
            !READS.contains(&name.as_str()) || cx.facts.mut_methods.contains(&name)
        }
        SyntaxKind::REF_EXPR => ast::RefExpr::cast(parent).is_none_or(|r| r.mut_token().is_some()),
        SyntaxKind::BIN_EXPR => {
            let Some(bin) = ast::BinExpr::cast(parent) else { return true };
            let assigns = matches!(bin.op_kind(), Some(ast::BinaryOp::Assignment { .. }));
            assigns && bin.lhs().is_some_and(|l| *l.syntax() == place)
        }
        SyntaxKind::PREFIX_EXPR => false,
        SyntaxKind::MATCH_EXPR | SyntaxKind::LET_EXPR | SyntaxKind::LET_STMT => {
            parent.text().to_string().contains("ref mut") || value_use()
        }
        _ => value_use(),
    }
}

/// Does `function` take `&mut self`? A function with no `self` is not a method of the value, but may be taken for one.
fn takes_mut_self(function: &ast::Fn) -> bool {
    function.param_list().and_then(|l| l.self_param()).is_none_or(|s| s.amp_token().is_some() && s.mut_token().is_some())
}
