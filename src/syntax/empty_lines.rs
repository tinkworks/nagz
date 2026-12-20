//! `empty_line_after_doc_comments` and `empty_line_after_outer_attr`.
//!
//! clippy looks at the attributes that are left when macros are expanded. `#[derive]`, `#[test]` and a `cfg_attr` are
//! gone, and text of theirs between two attributes ends the check of that gap. An attribute that this doesn't know may
//! be a macro too, or a derive's helper, so there it answers only when both give the same.

use super::Sink;
use crate::Lint;
use crate::modtree::attr_text;
use crate::source::head_start;
use ra_ap_syntax::ast::{self, AstNode};
use ra_ap_syntax::{NodeOrToken, SyntaxKind, SyntaxNode, TextSize};

/// What an attribute is when clippy looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    /// One of rustc's or of a tool's, which stays.
    Kept,
    /// A macro of std's, or a `cfg_attr`: its tokens are between the others.
    Gone,
    /// A macro, or a derive's helper.
    Unknown,
}

/// rustc's attributes (the Reference's index, and the unstable ones std and its like use).
const KEPT: &[&str] = &[
    "allow",
    "automatically_derived",
    "cfg",
    "cold",
    "collapse_debuginfo",
    "coverage",
    "crate_name",
    "crate_type",
    "debugger_visualizer",
    "default",
    "deny",
    "deprecated",
    "doc",
    "expect",
    "export_name",
    "feature",
    "forbid",
    "ignore",
    "inline",
    "instruction_set",
    "link",
    "link_name",
    "link_ordinal",
    "link_section",
    "macro_export",
    "macro_use",
    "must_use",
    "naked",
    "no_link",
    "no_mangle",
    "no_std",
    "non_exhaustive",
    "optimize",
    "panic_handler",
    "path",
    "proc_macro",
    "proc_macro_attribute",
    "proc_macro_derive",
    "repr",
    "should_panic",
    "target_feature",
    "track_caller",
    "used",
    "warn",
    "windows_subsystem",
];

/// What the attribute `text`, as [`attr_text`] gives it, is.
pub(super) fn kind(text: &str) -> Kind {
    let text = text.strip_prefix("unsafe(").unwrap_or(text);
    let end = text.find(['(', '=', '[', '{', ')']).unwrap_or(text.len());
    let name = &text[..end];
    match name.split_once("::") {
        Some(("clippy" | "diagnostic" | "miri" | "rust_analyzer" | "rustfmt", _)) => Kind::Kept,
        None if KEPT.contains(&name) => Kind::Kept,
        None if matches!(name, "bench" | "cfg_attr" | "derive" | "global_allocator" | "test") => Kind::Gone,
        _ => Kind::Unknown,
    }
}

/// An attribute or a doc comment, and the empty lines between it and the next.
struct Stop {
    start: TextSize,
    /// None for a doc comment.
    attr: Option<Kind>,
    /// How many empty lines follow it, before the next stop or the item.
    empty: usize,
}

pub(super) fn check(node: &SyntaxNode, sink: &mut Sink<'_>) {
    if !node.first_child().is_some_and(|n| matches!(n.kind(), SyntaxKind::ATTR | SyntaxKind::DOC_COMMENT)) {
        return;
    }
    if node.parent().is_some_and(|p| p.kind() == SyntaxKind::EXTERN_ITEM_LIST) {
        return;
    }
    let stops = stops(node);
    if stops.iter().all(|s| s.empty == 0) {
        return;
    }
    let Some(found) = answer(&stops, false) else { return };
    let unsure =
        stops.iter().any(|s| s.attr == Some(Kind::Unknown)) || node.ancestors().skip(1).any(|n| super::items::may_be_rewritten(&n));
    if unsure && answer(&stops, true).as_ref() != Some(&found) {
        return;
    }
    let (lint, at, message) = found;
    sink(lint, node, at, message.into());
}

/// The attributes and doc comments before the item `node`.
fn stops(node: &SyntaxNode) -> Vec<Stop> {
    let start = head_start(node);
    let mut out: Vec<Stop> = Vec::new();
    for element in node.children_with_tokens().take_while(|e| e.text_range().start() < start) {
        match element {
            NodeOrToken::Token(space) if space.kind() == SyntaxKind::WHITESPACE => {
                if let Some(last) = out.last_mut() {
                    last.empty += space.text().matches('\n').count().saturating_sub(1);
                }
            }
            NodeOrToken::Token(_) => {}
            NodeOrToken::Node(n) => {
                let attr = ast::Attr::cast(n.clone()).map(|a| kind(&attr_text(&a)));
                out.push(Stop { start: n.text_range().start(), attr, empty: 0 });
            }
        }
    }
    out
}

/// The finding. `rewritten` is for when the attributes not known are macros: they are gone, and gave the item back with
/// `#[doc = ".."]` for its doc comments.
fn answer(stops: &[Stop], rewritten: bool) -> Option<(Lint, TextSize, &'static str)> {
    let gone = |s: &Stop| s.attr == Some(Kind::Gone) || (rewritten && s.attr == Some(Kind::Unknown));
    let mut first = None;
    let mut lines = 0;
    for (i, stop) in stops.iter().enumerate() {
        if stop.empty > 0 && !gone(stop) && !stops.get(i + 1).is_some_and(gone) {
            first = first.or(Some(stop));
            lines += stop.empty;
        }
    }
    let first = first?;
    Some(match (first.attr.is_none() && !rewritten, lines) {
        (true, 1) => (Lint::EmptyLineAfterDocComments, first.start, "empty line after doc comment"),
        (true, _) => (Lint::EmptyLineAfterDocComments, first.start, "empty lines after doc comment"),
        (false, 1) => (Lint::EmptyLineAfterOuterAttr, first.start, "empty line after outer attribute"),
        (false, _) => (Lint::EmptyLineAfterOuterAttr, first.start, "empty lines after outer attribute"),
    })
}

#[cfg(test)]
mod tests {
    use super::super::tests::{found, places};
    use super::{Kind, kind};
    use crate::Lint;

    #[test]
    fn an_attribute_is_known_by_its_path() {
        for (text, want) in [
            ("inline(always)", Kind::Kept),
            ("doc=\"a\"", Kind::Kept),
            ("unsafe(no_mangle)", Kind::Kept),
            ("rustfmt::skip", Kind::Kept),
            ("derive(Clone)", Kind::Gone),
            ("test", Kind::Gone),
            ("tokio::test", Kind::Unknown),
            ("serde(default)", Kind::Unknown),
        ] {
            assert_eq!(kind(text), want, "{text}");
        }
    }

    #[test]
    fn the_empty_lines_of_every_gap_are_counted() {
        let got = found(Lint::EmptyLineAfterDocComments, "/// a\n/// b\n\n/// c\n\n#[inline]\nfn f() {}\n");
        assert_eq!(got, [(2, 1, "empty lines after doc comment".to_string())]);
        let got = found(Lint::EmptyLineAfterOuterAttr, "#[inline]\n// a\n\nfn f() {}\n");
        assert_eq!(got, [(1, 1, "empty line after outer attribute".to_string())]);
    }

    #[test]
    fn an_attribute_that_may_be_a_macro_is_left_alone_unless_it_makes_no_difference() {
        let attr = |text: &str| places(Lint::EmptyLineAfterOuterAttr, text);
        assert_eq!(attr("#[instrument]\n\nfn f() {}\n"), []);
        assert_eq!(attr("#[inline]\n\n#[instrument]\nfn f() {}\n"), []);
        assert_eq!(attr("#[inline]\n\n#[cold]\n#[instrument]\nfn f() {}\n"), [(1, 1)]);
        assert_eq!(attr("/// a\n\n#[cold]\n#[instrument]\nfn f() {}\n"), []);
        assert_eq!(attr("#[async_trait]\nimpl T for S {\n/// a\n\nfn f() {}\n}\n"), []);
        let doc = |text: &str| places(Lint::EmptyLineAfterDocComments, text);
        assert_eq!(doc("/// a\n\n#[cold]\n#[instrument]\nfn f() {}\n"), []);
        assert_eq!(doc("#[async_trait]\nimpl T for S {\n/// a\n\nfn f() {}\n}\n"), []);
        assert_eq!(doc("#[cfg(a)]\nimpl T for S {\n/// a\n\nfn f() {}\n}\n"), [(3, 1)]);
    }
}
