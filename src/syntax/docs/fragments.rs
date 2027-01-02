//! Where a range of a doc's markdown is in the file: rustc's `source_span_for_markdown_range`, which clippy asks
//! for the place of what it found in the docs.

use crate::safety_doc::{Kind, beautify};
use crate::work::step;
use std::borrow::Cow;
use std::cell::OnceCell;
use std::ops::Range;

/// One doc comment or `#[doc = ".."]` of an item.
pub(in crate::syntax) struct Fragment {
    pub(super) kind: Kind,
    /// Where it is in the file: a comment, or the string literal of an attribute.
    pub(super) span: Range<usize>,
    /// The length of its text, as it goes in the docs before the indent is taken off.
    pub(super) len: usize,
    /// How many lines of the markdown it has.
    lines: usize,
}

impl Fragment {
    pub(in crate::syntax) fn new(kind: Kind, span: Range<usize>, text: &str) -> Fragment {
        let clean = beautify(text, kind == Kind::Block);
        let text = clean.as_deref().unwrap_or(text);
        let lines = if text.is_empty() { 1 } else { text.lines().count() };
        Fragment { kind, span, len: text.len(), lines }
    }
}

/// What the lines of a doc made of comments say of where each is in the source, found in one pass over both: the bytes of
/// the source that come before the markdown of each line, and where the line starts in its own.
struct Rows {
    /// Where the source of the first fragment starts.
    from: usize,
    /// For each line of the markdown that the pass reached without a failure: the source bytes before it, and its offset
    /// in the line it is on.
    rows: Vec<(usize, usize)>,
}

/// The places of the ranges of one doc.
pub(super) struct Mapper<'a> {
    markdown: &'a str,
    fragments: &'a [Fragment],
    text: &'a dyn Fn(Range<usize>) -> String,
    /// The source of the fragments, the one text of those that are comments or one for each of the others.
    snippets: OnceCell<Vec<String>>,
    rows: OnceCell<Rows>,
}

impl<'a> Mapper<'a> {
    /// `text` gives the file's text in a range.
    pub(super) fn new(markdown: &'a str, fragments: &'a [Fragment], text: &'a dyn Fn(Range<usize>) -> String) -> Mapper<'a> {
        Mapper { markdown, fragments, text, snippets: OnceCell::new(), rows: OnceCell::new() }
    }

    fn snippets(&self) -> &[String] {
        self.snippets.get_or_init(|| {
            if self.fragments.iter().any(|f| f.kind == Kind::Raw) {
                self.fragments.iter().map(|f| (self.text)(f.span.clone())).collect()
            } else {
                let all = self.fragments.first().zip(self.fragments.last()).map(|(first, last)| first.span.start..last.span.end);
                all.map_or_default(|all| vec![(self.text)(all)])
            }
        })
    }

    /// The start in the file of the markdown's `range`, as rustc finds it; `None` where it can't be told.
    pub(super) fn start_of(&self, range: &Range<usize>) -> Option<usize> {
        if let [only] = self.fragments
            && only.kind == Kind::Raw
            && self.snippets().first().is_some_and(|s| s.trim_end() == self.markdown.trim_end())
        {
            return Some(only.span.start + range.start);
        }
        if self.fragments.iter().any(|f| f.kind == Kind::Raw) {
            return found_in_one(self.markdown, self.fragments, self.snippets(), range);
        }
        let all = self.fragments.first()?.span.start..self.fragments.last()?.span.end;
        if self.markdown.get(range.clone())?.contains('\n') {
            return sugared(self.snippets().first()?, all, self.markdown, range, self.fragments);
        }
        // A range inside one line: the lines before it decide where it is.
        let snippet = self.snippets().first()?;
        let rows = self.rows.get_or_init(|| rows(snippet, &all, self.markdown, self.fragments));
        let line = self.markdown.get(..range.start)?.matches('\n').count();
        let (before, offset) = *rows.rows.get(line)?;
        Some(rows.from + range.start + before + offset)
    }
}

/// Where `range` of the `markdown` is when some fragments are `#[doc = ".."]`: what is there to find is once in the text of
/// the one that the whole range is in. `snippets` has the source of each of the `fragments`.
pub(in crate::syntax) fn found_in_one(markdown: &str, fragments: &[Fragment], snippets: &[String], range: &Range<usize>) -> Option<usize> {
    let pattern = markdown.get(range.clone())?;
    if pattern.is_empty() {
        return None;
    }
    // The last line that the range has a part of: the end of a line is that line's.
    let line = |at: usize| markdown.get(..at).map(|before| before.matches('\n').count());
    let (first, last) = (line(range.start)?, line(range.end - 1)?);
    let mut from = 0;
    let (fragment, snippet) = fragments.iter().zip(snippets).find(|(fragment, _)| {
        step(1);
        let lines = from..from + fragment.lines;
        from = lines.end;
        lines.contains(&first) && lines.contains(&last)
    })?;
    // rustc reads a file without the `\r` of each `\r\n`.
    let clean = if snippet.contains("\r\n") { Cow::Owned(snippet.replace("\r\n", "\n")) } else { Cow::Borrowed(snippet.as_str()) };
    let at = clean.find(pattern)?;
    let again = clean.as_bytes().get(at + 1..).is_some_and(|rest| rest.windows(pattern.len()).any(|w| w == pattern.as_bytes()));
    let returns = snippet.match_indices("\r\n").enumerate().take_while(|(n, (i, _))| i - n < at).count();
    (!again).then_some(fragment.span.start + at + returns)
}

/// The match of every line of the markdown to a line of the source: the loop that [`sugared`] runs for one range, run
/// once. A source line that has no markdown line is counted in the bytes before the next one that has.
fn rows(snippet: &str, all: &Range<usize>, markdown: &str, fragments: &[Fragment]) -> Rows {
    let mut source_lines = snippet.split_terminator('\n');
    let (mut before, mut previous) = (0, 0);
    let mut rows = Vec::new();
    'lines: for md_line in markdown.split_terminator('\n') {
        loop {
            step(1);
            let Some(source_line) = source_lines.next() else { break 'lines };
            let (low, high) = (all.start + previous, all.start + previous + source_line.len());
            let fragment = fragments.iter().find(|f| f.span.start < high && low < f.span.end);
            previous += source_line.len() + 1;
            if let Some(fragment) = fragment
                && let Some(offset) = source_line.find(md_line)
            {
                if !is_alone(source_line, low, high, fragment) {
                    break 'lines;
                }
                rows.push((before, offset));
                before += source_line.len() - md_line.len();
                break;
            }
            before += source_line.len() + 1;
        }
    }
    Rows { from: all.start, rows }
}

/// Is the comment all that is on its line, but for indentation? What else there is may be an attribute.
fn is_alone(source_line: &str, low: usize, high: usize, fragment: &Fragment) -> bool {
    let before = fragment.span.start.checked_sub(low).and_then(|n| source_line.get(..n));
    let after = fragment.span.end.checked_sub(low).and_then(|n| source_line.get(n..));
    !((fragment.span.start > low && before.is_none_or(|b| b.chars().any(|c| !c.is_whitespace())))
        || (fragment.span.end < high && after.is_none_or(|a| a.chars().any(|c| !c.is_whitespace()))))
}

/// Every fragment is a comment: the lines of the source and those of the markdown are matched one by one.
fn sugared(snippet: &str, all: Range<usize>, markdown: &str, range: &Range<usize>, fragments: &[Fragment]) -> Option<usize> {
    let starting_line = markdown.get(..range.start)?.matches('\n').count();
    let ending_line = starting_line + markdown.get(range.clone())?.matches('\n').count();
    let mut source_lines = snippet.split_terminator('\n');
    let (mut start_bytes, mut previous) = (0, 0);
    'outer: for (line_no, md_line) in markdown.split_terminator('\n').enumerate() {
        loop {
            step(1);
            let source_line = source_lines.next()?;
            let (low, high) = (all.start + previous, all.start + previous + source_line.len());
            let fragment = fragments.iter().find(|f| f.span.start < high && low < f.span.end);
            previous += source_line.len() + 1;
            if let Some(fragment) = fragment
                && let Some(offset) = source_line.find(md_line)
            {
                if !is_alone(source_line, low, high, fragment) {
                    return None;
                }
                if line_no == starting_line {
                    start_bytes += offset;
                    if starting_line == ending_line {
                        break 'outer;
                    }
                } else if line_no == ending_line {
                    break 'outer;
                } else if line_no < starting_line {
                    start_bytes += source_line.len() - md_line.len();
                }
                break;
            }
            // A source line that has no markdown line is counted, and one with something on it past the first is
            // an attribute that a suggestion would delete.
            if line_no <= starting_line {
                start_bytes += source_line.len() + 1;
            } else if source_line.chars().any(|c| !c.is_whitespace()) {
                return None;
            }
        }
    }
    Some(all.start + range.start + start_bytes)
}
