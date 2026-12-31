//! `empty_line_after_doc_comments` and `empty_line_after_outer_attr`.
//!
//! clippy looks at the attributes that are left when macros are expanded. `#[derive]` and `#[test]` are gone, and text
//! of theirs between two attributes ends the check of that gap. A `cfg_attr` stays where it is written. What it gives is
//! after it and in the same text, so the gap that follows isn't checked unless it gives nothing that stays. An attribute
//! that this doesn't know may be a macro too, or a derive's helper. There, and at a `cfg_attr` that is on in some builds,
//! it answers only when every case gives the same.

use super::Sink;
use crate::Lint;
use crate::modtree::attr_text;
use crate::source::{cfg_attr, head_start};
use ra_ap_syntax::ast::{self, AstNode};
use ra_ap_syntax::{NodeOrToken, SyntaxKind, SyntaxNode, TextRange, TextSize};

/// What an attribute is when clippy looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    /// One of rustc's or of a tool's, which stays.
    Kept,
    /// A macro of std's: its tokens are between the others.
    Gone,
    /// A macro, or a derive's helper.
    Unknown,
    /// A `cfg_attr`.
    When {
        /// Whether something it gives stays after it; `None` when that depends on the build.
        gives: Option<bool>,
        /// It may give a macro.
        a_macro: bool,
    },
}

impl Kind {
    pub(super) fn may_be_a_macro(self) -> bool {
        matches!(self, Kind::Unknown | Kind::When { a_macro: true, .. })
    }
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
    "macro_escape",
    "macro_export",
    "macro_use",
    "must_use",
    "naked",
    "no_builtins",
    "no_implicit_prelude",
    "no_link",
    "no_main",
    "no_mangle",
    "no_std",
    "non_exhaustive",
    "optimize",
    "panic_handler",
    "path",
    "proc_macro",
    "proc_macro_attribute",
    "proc_macro_derive",
    "recursion_limit",
    "repr",
    "should_panic",
    "target_feature",
    "track_caller",
    "type_length_limit",
    "used",
    "warn",
    "windows_subsystem",
];

/// The tools that have attributes of their own.
const TOOLS: &[&str] = &["clippy", "diagnostic", "miri", "rust_analyzer", "rustfmt"];

/// What the attribute `text`, as [`attr_text`] gives it, is.
pub(super) fn kind(text: &str) -> Kind {
    if let Some((when, attrs)) = cfg_attr(text) {
        let holds = crate::cfg::known(when);
        let kinds: Vec<Kind> = attrs.into_iter().map(kind).collect();
        let stays = kinds.iter().any(|k| *k != Kind::Gone);
        let gives = if stays { holds } else { Some(false) };
        return Kind::When { gives, a_macro: holds != Some(false) && kinds.into_iter().any(Kind::may_be_a_macro) };
    }
    let text = text.strip_prefix("unsafe(").unwrap_or(text);
    let end = text.find(['(', '=', '[', '{', ')']).unwrap_or(text.len());
    let name = &text[..end];
    match name.split_once("::") {
        Some((tool, _)) if TOOLS.contains(&tool) => Kind::Kept,
        None if KEPT.contains(&name) => Kind::Kept,
        None if matches!(name, "bench" | "derive" | "global_allocator" | "test") => Kind::Gone,
        _ => Kind::Unknown,
    }
}

/// Whether the attribute `meta` may be a macro, one of std's too (`derive`): what it is on is then there only when that is expanded. By its
/// first name alone: no crate of macros is taken to have the name of an attribute of rustc's.
pub(crate) fn may_expand(meta: &ast::Meta) -> bool {
    meta.syntax().first_token().is_none_or(|first| !KEPT.contains(&first.text()) && !TOOLS.contains(&first.text()))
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
    let Some(found) = answer(&stops, false, false) else { return };
    // A gap more or less moves the first one or not and makes it plural or not, so the two ends stand for all between.
    if answer(&stops, false, true).as_ref() != Some(&found) {
        return;
    }
    let rewritten = stops.iter().any(|s| s.attr.is_some_and(Kind::may_be_a_macro))
        || node.ancestors().skip(1).any(|n| super::items::may_be_rewritten(&n));
    if rewritten && [false, true].iter().any(|&unsure| answer(&stops, true, unsure).as_ref() != Some(&found)) {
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

/// Whether the item `node` is there in every build, by its own attributes.
pub(crate) fn stays(node: &SyntaxNode) -> bool {
    let is_derive = |a: &str| a.starts_with("derive(");
    crate::source::own_attrs(node).all(|a| is_derive(&a) || (kind(&a) == Kind::Kept && !a.starts_with("cfg(")))
}

/// A gap of empty lines between two of an item's attributes and doc comments, or between the last of them and the item.
pub(crate) struct Gap {
    /// The attributes and doc comments before it, and after the gap before.
    pub(crate) before: Vec<SyntaxNode>,
    /// The empty lines that are together, each from the end of the line before the first of them to that of the last.
    pub(crate) empty: Vec<TextRange>,
    /// Whether a comment is in it.
    pub(crate) comment: bool,
    /// What is after it: nothing when it is the item.
    pub(crate) next: Option<SyntaxNode>,
}

/// The gaps before the item `node`; `None` where the build or a macro has a say in them.
pub(crate) fn gaps(node: &SyntaxNode) -> Option<Vec<Gap>> {
    if node.ancestors().skip(1).any(|n| super::items::may_be_rewritten(&n)) {
        return None;
    }
    let start = head_start(node);
    let mut out = Vec::new();
    let mut before: Vec<SyntaxNode> = Vec::new();
    // What is since the last attribute that stays.
    let (mut empty, mut comment, mut hidden) = (Vec::new(), false, false);
    let mut close = |before: &mut Vec<SyntaxNode>, empty: &mut Vec<TextRange>, comment: bool, hidden: bool, next: Option<SyntaxNode>| {
        let empty = std::mem::take(empty);
        if !(hidden || empty.is_empty() || before.is_empty()) {
            out.push(Gap { before: std::mem::take(before), empty, comment, next });
        }
    };
    for element in node.children_with_tokens().take_while(|e| e.text_range().start() < start) {
        match element {
            NodeOrToken::Token(space) if space.kind() == SyntaxKind::WHITESPACE => {
                let (text, at) = (space.text(), space.text_range().start());
                let (Some(first), Some(last)) = (text.find('\n'), text.rfind('\n')) else { continue };
                if first < last {
                    let place = |at: usize| TextSize::try_from(at).ok();
                    empty.push(TextRange::new(at + place(first)?, at + place(last)?));
                }
            }
            NodeOrToken::Token(token) => comment |= token.kind() == SyntaxKind::COMMENT,
            NodeOrToken::Node(n) => {
                match ast::Attr::cast(n.clone()).map(|a| kind(&attr_text(&a))) {
                    None | Some(Kind::Kept) => {}
                    Some(Kind::Gone) => {
                        hidden = true;
                        continue;
                    }
                    Some(Kind::Unknown | Kind::When { .. }) => return None,
                }
                close(&mut before, &mut empty, comment, hidden, Some(n.clone()));
                (comment, hidden) = (false, false);
                before.push(n);
            }
        }
    }
    close(&mut before, &mut empty, comment, hidden, None);
    Some(out)
}

/// The finding. `rewritten` is for when the attributes not known are macros: they are gone, and gave the item back with
/// `#[doc = ".."]` for its doc comments, without each `cfg_attr` but with what that gives. `unsure` is whether a gap that
/// depends on the build counts.
fn answer(stops: &[Stop], rewritten: bool, unsure: bool) -> Option<(Lint, TextSize, &'static str)> {
    let counts = |s: &Stop, before: bool| match s.attr {
        None | Some(Kind::Kept) => true,
        Some(Kind::Gone) => false,
        Some(Kind::Unknown) => !rewritten,
        Some(Kind::When { gives, .. }) if rewritten => unsure && gives != Some(false),
        Some(Kind::When { gives, .. }) => before || gives.map_or(unsure, |gives| !gives),
    };
    let mut first = None;
    let mut lines = 0;
    for (i, stop) in stops.iter().enumerate() {
        if stop.empty > 0 && counts(stop, false) && stops.get(i + 1).is_none_or(|next| counts(next, true)) {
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
            ("cfg_attr(docsrs,doc(cfg(a)))", Kind::When { gives: Some(false), a_macro: false }),
            ("cfg_attr(not(docsrs),inline)", Kind::When { gives: Some(true), a_macro: false }),
            ("cfg_attr(feature=\"a\",derive(A))", Kind::When { gives: Some(false), a_macro: false }),
            ("cfg_attr(unix,derive(A),a)", Kind::When { gives: None, a_macro: true }),
            ("cfg_attr(docsrs,a)", Kind::When { gives: Some(false), a_macro: false }),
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

    /// Clippy 1.100.1's answers (2026-12-20); for a feature, those that are the same with and without it.
    #[test]
    fn a_cfg_attr_stays_and_what_it_gives_hides_the_gap_after_it() {
        let of = |text: &str| {
            let attr = places(Lint::EmptyLineAfterOuterAttr, text).into_iter().map(|(line, _)| ("attr", line));
            attr.chain(places(Lint::EmptyLineAfterDocComments, text).into_iter().map(|(line, _)| ("doc", line))).collect::<Vec<_>>()
        };
        for (text, want) in [
            ("/// D\n\n#[cfg_attr(docsrs, doc(cfg(a)))]\nfn f() {}\n", Some(("doc", 1))),
            ("/// D\n\n#[cfg_attr(not(docsrs), cold)]\nfn f() {}\n", Some(("doc", 1))),
            ("#[inline]\n\n#[cfg_attr(feature = \"a\", cold)]\nfn f() {}\n", Some(("attr", 1))),
            ("#[cfg_attr(feature = \"a\", derive(A))]\n\nstruct S;\n", Some(("attr", 1))),
            ("#[cfg_attr(docsrs, doc(hidden))]\n\n/// D\n\nfn f() {}\n", Some(("attr", 1))),
            ("#[cfg_attr(not(docsrs), doc(hidden))]\n\n/// D\n\nfn f() {}\n", Some(("doc", 3))),
            ("#[cfg_attr(not(docsrs), derive(A), doc = \"x\")]\n\nstruct S;\n", None),
            ("#[cfg_attr(docsrs, instrument)]\n\nfn f() {}\n", Some(("attr", 1))),
            ("#[derive(A)]\n\n#[cfg_attr(docsrs, cold)]\n\nstruct S;\n", Some(("attr", 3))),
            // On and off differ, or a macro may take the item.
            ("#[cfg_attr(feature = \"a\", inline)]\n\nfn f() {}\n", None),
            ("#[cfg_attr(feature = \"a\", inline)]\n\n/// D\n\nfn f() {}\n", None),
            ("#[cfg_attr(not(docsrs), instrument)]\n/// D\n\nfn f() {}\n", None),
            ("#[cfg_attr(not(docsrs), instrument)]\nmod m {\n/// D\n\nfn f() {}\n}\n", None),
            ("#[inline]\n\n#[cfg_attr(feature = \"a\", instrument)]\nfn f() {}\n", None),
        ] {
            assert_eq!(of(text), want.into_iter().collect::<Vec<_>>(), "{text}");
        }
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
