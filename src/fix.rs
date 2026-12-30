//! `--fix`: write what clippy would for the findings whose suggestion is machine-applicable, as `cargo clippy --fix` does.
//!
//! A round lints as the run does, the tree or a change alone, and applies the edits of each file that don't overlap, the outermost first; what an edit leaves or
//! uncovers is for the next round. An edit that a file wouldn't parse after isn't made: clippy has a few of those.

use crate::suggest::{Applicability, Edit, Suggestion};
use crate::{Cache, Change, Config, Finding, Report, lint_tree};
use ra_ap_syntax::{Edition, SourceFile};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::path::Path;

/// What [`fix_tree`] did.
#[derive(Debug, Default)]
pub struct Fixes {
    /// The files that it wrote, each with how many suggestions it applied there.
    pub fixed: BTreeMap<String, usize>,
    /// Those with something to fix that it left, and why.
    pub refused: BTreeMap<String, String>,
    /// Whether it stopped with more to do.
    pub more: bool,
}

impl Fixes {
    /// How often it lints the tree and applies what it finds, as often as `cargo fix`.
    pub const ROUNDS: usize = 4;
}

/// What a run found: [`fix`] applies what its findings suggest.
pub trait Found {
    /// Each finding with the path of its file from the root.
    fn found(&self) -> impl Iterator<Item = (&str, &Finding)>;
}

impl Found for Report {
    fn found(&self) -> impl Iterator<Item = (&str, &Finding)> {
        self.findings.iter().map(|(path, finding)| (path.as_str(), finding))
    }
}

/// A report with something beside it, such as the configurations of each finding.
impl<T> Found for (Report, T) {
    fn found(&self) -> impl Iterator<Item = (&str, &Finding)> {
        self.0.found()
    }
}

/// What the change adds, and nothing that was there before it: where the base wasn't checked nobody knows, so nothing there is fixed.
impl Found for Change {
    fn found(&self) -> impl Iterator<Item = (&str, &Finding)> {
        let is_known = |path: &str| {
            !self.unchecked_base.iter().any(|(unchecked, _)| {
                // A manifest or a `clippy.toml` gives the levels of what is below it.
                let unchecked = Path::new(unchecked);
                let below = unchecked.extension().filter(|e| *e == "toml").and_then(|_| unchecked.parent());
                Path::new(path).starts_with(below.unwrap_or(unchecked))
            })
        };
        self.added.iter().filter(move |added| is_known(&added.at.path)).map(|added| (added.at.path.as_str(), &added.at.finding))
    }
}

/// Fix the files under `root`, and lint them as [`lint_tree`] does: the report is of what is left.
#[must_use]
pub fn fix_tree(root: &Path, base: &Config, cache: &mut Cache, threads: usize) -> (Report, Fixes) {
    let (Ok(report), fixes) = fix(root, || Ok::<_, Infallible>(lint_tree(root, base, cache, threads)));
    (report, fixes)
}

/// Fix what `lint` finds in the files under `root`. It is called again after each round, on what that wrote, and what it gives last is
/// what is left. When it fails the fixes of the rounds before it stay, and come with its error.
pub fn fix<R: Found, E>(root: &Path, mut lint: impl FnMut() -> Result<R, E>) -> (Result<R, E>, Fixes) {
    let mut fixes = Fixes::default();
    let mut left = lint();
    for _ in 0..Fixes::ROUNDS {
        let Ok(found) = &left else { return (left, fixes) };
        // Every text is made before one is written: two paths may lead to one file, by a link, and the edits are to the text that was linted.
        let mut texts = Vec::new();
        for (path, suggestions) in to_apply(found) {
            match fixed_text(&root.join(&path), &suggestions) {
                Ok(fixed) => texts.push((path, fixed)),
                Err(why) => drop(fixes.refused.insert(path, why)),
            }
        }
        let mut wrote = false;
        for (path, Fixed { text, count, broken }) in texts {
            if broken > 0 {
                let edits = if broken == 1 { "an edit" } else { "edits" };
                fixes.refused.insert(path.clone(), format!("it wouldn't parse after {edits} that clippy suggests ({broken})"));
            }
            if count == 0 {
                continue;
            }
            match std::fs::write(root.join(&path), text) {
                Ok(()) => {
                    *fixes.fixed.entry(path).or_default() += count;
                    wrote = true;
                }
                Err(e) => drop(fixes.refused.insert(path, format!("it can't be written: {e}"))),
            }
        }
        if !wrote {
            return (left, fixes);
        }
        left = lint();
    }
    fixes.more = left.as_ref().is_ok_and(|found| to_apply(found).keys().any(|path| !fixes.refused.contains_key(path)));
    (left, fixes)
}

/// The suggestions of what is `found` to apply in each file.
fn to_apply(found: &impl Found) -> BTreeMap<String, Vec<Suggestion>> {
    let mut out: BTreeMap<String, Vec<Suggestion>> = BTreeMap::new();
    for (path, finding) in found.found() {
        let sure = finding.suggestion.as_ref().filter(|s| s.applicability == Applicability::MachineApplicable);
        if let Some(suggestion) = sure {
            out.entry(path.to_string()).or_default().push(suggestion.clone());
        }
    }
    out
}

/// The text of a file after its edits.
struct Fixed {
    text: String,
    /// How many suggestions are applied in it.
    count: usize,
    /// How many it wouldn't parse after, which aren't.
    broken: usize,
}

/// The text of the file at `path` with `suggestions` applied.
fn fixed_text(path: &Path, suggestions: &[Suggestion]) -> Result<Fixed, String> {
    let before = std::fs::read_to_string(path).map_err(|e| format!("it can't be read: {e}"))?;
    let (text, count) = apply(&before, suggestions);
    if count == 0 {
        return Ok(Fixed { text, count, broken: 0 });
    }
    // The package's edition isn't at hand, and any that the file is fine in tells.
    let edition = [Edition::Edition2024, Edition::Edition2021, Edition::Edition2018, Edition::Edition2015];
    let edition = edition.into_iter().find(|&edition| parses(&before, edition)).ok_or("it doesn't parse")?;
    if parses(&text, edition) {
        return Ok(Fixed { text, count, broken: 0 });
    }
    let alone = |s: &&Suggestion| parses(&apply(&before, std::slice::from_ref(*s)).0, edition);
    let good: Vec<Suggestion> = suggestions.iter().filter(alone).cloned().collect();
    let (text, count) = apply(&before, &good);
    if !parses(&text, edition) {
        return Err("it wouldn't parse after the edits that clippy suggests".into());
    }
    Ok(Fixed { text, count, broken: suggestions.len() - good.len() })
}

pub(crate) fn parses(text: &str, edition: Edition) -> bool {
    // rustc takes a byte order mark off, and the parser here doesn't.
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    SourceFile::parse(text, edition).errors().is_empty()
}

/// `text` with the edits of each of the `suggestions` that doesn't overlap one before it, the outermost first; how many.
pub(crate) fn apply(text: &str, suggestions: &[Suggestion]) -> (String, usize) {
    let mut sorted: Vec<&[Edit]> = suggestions.iter().map(|s| s.edits.as_slice()).filter(|e| !e.is_empty()).collect();
    sorted.sort_by_key(|edits| (edits[0].start, Reverse(edits[edits.len() - 1].end)));
    // A file of two packages has a finding for each.
    sorted.dedup();
    let mut taken: BTreeSet<(u32, u32)> = BTreeSet::new();
    let mut edits: Vec<&Edit> = Vec::new();
    let mut count = 0;
    for suggestion in sorted {
        let is_in_text = |e: &Edit| text.get(e.start as usize..e.end as usize).is_some();
        if suggestion.iter().all(|e| is_in_text(e) && !overlaps(&taken, e)) {
            taken.extend(suggestion.iter().map(|e| (e.start, e.end)));
            edits.extend(suggestion);
            count += 1;
        }
    }
    edits.sort_by_key(|e| (e.start, e.end));
    let (mut out, mut at) = (String::with_capacity(text.len()), 0);
    for e in edits {
        out.push_str(&text[at..e.start as usize]);
        out.push_str(&e.text);
        at = e.end as usize;
    }
    out.push_str(&text[at..]);
    (out, count)
}

/// Whether `edit` shares a byte with one of `taken`, which share none, or inserts where one of them does.
fn overlaps(taken: &BTreeSet<(u32, u32)>, edit: &Edit) -> bool {
    let before = taken.range(..=(edit.end, u32::MAX)).rev().take_while(|(_, end)| *end >= edit.start);
    before
        .into_iter()
        .any(|&(start, end)| (start < edit.end && edit.start < end) || (start == end && (start, end) == (edit.start, edit.end)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn suggestion(edits: &[(u32, u32, &str)]) -> Suggestion {
        let edits = edits.iter().map(|&(start, end, text)| Edit { start, end, text: text.into() }).collect();
        Suggestion { before: Vec::new(), help: "try".into(), applicability: Applicability::MachineApplicable, edits, or: Vec::new() }
    }

    #[test]
    fn the_outermost_of_two_that_overlap_is_applied_and_the_other_waits() {
        let (inner, outer) = (suggestion(&[(2, 3, "X")]), suggestion(&[(1, 4, "Y")]));
        assert_eq!(apply("abcde", &[inner.clone(), outer]), ("aYe".into(), 1));
        assert_eq!(apply("abcde", &[inner.clone(), inner]), ("abXde".into(), 1));
    }

    #[test]
    fn all_the_edits_of_a_suggestion_are_applied_or_none() {
        let both = suggestion(&[(0, 1, "X"), (4, 5, "Z")]);
        assert_eq!(apply("abcde", &[both.clone(), suggestion(&[(1, 1, "("), (2, 2, ")")])]), ("X(b)cdZ".into(), 2));
        assert_eq!(apply("abcde", &[both, suggestion(&[(3, 5, "Y")])]), ("XbcdZ".into(), 1));
    }

    #[test]
    fn two_that_insert_at_one_place_are_not_both_applied() {
        let one = suggestion(&[(1, 1, "("), (2, 2, ")")]);
        let other = suggestion(&[(1, 1, "["), (3, 3, "]")]);
        assert_eq!(apply("abcde", &[one, other]), ("a[bc]de".into(), 1));
    }

    #[test]
    fn an_edit_that_is_not_in_the_text_is_not_applied() {
        assert_eq!(apply("é", &[suggestion(&[(1, 2, "")]), suggestion(&[(2, 9, "")])]), ("é".into(), 0));
    }
}
