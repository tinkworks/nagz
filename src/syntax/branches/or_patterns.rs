//! `unnested_or_patterns`: `Some(0) | Some(2)` is `Some(0 | 2)`.
//!
//! Ported from clippy's, which rewrites the pattern as far as it goes and fires when it changed anything: the pattern is
//! built as a tree of its own here, and the rewrite is clippy's, step for step.

use super::super::idioms::msrv_allows;
use super::super::numbers::spanless::text;
use super::super::{Place, Sink, any_token, bare};
use super::OR_PATTERNS;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, HasAttrs, HasName};
use ra_ap_syntax::{SyntaxKind, SyntaxNode, TextRange};
use std::mem;

/// A pattern, as clippy's AST has it, without what the rewrite doesn't look at.
#[derive(Clone, Debug)]
enum Pat {
    /// A pattern with no pattern in it: a name, a literal, a path, a range, `_`. What is written is what it is.
    /// The node is what [`print`] writes; one that stands for nothing has none.
    Leaf(String, Option<SyntaxNode>),
    Rest,
    /// `x @ p`, with whether it is `ref` and `mut`.
    Binding {
        by_ref: bool,
        mutable: bool,
        name: String,
        sub: Box<Pat>,
    },
    /// `&p` and `&mut p`.
    Ref(Box<Pat>, bool),
    Tuple(Vec<Pat>),
    Slice(Vec<Pat>),
    TupleStruct(String, Vec<Pat>),
    Struct {
        path: String,
        fields: Vec<Field>,
        rest: bool,
    },
    Or(Vec<Pat>),
    /// `(p)`, which is only kept around the whole pattern.
    Paren(Box<Pat>),
}

#[derive(Clone, Debug)]
struct Field {
    name: String,
    shorthand: bool,
    pat: Pat,
}

/// The pattern that clippy's early pass looks at in `node`: a match arm, a `let` (also in `if let` and `while let`) or a parameter.
fn pattern(node: &SyntaxNode) -> Option<ast::Pat> {
    match node.kind() {
        SyntaxKind::MATCH_ARM => ast::MatchArm::cast(node.clone()).and_then(|a| a.pat()),
        SyntaxKind::LET_EXPR => ast::LetExpr::cast(node.clone()).and_then(|a| a.pat()),
        SyntaxKind::PARAM => ast::Param::cast(node.clone()).and_then(|a| a.pat()),
        SyntaxKind::LET_STMT => ast::LetStmt::cast(node.clone()).and_then(|a| a.pat()),
        _ => None,
    }
}

pub(super) fn check(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    let Some(pat) = pattern(node) else { return };
    // Nothing to join where no `|` is written.
    if !any_token(pat.syntax(), |kind, _| kind == SyntaxKind::PIPE as u16) {
        return;
    }
    // The leaves, which have nothing to join.
    if matches!(
        pat,
        ast::Pat::IdentPat(_)
            | ast::Pat::LiteralPat(_)
            | ast::Pat::WildcardPat(_)
            | ast::Pat::PathPat(_)
            | ast::Pat::RangePat(_)
            | ast::Pat::RestPat(_)
            | ast::Pat::MacroPat(_)
    ) && !matches!(&pat, ast::Pat::IdentPat(i) if i.pat().is_some())
    {
        return;
    }
    if !msrv_allows(node, outside, config, OR_PATTERNS) {
        return;
    }
    let mut tree = convert(&pat, false);
    if unnest(&mut tree) {
        sink(Lint::UnnestedOrPatterns, node, pat.syntax().text_range().start(), "unnested or-patterns".into());
    }
}

/// Where the pattern of `node` is, a finding of the lint, and what clippy writes there. `None` where that isn't known.
pub(super) fn nested(node: &SyntaxNode) -> Option<(TextRange, String)> {
    let pat = pattern(node)?;
    // Whether a name has its `r#` isn't kept.
    if any_token(pat.syntax(), |_, text| text.starts_with("r#")) {
        return None;
    }
    let mut tree = convert(&pat, false);
    unnest(&mut tree);
    let mut out = String::new();
    print(&tree, &mut out)?;
    // rustc's printer breaks a line that is longer.
    (out.chars().count() <= 78).then(|| (pat.syntax().text_range(), out))
}

/// A range that had parentheses, or may have had them: clippy writes `&(1..=2)` as `&1..=2`, which isn't Rust.
fn range(pat: &Pat) -> Option<&SyntaxNode> {
    match pat {
        Pat::Leaf(_, Some(node)) if node.kind() == SyntaxKind::RANGE_PAT => Some(node),
        _ => None,
    }
}

/// `1..` is no pattern of a slice without its parentheses, nor is `a @ 1..`.
fn is_open_range(pat: &Pat) -> bool {
    let pat = if let Pat::Binding { sub, .. } = pat { sub } else { pat };
    range(pat).and_then(SyntaxNode::last_token).is_some_and(|t| t.kind() == SyntaxKind::DOT2)
}

/// Write `pat` as rustc's `pprust` does.
fn print(pat: &Pat, out: &mut String) -> Option<()> {
    fn all(pats: &[Pat], between: &str, out: &mut String) -> Option<()> {
        for (i, pat) in pats.iter().enumerate() {
            out.push_str(if i > 0 { between } else { "" });
            print(pat, out)?;
        }
        Some(())
    }
    /// The space in a path with generic arguments isn't kept, and rustc has its own.
    fn path(path: &str, out: &mut String) -> Option<()> {
        (!path.contains('<')).then(|| out.push_str(path))
    }
    /// What is under a `&` or a name, where `a | b` needs parentheses, and so does `mut a` after a `&` or a `&mut`.
    fn under(pat: &Pat, by_ref: bool, out: &mut String) -> Option<()> {
        let is_mut = |node: &SyntaxNode| node.first_token().is_some_and(|t| t.text() == "mut");
        let parens = match pat {
            Pat::Or(_) => true,
            Pat::Leaf(_, Some(node)) => by_ref && is_mut(node),
            Pat::Binding { by_ref: false, mutable: true, .. } => by_ref,
            _ => false,
        };
        out.push_str(if parens { "(" } else { "" });
        print(pat, out)?;
        out.push_str(if parens { ")" } else { "" });
        Some(())
    }
    match pat {
        Pat::Leaf(_, node) => {
            let node = node.as_ref()?;
            let text = node.text().to_string();
            // rustc writes space and generic arguments in its own way: a literal is one token, and a name has a space after `ref` and `mut`.
            let as_written = match node.kind() {
                SyntaxKind::LITERAL_PAT => !node.descendants_with_tokens().any(|e| e.kind().is_trivia()),
                SyntaxKind::IDENT_PAT => !text.contains(['\n', '/']) && text.split(' ').all(|word| !word.is_empty()),
                SyntaxKind::MACRO_PAT => false,
                _ => !text.contains(['<', '\n', '/', ' ']),
            };
            if !as_written {
                return None;
            }
            out.push_str(&text);
        }
        Pat::Rest => out.push_str(".."),
        Pat::Binding { by_ref, mutable, name, sub } => {
            out.push_str(if *by_ref { "ref " } else { "" });
            out.push_str(if *mutable { "mut " } else { "" });
            out.push_str(name);
            out.push_str(" @ ");
            under(sub, false, out)?;
        }
        Pat::Ref(inner, _) if range(inner).is_some() => return None,
        Pat::Ref(inner, mutable) => {
            out.push_str(if *mutable { "&mut " } else { "&" });
            under(inner, true, out)?;
        }
        Pat::Tuple(pats) => {
            out.push('(');
            all(pats, ", ", out)?;
            out.push_str(if pats.len() == 1 { ",)" } else { ")" });
        }
        Pat::Slice(pats) if pats.iter().any(is_open_range) => return None,
        Pat::Slice(pats) => {
            out.push('[');
            all(pats, ", ", out)?;
            out.push(']');
        }
        Pat::TupleStruct(name, pats) => {
            path(name, out)?;
            out.push('(');
            all(pats, ", ", out)?;
            out.push(')');
        }
        Pat::Struct { path: name, fields, rest } => {
            path(name, out)?;
            out.push_str(" {");
            for (i, field) in fields.iter().enumerate() {
                out.push_str(if i > 0 { ", " } else { " " });
                if !field.shorthand {
                    out.push_str(&field.name);
                    out.push_str(": ");
                } else if !matches!(field.pat, Pat::Leaf(..)) {
                    // Clippy joins `S { a } | S { a: 1 }` too, and writes no name.
                    return None;
                }
                print(&field.pat, out)?;
            }
            if *rest {
                out.push_str(if fields.is_empty() { " .." } else { ", .." });
            }
            out.push_str(if fields.is_empty() && !rest { "}" } else { " }" });
        }
        Pat::Or(pats) => all(pats, " | ", out)?,
        Pat::Paren(inner) => {
            out.push('(');
            print(inner, out)?;
            out.push(')');
        }
    }
    Some(())
}

/// `pat` as a [`Pat`]. `inner` says it isn't the whole pattern: the parentheses of the whole are kept, and no others.
fn convert(pat: &ast::Pat, inner: bool) -> Pat {
    let all = |pats: ast::AstChildren<ast::Pat>| pats.map(|p| convert(&p, true)).collect::<Vec<_>>();
    let leaf = || Pat::Leaf(format!("{:?}:{}", pat.syntax().kind(), text(pat.syntax())), Some(pat.syntax().clone()));
    match pat {
        ast::Pat::ParenPat(p) => match p.pat() {
            Some(inside) if inner => convert(&inside, true),
            Some(inside) => Pat::Paren(Box::new(convert(&inside, true))),
            None => leaf(),
        },
        ast::Pat::RestPat(_) => Pat::Rest,
        ast::Pat::IdentPat(p) => match (p.pat(), p.name()) {
            (Some(sub), Some(name)) => Pat::Binding {
                by_ref: p.ref_token().is_some(),
                mutable: p.mut_token().is_some(),
                name: bare(name.text()).to_string(),
                sub: Box::new(convert(&sub, true)),
            },
            _ => leaf(),
        },
        ast::Pat::RefPat(p) => match p.pat() {
            Some(inside) => Pat::Ref(Box::new(convert(&inside, true)), p.mut_token().is_some()),
            None => leaf(),
        },
        ast::Pat::TuplePat(p) => Pat::Tuple(all(p.fields())),
        ast::Pat::SlicePat(p) => Pat::Slice(all(p.pats())),
        ast::Pat::TupleStructPat(p) => match p.path() {
            Some(path) => Pat::TupleStruct(text(path.syntax()), all(p.fields())),
            None => leaf(),
        },
        ast::Pat::OrPat(p) => Pat::Or(all(p.pats())),
        ast::Pat::RecordPat(p) => {
            let (Some(path), Some(list)) = (p.path(), p.record_pat_field_list()) else { return leaf() };
            let mut fields = Vec::new();
            for field in list.fields() {
                // An attribute on a field is part of what it is, which isn't read.
                let (Some(inside), None) = (field.pat(), field.attrs().next()) else { return leaf() };
                let shorthand = field.colon_token().is_none();
                let name = match (field.name_ref(), &inside) {
                    (Some(name), _) => bare(name.text()).to_string(),
                    (None, ast::Pat::IdentPat(i)) => match i.name() {
                        Some(name) => bare(name.text()).to_string(),
                        None => return leaf(),
                    },
                    _ => return leaf(),
                };
                fields.push(Field { name, shorthand, pat: convert(&inside, true) });
            }
            Pat::Struct { path: text(path.syntax()), fields, rest: list.rest_pat().is_some() }
        }
        _ => leaf(),
    }
}

/// clippy's `eq_pat`: the same apart from where they are written, and the order of an or-pattern's and a struct pattern's
/// fields.
fn eq_pat(l: &Pat, r: &Pat) -> bool {
    match (l, r) {
        (Pat::Paren(l), _) => eq_pat(l, r),
        (_, Pat::Paren(r)) => eq_pat(l, r),
        (Pat::Leaf(l, _), Pat::Leaf(r, _)) => l == r,
        (Pat::Rest, Pat::Rest) => true,
        (Pat::Binding { by_ref: b1, mutable: m1, name: n1, sub: s1 }, Pat::Binding { by_ref: b2, mutable: m2, name: n2, sub: s2 }) => {
            b1 == b2 && m1 == m2 && n1 == n2 && eq_pat(s1, s2)
        }
        (Pat::Ref(l, lm), Pat::Ref(r, rm)) => lm == rm && eq_pat(l, r),
        (Pat::Tuple(l), Pat::Tuple(r)) | (Pat::Slice(l), Pat::Slice(r)) => over(l, r),
        (Pat::TupleStruct(lp, l), Pat::TupleStruct(rp, r)) => lp == rp && over(l, r),
        (Pat::Struct { path: lp, fields: lf, rest: lr }, Pat::Struct { path: rp, fields: rf, rest: rr }) => {
            // clippy compares the `..` with its place, so two of them are never the same.
            !lr && !rr && lp == rp && lf.len() == rf.len() && lf.iter().all(|l| rf.iter().any(|r| eq_field(l, r)))
        }
        (Pat::Or(l), Pat::Or(r)) => l.len() == r.len() && l.iter().all(|l| r.iter().any(|r| eq_pat(l, r))),
        _ => false,
    }
}

fn eq_field(l: &Field, r: &Field) -> bool {
    l.name == r.name && eq_pat(&l.pat, &r.pat)
}

fn over(l: &[Pat], r: &[Pat]) -> bool {
    l.len() == r.len() && l.iter().zip(r).all(|(l, r)| eq_pat(l, r))
}

/// Visit the patterns in `pat`, not `pat`.
fn walk(pat: &mut Pat, visit: &mut impl FnMut(&mut Pat)) {
    match pat {
        Pat::Leaf(..) | Pat::Rest => {}
        Pat::Binding { sub: p, .. } | Pat::Ref(p, _) | Pat::Paren(p) => visit(p),
        Pat::Tuple(ps) | Pat::Slice(ps) | Pat::TupleStruct(_, ps) | Pat::Or(ps) => ps.iter_mut().for_each(visit),
        Pat::Struct { fields, .. } => fields.iter_mut().for_each(|f| visit(&mut f.pat)),
    }
}

/// Unnest or-patterns `p0 | ... | p1` in `pat`: `Some(0) | FOO | Some(2)` is `Some(0 | 2) | FOO`. Whether anything changed.
fn unnest(pat: &mut Pat) -> bool {
    /// Bottom up: the patterns in `p` first.
    fn visit(p: &mut Pat, changed: &mut bool) {
        walk(p, &mut |inner| visit(inner, changed));
        let Pat::Or(alternatives) = p else { return };
        // Collapse or-patterns directly nested in or-patterns.
        let mut this_level_changed = false;
        let mut idx = 0;
        while idx < alternatives.len() {
            let Pat::Or(inner) = &mut alternatives[idx] else {
                idx += 1;
                continue;
            };
            let inner = mem::take(inner);
            this_level_changed = true;
            alternatives.splice(idx..=idx, inner);
        }
        // Focus on `p_n` and then try to transform all `p_i` where `i > n`.
        let mut focus = 0;
        while focus < alternatives.len() {
            this_level_changed |= transform_with_focus_on(alternatives, focus);
            focus += 1;
        }
        *changed |= this_level_changed;
        // Deal with `Some(Some(0)) | Some(Some(1))`.
        if this_level_changed {
            walk(p, &mut |inner| visit(inner, changed));
        }
    }
    let mut changed = false;
    visit(pat, &mut changed);
    changed
}

/// A pattern that is nothing, to leave behind where one was taken.
fn nothing() -> Pat {
    Pat::Leaf("_".to_string(), None)
}

/// Focus on `focus` in `alternatives`, and try to extend it with those of the same constructor in `alternatives[focus + 1..]`.
fn transform_with_focus_on(alternatives: &mut Vec<Pat>, focus: usize) -> bool {
    let mut kind = mem::replace(&mut alternatives[focus], nothing());
    let start = focus + 1;
    let changed = match &mut kind {
        // Leaves, which are no constructor, and immutable references, which grouping saves few characters on and nearly
        // always needs parentheses for.
        Pat::Leaf(..) | Pat::Rest | Pat::Ref(_, false) | Pat::Or(_) | Pat::Paren(_) => false,
        // `&mut x | &mut y` is `&mut (x | y)`.
        Pat::Ref(target, true) => {
            let tail = drain(
                start,
                alternatives,
                |k| matches!(k, Pat::Ref(_, true)),
                |k| match k {
                    Pat::Ref(p, _) => *p,
                    _ => unreachable!(),
                },
            );
            extend_with(target, tail)
        }
        // `b @ p0 | b @ p1` is `b @ (p0 | p1)`.
        Pat::Binding { by_ref, mutable, name, sub } => {
            let (by_ref, mutable, name) = (*by_ref, *mutable, name.clone());
            let same =
                |k: &Pat| matches!(k, Pat::Binding { by_ref: b, mutable: m, name: n, .. } if *b == by_ref && *m == mutable && *n == name);
            let tail = drain(start, alternatives, same, |k| match k {
                Pat::Binding { sub, .. } => *sub,
                _ => unreachable!(),
            });
            extend_with(sub, tail)
        }
        // `[pre, x, post] | [pre, y, post]` is `[pre, x | y, post]`.
        Pat::Slice(ps) => product(ps, start, alternatives, |k, ps, idx| match k {
            Pat::Slice(other) => eq_pre_post(ps, other, idx),
            _ => false,
        }),
        Pat::Tuple(ps) => product(ps, start, alternatives, |k, ps, idx| match k {
            Pat::Tuple(other) => eq_pre_post(ps, other, idx),
            _ => false,
        }),
        Pat::TupleStruct(path, ps) => {
            let path = path.clone();
            product(ps, start, alternatives, |k, ps, idx| match k {
                Pat::TupleStruct(other_path, other) => *other_path == path && eq_pre_post(ps, other, idx),
                _ => false,
            })
        }
        Pat::Struct { path, fields, rest } => {
            let (path, rest) = (path.clone(), *rest);
            struct_fields(&path, fields, rest, start, alternatives)
        }
    };
    alternatives[focus] = kind;
    changed
}

/// Take from `alternatives[start..]` those that `predicate` says yes to, and what `extract` makes of each.
fn drain(start: usize, alternatives: &mut Vec<Pat>, predicate: impl Fn(&Pat) -> bool, extract: impl Fn(Pat) -> Pat) -> Vec<Pat> {
    let mut tail = Vec::new();
    let mut kept = Vec::with_capacity(alternatives.len());
    for (at, alternative) in mem::take(alternatives).into_iter().enumerate() {
        if at >= start && predicate(&alternative) {
            tail.push(extract(alternative));
        } else {
            kept.push(alternative);
        }
    }
    *alternatives = kept;
    tail
}

/// Make `target` an or-pattern of itself and `tail`, or add `tail` to the one it is. Whether there was a `tail`.
fn extend_with(target: &mut Pat, mut tail: Vec<Pat>) -> bool {
    if tail.is_empty() {
        return false;
    }
    if let Pat::Or(ps) = target {
        ps.append(&mut tail);
    } else {
        let mut init = vec![mem::replace(target, nothing())];
        init.append(&mut tail);
        *target = Pat::Or(init);
    }
    true
}

/// For a product `C(p_0, .., p_n)`: fix one `p_k` and let it vary between `targets` and the others, which are the same
/// before it and after it.
fn product(targets: &mut [Pat], start: usize, alternatives: &mut Vec<Pat>, predicate: impl Fn(&Pat, &[Pat], usize) -> bool) -> bool {
    (0..targets.len()).any(|idx| {
        let tail = drain(
            start,
            alternatives,
            |k| predicate(k, targets, idx),
            |k| match k {
                Pat::Slice(mut ps) | Pat::Tuple(mut ps) | Pat::TupleStruct(_, mut ps) => ps.swap_remove(idx),
                _ => unreachable!(),
            },
        );
        extend_with(&mut targets[idx], tail)
    })
}

/// A record pattern `S { fp_0, .., fp_n }`, whose fields are in no order: fix one `ident_k: pat_k` and look for `ident_k` in
/// the other, with the others the same.
fn struct_fields(path: &str, fields: &mut [Field], rest: bool, start: usize, alternatives: &mut Vec<Pat>) -> bool {
    (0..fields.len()).any(|idx| {
        let mut tail = Vec::new();
        let mut kept = Vec::with_capacity(alternatives.len());
        for (at, alternative) in mem::take(alternatives).into_iter().enumerate() {
            let position = if at >= start { struct_position(path, fields, rest, idx, &alternative) } else { None };
            match (position, alternative) {
                (Some(position), Pat::Struct { mut fields, .. }) => tail.push(fields.swap_remove(position).pat),
                (_, alternative) => kept.push(alternative),
            }
        }
        *alternatives = kept;
        extend_with(&mut fields[idx].pat, tail)
    })
}

/// Where in `other`'s fields the field `idx` of `fields` is, when `other` is a record pattern that is the same in the rest.
fn struct_position(path: &str, fields: &[Field], rest: bool, idx: usize, other: &Pat) -> Option<usize> {
    let Pat::Struct { path: other_path, fields: others, rest: other_rest } = other else { return None };
    // `..` is the same only as itself, whose place is its own.
    if rest || *other_rest || path != other_path || fields.len() != others.len() {
        return None;
    }
    let mut position = None;
    for (at, field) in fields.iter().enumerate() {
        if at == idx {
            // Only the names have to be the same, and `Foo { bar } | Foo { bar }` isn't `Foo { bar | bar }`.
            position = Some(others.iter().position(|o| !(field.shorthand && o.shorthand) && field.name == o.name)?);
        } else if !others.iter().any(|o| eq_field(field, o)) {
            return None;
        }
    }
    position
}

/// Are `ps1` and `ps2` the same but for `ps1[idx]` and `ps2[idx]`?
fn eq_pre_post(ps1: &[Pat], ps2: &[Pat], idx: usize) -> bool {
    ps1.len() == ps2.len()
        // Avoid `[x, ..] | [x, 0]` => `[x, .. | 0]`.
        && matches!(ps1[idx], Pat::Rest) == matches!(ps2[idx], Pat::Rest)
        && over(&ps1[..idx], &ps2[..idx])
        && over(&ps1[idx + 1..], &ps2[idx + 1..])
}

#[cfg(test)]
mod tests {
    use super::super::super::tests::{found, places};
    use crate::Lint;

    fn fires(pattern: &str) -> bool {
        !places(Lint::UnnestedOrPatterns, &format!("fn f() {{ match x {{ {pattern} => {{}} _ => {{}} }} }}")).is_empty()
    }

    #[test]
    fn a_constructor_said_twice_is_nested() {
        for pattern in [
            "Some(0) | Some(2)",
            "Some(Some(1)) | Some(Some(2))",
            "E::A(1) | E::A(2) | E::B(3) | E::A(4)",
            "E::C(1, 2) | E::C(1, 3)",
            "E::C(1, 2) | E::C(2, 2)",
            "E::D { x: 1, y: 2 } | E::D { x: 1, y: 3 }",
            "E::D { x, y: 2 } | E::D { x, y: 3 }",
            "S { y: 3, x: 1 } | S { x: 1, y: 2 }",
            "(1, 2) | (1, 3)",
            "(1, _) | (2, _)",
            "[1, 2] | [1, 3]",
            "a @ Some(1) | a @ Some(2)",
            "&mut 1 | &mut 2",
            "(1, Some(1)) | (1, Some(2))",
            "Some(1) | None | Some(2)",
            "Some((1, 2)) | Some((1, 3))",
            "Some(1) | (Some(2) | Some(3))",
        ] {
            assert!(fires(pattern), "{pattern}");
        }
    }

    #[test]
    fn a_pattern_that_cant_be_nested_is_left() {
        for pattern in [
            "Some(1)",
            "Some(1) | None",
            "None | Some(None)",
            "&1 | &2",
            "[x, ..] | [x, 1]",
            "A | B",
            "1 | 2",
            "E::D { x: 1, y: 2 } | E::D { x: 2, y: 3 }",
            "E::D { x } | E::D { x }",
            "E::D { x: 1, .. } | E::D { x: 2 }",
            "S { a: 5, .. } | S { a: 6, .. }",
            "E::C(1, 2) | E::C(3, 4)",
            "E::A(1) | F::A(2)",
            "(1, 2) | (3, 4)",
            "a @ Some(1) | b @ Some(2)",
            "ref a @ Some(1) | a @ Some(2)",
            "m!(1) | m!(2)",
            "Some(1 | 2)",
        ] {
            assert!(!fires(pattern), "{pattern}");
        }
    }

    #[test]
    fn the_places_are_those_of_clippy() {
        // clippy 0.1.100 (2026-12-20): the whole pattern, with the parentheses of a top-level one and the `|` that leads it.
        let text = "fn f(o: Option<Option<i32>>) -> Option<()> {
    while let Some(1) | Some(2) = foo() {}
    match o {
        Some(Some(1)) | Some(Some(2)) => {}
        | None | Some(None) => {}
        | Some(Some(1)) | Some(Some(3)) => {}
    }
    let (Some(1) | Some(2)) = foo() else { return None };
    let f = |(Some(1) | Some(2)): Option<i32>| 1;
    if let (Some(1), 1) | (Some(2), 1) = (foo(), 1) {}
    let x = matches!(foo(), Some(1) | Some(2));
    fn g((Some(1) | Some(2), 2): (Option<i32>, i32)) {}
    for (Some(1) | Some(2)) in x {}
    None
}";
        let want = [(2, 15), (4, 9), (6, 9), (8, 9), (9, 14), (10, 12), (11, 29), (12, 10)];
        assert_eq!(places(Lint::UnnestedOrPatterns, text), want);
        assert_eq!(found(Lint::UnnestedOrPatterns, text)[0].2, "unnested or-patterns");
    }

    #[test]
    fn it_needs_the_msrv_of_or_patterns() {
        let pattern = "Some(0) | Some(2)";
        let at = |msrv: &str| {
            places(
                Lint::UnnestedOrPatterns,
                &format!("#[clippy::msrv = \"{msrv}\"] fn f() {{ match x {{ {pattern} => {{}} _ => {{}} }} }}"),
            )
        };
        assert_eq!(at("1.52"), []);
        assert_eq!(at("1.53").len(), 1);
    }
}
