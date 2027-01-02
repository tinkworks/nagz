//! `doc_comment_double_space_linebreaks`, ported from `doc/doc_comment_double_space_linebreaks.rs` and `check_doc` in
//! clippy's `doc/mod.rs` (1.100.1): a line of a doc comment that ends in two spaces, which markdown takes for a hard line
//! break.
//!
//! Only docs written as `///` comments (and a file's `//!`) are read, since where a break is in the source is needed:
//! another `#[doc = ..]`, a `/** */` comment, and the inner docs of a module or a function, which join those of the item
//! around them, are left alone.

use super::{Sink, items};
use crate::Lint;
use crate::modtree::attr_text;
use crate::safety_doc::{Kind, markdown};
use crate::source::cfg_attr;
use crate::work::{counted, step};
use ra_ap_syntax::ast::{self, AstNode, AstToken};
use ra_ap_syntax::{NodeOrToken, SyntaxKind, SyntaxNode, TextSize};
use std::ops::Range;

/// The doc comment nodes and attributes at the start of `node`, the first children.
fn leading(node: &SyntaxNode) -> impl Iterator<Item = SyntaxNode> + use<> {
    counted(node.children()).take_while(|n| matches!(n.kind(), SyntaxKind::ATTR | SyntaxKind::DOC_COMMENT))
}

/// The list in the item's body that its inner docs are in.
fn body_list(item: &SyntaxNode) -> Option<SyntaxNode> {
    let list = |n: &SyntaxNode| matches!(n.kind(), SyntaxKind::ITEM_LIST | SyntaxKind::ASSOC_ITEM_LIST | SyntaxKind::EXTERN_ITEM_LIST);
    match item.kind() {
        SyntaxKind::FN => item.last_child()?.first_child().filter(|l| l.kind() == SyntaxKind::STMT_LIST),
        SyntaxKind::MODULE | SyntaxKind::IMPL | SyntaxKind::TRAIT | SyntaxKind::EXTERN_BLOCK => item.children().find(list),
        _ => None,
    }
}

/// Does `node`, a doc comment, have a line that ends in two spaces or tabs? Few have, and this asks only its own text.
fn has_blanks(node: &SyntaxNode) -> bool {
    node.text().to_string().split(['\n', '\r']).any(ends_in_blanks)
}

/// Is `node`, a doc comment, the first of its list that [`has_blanks`], with attributes and doc comments before it?
fn is_first_with_blanks(node: &SyntaxNode) -> bool {
    let before = std::iter::successors(node.prev_sibling(), SyntaxNode::prev_sibling);
    let mut docs = counted(before).take_while(|n| matches!(n.kind(), SyntaxKind::ATTR | SyntaxKind::DOC_COMMENT));
    has_blanks(node) && docs.all(|n| n.kind() != SyntaxKind::DOC_COMMENT || !has_blanks(&n))
}

/// Is the attribute `text`, as [`attr_text`] gives it, `doc = ..` or `doc(hidden)`, or a `cfg_attr` with one of them? The
/// other `doc(..)` (`alias`, `cfg`, `html_*`) leave the docs as they are.
fn holds_docs(text: &str) -> bool {
    if let Some((when, attrs)) = cfg_attr(text) {
        // A predicate that is off in every build gives nothing.
        return crate::cfg::known(when) != Some(false) && attrs.into_iter().any(holds_docs);
    }
    let Some(rest) = text.strip_prefix("doc") else { return false };
    match rest.chars().next() {
        Some('=') => true,
        Some('(') => {
            let list = rest.strip_prefix('(').and_then(|r| r.strip_suffix(')')).unwrap_or_default();
            crate::cfg::split(list).into_iter().any(|a| a == "hidden" || a.starts_with("hidden=") || a.starts_with("hidden("))
        }
        _ => false,
    }
}

/// Does the line end in two spaces or tabs, however mixed? Markdown takes that for a break, a tab beside a space too.
fn ends_in_blanks(line: &str) -> bool {
    line.len() - line.trim_end_matches([' ', '\t']).len() >= 2
}

/// Look for the break in the docs of the item that the doc comment `node` is the first of.
pub(super) fn check(node: &SyntaxNode, sink: &mut Sink<'_>) {
    if let Some((of, docs)) = read(node)
        && let Some(at) = docs.breaks().next()
    {
        sink(Lint::DocCommentDoubleSpaceLinebreaks, &of, at, "doc comment uses two spaces for a hard line break".into());
    }
}

/// Where each break in the docs of `of` is, an item with a finding.
pub(crate) fn all(of: &SyntaxNode) -> Option<Vec<TextSize>> {
    let mut docs = leading(of).chain(body_list(of).iter().flat_map(leading).collect::<Vec<_>>());
    let (_, docs) = read(&docs.find(|n| n.kind() == SyntaxKind::DOC_COMMENT && has_blanks(n))?)?;
    Some(docs.breaks().collect())
}

/// The docs of an item that has some, as one text: where the first comment is, and where a line of the text is in the file.
struct Docs {
    text: String,
    first: TextSize,
    mapping: Mapping,
}

impl Docs {
    fn breaks(&self) -> impl Iterator<Item = TextSize> {
        breaks(&self.text).filter_map(|range| {
            let at = self.mapping.offset(&self.text, &range)?;
            Some(self.first + TextSize::from(u32::try_from(at).unwrap_or(0)))
        })
    }
}

/// The docs that the doc comment `node` is the first of to have a line that may end in a break, and the item they are of.
fn read(node: &SyntaxNode) -> Option<(SyntaxNode, Docs)> {
    let of = node.parent().filter(|_| is_first_with_blanks(node))?;
    let item = match of.kind() {
        SyntaxKind::ITEM_LIST | SyntaxKind::ASSOC_ITEM_LIST | SyntaxKind::EXTERN_ITEM_LIST => of.parent(),
        SyntaxKind::STMT_LIST => of.parent().and_then(|b| b.parent()).filter(|f| f.kind() == SyntaxKind::FN),
        _ => Some(of.clone()),
    };
    let of = item?;
    let mut nodes: Vec<SyntaxNode> = leading(&of).collect();
    let outer = nodes.len();
    nodes.extend(body_list(&of).iter().flat_map(leading));
    // The first doc comment with such a line is the one that looks, once for the docs of the item.
    if nodes.iter().find(|n| n.kind() == SyntaxKind::DOC_COMMENT && has_blanks(n)) != Some(node) {
        return None;
    }
    let (mut comments, mut mixed) = (Vec::new(), false);
    for (i, sibling) in nodes.into_iter().enumerate() {
        if let Some(attr) = ast::Attr::cast(sibling.clone()) {
            // Another way to write docs, or to hide them. A macro that may add some is `may_be_rewritten`'s below.
            if holds_docs(&attr_text(&attr)) {
                return None;
            }
        } else {
            let found = sibling.children_with_tokens().filter_map(NodeOrToken::into_token).filter_map(ast::AnyComment::cast);
            comments.extend(found.inspect(|c| mixed |= i >= outer && c.is_outer()));
        }
    }
    // A body's docs are `//!`; what else is there is not for this.
    if mixed {
        return None;
    }
    // Few docs have a line that ends in two spaces; and where it is in the source is only told for `///` and `//!`.
    if !comments.iter().all(|c| c.shape().is_line()) || !comments.iter().any(|c| ends_in_blanks(c.text())) {
        return None;
    }
    // `///!` is a `//!` mistyped: only that is said of it.
    if comments.iter().any(|c| c.text().starts_with('!') && c.is_outer()) {
        return None;
    }
    if items::is_a_macro_s(&of) || of.ancestors().any(|n| items::may_be_rewritten(&n)) {
        return None;
    }
    let pieces = comments.iter().map(|c| (Kind::Line, c.text().replace("\r\n", "\n").trim_end_matches('\r').to_string())).collect();
    let doc = markdown(pieces);
    if doc.trim().is_empty() {
        return None;
    }
    let first = comments.first().map(|c| c.syntax().text_range().start())?;
    let last = comments.last().map_or(first, |c| c.syntax().text_range().end());
    // The source from the first comment to the last, and where each comment is in it.
    let snippet: String = of
        .descendants_with_tokens()
        .filter_map(NodeOrToken::into_token)
        .skip_while(|t| t.text_range().start() < first)
        .take_while(|t| t.text_range().end() <= last)
        .map(|t| t.text().to_string())
        .collect();
    let fragments: Vec<Range<usize>> = comments
        .iter()
        .map(|c| usize::from(c.syntax().text_range().start() - first)..usize::from(c.syntax().text_range().end() - first))
        .collect();
    let mapping = Mapping::new(&doc, &snippet, &fragments);
    Some((of, Docs { text: doc, first, mapping }))
}

/// Where in the markdown each hard break starts that isn't a backslash.
fn breaks(doc: &str) -> impl Iterator<Item = Range<usize>> {
    use pulldown_cmark::{BrokenLink, CowStr, Event, Options, Parser};
    let options = Options::ENABLE_TABLES | Options::ENABLE_FOOTNOTES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let mut fake = |_: BrokenLink<'_>| Some((CowStr::from("fake"), CowStr::from("fake")));
    let events: Vec<_> = Parser::new_with_broken_link_callback(doc, options, Some(&mut fake)).into_offset_iter().collect();
    events.into_iter().filter(|(event, range)| *event == Event::HardBreak && !doc[range.clone()].trim().starts_with('\\')).map(|(_, r)| r)
}

/// What rustc's `source_span_for_markdown_range` makes of the lines of docs that are all sugared (`///`), found once for
/// every break: each markdown line, and the source line it is found in.
struct Mapping {
    /// For each markdown line, from `0`, until the source has no line for one.
    lines: Vec<Line>,
    /// How many of the first `n` lines, as each of these is counted, fail the place of whatever is at or after them: the
    /// lines `n` and after are only reached by passing the first `n`.
    bad_fragment: Vec<usize>,
    /// How many of the first `n` lines had a skipped source line with something in it.
    skipped_text: Vec<usize>,
    /// What the first `n` lines give to where the range starts, without their offsets.
    start: Vec<usize>,
}

/// One markdown line in the source.
struct Line {
    /// The bytes of the source lines that came before it and aren't markdown, newlines too.
    skipped: usize,
    /// Whether one of them has something in it besides space.
    skipped_text: bool,
    /// How much longer its source line is: the `///` and the indent.
    longer: usize,
    /// Where it is in its source line.
    offset: usize,
    /// Whether what is on its source line besides the comment is space.
    alone: bool,
}

impl Mapping {
    fn new(markdown: &str, snippet: &str, fragments: &[Range<usize>]) -> Mapping {
        let mut src_lines = snippet.split_terminator('\n');
        let (mut seen, mut next) = (0, 0);
        let mut lines = Vec::new();
        'markdown: for md_line in markdown.split_terminator('\n') {
            let (mut skipped, mut skipped_text) = (0, false);
            loop {
                let Some(source_line) = src_lines.next() else { break 'markdown };
                step(1);
                let line = seen..seen + source_line.len();
                seen += source_line.len() + 1;
                // The fragments are in order, and a line is after the ones that end before it.
                while fragments.get(next).is_some_and(|f| f.end <= line.start) {
                    next += 1;
                }
                let fragment = fragments.get(next).filter(|f| f.start < line.end);
                let Some((fragment, offset)) = fragment.zip(source_line.find(md_line)) else {
                    skipped += source_line.len() + 1;
                    skipped_text |= source_line.chars().any(|c| !c.is_whitespace());
                    continue;
                };
                let text = |part: Option<&str>| part.is_some_and(|t| t.chars().any(|c| !c.is_whitespace()));
                let before = fragment.start > line.start && text(source_line.get(..fragment.start - line.start));
                let after = fragment.end < line.end && text(source_line.get(fragment.end - line.start..));
                let longer = source_line.len() - md_line.len();
                lines.push(Line { skipped, skipped_text, longer, offset, alone: !before && !after });
                break;
            }
        }
        let prefix = |count: &dyn Fn(&Line) -> usize| {
            let mut sums = vec![0];
            sums.extend(lines.iter().map(count).scan(0, |sum, n| {
                *sum += n;
                Some(*sum)
            }));
            sums
        };
        Mapping {
            bad_fragment: prefix(&|l| usize::from(!l.alone)),
            skipped_text: prefix(&|l| usize::from(l.skipped_text)),
            start: prefix(&|l| l.skipped + l.longer),
            lines,
        }
    }

    /// Where in the snippet the markdown `range` starts: where rustc puts its span, when it finds one.
    fn offset(&self, markdown: &str, range: &Range<usize>) -> Option<usize> {
        let starting_line = markdown[..range.start].matches('\n').count();
        let ending_line = starting_line + markdown[range.clone()].matches('\n').count();
        let at = self.lines.get(starting_line)?;
        // Every line up to the last is found, none of them has more than a comment on its line, and no line after the
        // first has a skipped line with something in it: that could be an attribute.
        self.lines.get(ending_line)?;
        let alone = self.bad_fragment[ending_line + 1] == 0;
        let clear = self.skipped_text[ending_line + 1] == self.skipped_text[starting_line + 1];
        (alone && clear).then(|| range.start + self.start[starting_line] + at.skipped + at.offset)
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::places;
    use crate::work::steps;
    use crate::{Config, Level, Lint, lint_source};

    const BREAKS: Lint = Lint::DocCommentDoubleSpaceLinebreaks;

    #[test]
    fn the_break_is_found_where_the_spaces_start_in_the_first_line_that_has_one() {
        assert_eq!(places(BREAKS, "/// a  \n/// b\nfn f() {}\n"), [(1, 6)]);
        assert_eq!(places(BREAKS, "///   a   \n///   b\nfn f() {}\n"), [(1, 8)]);
        assert_eq!(places(BREAKS, "/// a\n/// b  \n/// c  \n/// d\nfn f() {}\n"), [(2, 6)]);
        assert_eq!(places(BREAKS, "//! a  \n//! b\n"), [(1, 6)]);
    }

    #[test]
    fn what_markdown_doesn_t_take_for_a_break_is_none() {
        for text in [
            "/// a  \nfn f() {}\n",
            "/// a  \n///\n/// b\nfn f() {}\n",
            "/// a\\\n/// b\nfn f() {}\n",
            "/// ```\n/// a  \n/// b\n/// ```\nfn f() {}\n",
            "/// a\t\n/// b\nfn f() {}\n",
            "///! a  \n/// b\nfn f() {}\n",
            "#[doc(hidden)]\n/// a  \n/// b\nfn f() {}\n",
            "/// a  \n/// b\n#[doc = \"c\"]\nfn f() {}\n",
            "/** a  \n * b */\nfn f() {}\n",
        ] {
            assert_eq!(places(BREAKS, text), [], "{text}");
        }
    }

    #[test]
    fn only_docs_written_another_way_end_the_check() {
        let derive = "#[cfg_attr(feature = \"off\", derive(Debug))]";
        for attr in [derive, "#[cfg_attr(docsrs, doc(cfg(feature = \"on\")))]", "#[doc(alias = \"x\")]", "#[cfg_attr(any(), doc = \"c\")]"]
        {
            assert_eq!(places(BREAKS, &format!("/// a  \n/// b\n{attr}\nstruct S;\n")), [(1, 6)], "{attr}");
        }
        for attr in ["#[cfg_attr(feature = \"on\", doc = \"c\")]", "#[cfg_attr(all(), doc(hidden))]", "#[doc(alias = \"x\", hidden)]"] {
            assert_eq!(places(BREAKS, &format!("/// a  \n/// b\n{attr}\nstruct S;\n")), [], "{attr}");
        }
    }

    #[test]
    fn two_blanks_of_either_kind_are_a_break() {
        assert_eq!(places(BREAKS, "/// a \t \n/// b\nfn f() {}\n"), [(1, 6)]);
        assert_eq!(places(BREAKS, "/// a\t \n/// b\nfn f() {}\n"), [(1, 6)]);
    }

    #[test]
    fn a_break_before_an_attribute_is_skipped_for_the_next() {
        // rustc can't tell where the first is: the attribute is on its next line.
        assert_eq!(places(BREAKS, "/// a  \n#[inline]\n/// b  \n/// c\nfn f() {}\n"), [(3, 6)]);
        assert_eq!(places(BREAKS, "/// a  \n#[inline]\n/// b\nfn f() {}\n"), []);
    }

    #[test]
    fn the_inner_docs_of_a_module_and_a_function_are_its_docs() {
        assert_eq!(places(BREAKS, "mod m {\n    //! a  \n    //! b\n}\n"), [(2, 10)]);
        assert_eq!(places(BREAKS, "fn f() {\n    //! a  \n    //! b\n}\n"), [(2, 10)]);
        assert_eq!(places(BREAKS, "/// a  \n/// b\nmod m {\n    //! c  \n    //! d\n}\n"), [(1, 6)]);
    }

    #[test]
    fn the_level_is_the_items() {
        let mut config = Config::default();
        config.set(Lint::DeadCode, Level::Allow);
        config.set(BREAKS, Level::Warn);
        let text = "#[allow(clippy::doc_comment_double_space_linebreaks)]\n/// a  \n/// b\nfn f() {}\n";
        assert_eq!(lint_source(text, &config), []);
    }

    #[test]
    fn the_work_grows_with_the_size() {
        type Input = fn(usize) -> String;
        let inputs: [(&str, Input); 3] = [
            ("breaks", |n| format!("{}fn f() {{}}\n", "/// a  \n".repeat(n))),
            ("breaks with an attribute after each", |n| format!("{}fn f() {{}}\n", "/// a  \n#[inline]\n".repeat(n))),
            ("items with docs", |n| "/// a  \n/// b\nfn f() {}\n".repeat(n)),
        ];
        let mut config = Config::default();
        config.set(BREAKS, Level::Warn);
        for (name, input) in inputs {
            let [small, large] = [100, 400].map(|n| {
                let text = input(n);
                steps(|| drop(lint_source(&text, &config)))
            });
            assert!(small > 0, "{name}: nothing is counted");
            assert!(large < small * 6, "{name}: {small} steps, then {large}");
        }
    }
}
