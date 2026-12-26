//! A finding as `--message-format` prints it: clippy's text, rustc's JSON diagnostic on one line, or `file:line:col: level: text`.

use crate::{Finding, Level, Suggestion};
use serde_json::{Value, json};
use std::path::Path;

/// What is before a help line in the text of a finding.
pub(crate) const HELP: &str = "\n  = help: ";

/// What a finding says beside what it suggests: some messages have the help, for where there is no suggestion.
pub(crate) fn without_help(mut message: String, suggests: bool) -> String {
    if suggests && let Some(at) = message.find(HELP) {
        message.truncate(at);
    }
    message
}

/// The values of cargo's `--message-format` that nagz reads.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Format {
    #[default]
    Human,
    Json,
    Short,
}

impl Format {
    /// `human`, `json` or `short`, as cargo spells them.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Format> {
        match name {
            "human" => Some(Format::Human),
            "json" => Some(Format::Json),
            "short" => Some(Format::Short),
            _ => None,
        }
    }
}

/// The text of a finding as it is printed by default; `note` is what follows its lint's name in the `= note:` line. What clippy
/// suggests is in a `= help:` line after that.
#[must_use]
pub fn human(path: &str, f: &Finding, note: &str) -> String {
    let help = f.suggestion.iter().flat_map(Suggestion::lines).map(|line| format!("  = help: {line}\n")).collect::<String>();
    format!("{}: {}\n  --> {path}:{}:{}\n  = note: `{}`{note}\n{help}", f.level.word(), f.message, f.line, f.column, f.lint.name())
}

/// One line for `f` in `format`, which isn't [`Format::Human`]. `root` is where `path` is read from, for the byte offsets of `json`.
///
/// The span ends where it starts: a finding keeps no end yet. The edits of a suggestion are the spans of a child, as rustc has them.
#[must_use]
pub fn line(format: Format, root: &Path, path: &str, f: &Finding, note: &str) -> String {
    if format == Format::Short {
        return format!("{path}:{}:{}: {}: {}", f.line, f.column, f.level.word(), f.message);
    }
    let text = std::fs::read_to_string(root.join(path)).ok();
    let byte = text.as_deref().and_then(|text| byte_offset(text, f.line, f.column));
    let said = f.suggestion.iter().flat_map(|s| &s.before).map(|help| help_without_edit(help));
    let edits = text.iter().flat_map(|text| f.suggestion.iter().flat_map(Suggestion::all).map(|s| child(s, path, text)));
    let children: Vec<Value> = said.chain(edits).collect();
    let level = if f.level >= Level::Deny { "error" } else { "warning" };
    json!({
        "$message_type": "diagnostic",
        "message": f.message,
        "code": { "code": f.lint.name(), "explanation": null },
        "level": level,
        "spans": [{
            "file_name": path,
            "byte_start": byte,
            "byte_end": byte,
            "line_start": f.line,
            "line_end": f.line,
            "column_start": f.column,
            "column_end": f.column,
            "is_primary": true,
            "text": [],
            "label": null,
            "suggested_replacement": null,
            "suggestion_applicability": null,
            "expansion": null,
        }],
        "children": children,
        "rendered": human(path, f, note),
    })
    .to_string()
}

/// [`line`] for a finding that the runs `of` have, of more than one.
#[must_use]
pub fn line_of(format: Format, root: &Path, path: &str, f: &Finding, of: &str) -> String {
    let text = line(format, root, path, f, &format!(", in {of}"));
    if format != Format::Json {
        return format!("{text} (in {of})");
    }
    let mut json: Value = serde_json::from_str(&text).unwrap_or_default();
    // After what clippy suggests, which is a child too.
    if let Some(children) = json["children"].as_array_mut() {
        children
            .push(json!({ "message": format!("in {of}"), "code": null, "level": "note", "spans": [], "children": [], "rendered": null }));
    }
    json.to_string()
}

/// A help that has no edit, as the child of a diagnostic.
fn help_without_edit(help: &str) -> Value {
    json!({ "message": help, "code": null, "level": "help", "spans": [], "children": [], "rendered": null })
}

/// `suggestion` as the child of a diagnostic on `path`, which has `text`: what rustfix reads.
fn child(suggestion: &Suggestion, path: &str, text: &str) -> Value {
    let spans = suggestion.edits.iter().map(|edit| {
        let (start, end) = (place(text, edit.start as usize), place(text, edit.end as usize));
        json!({
            "file_name": path,
            "byte_start": edit.start,
            "byte_end": edit.end,
            "line_start": start.0,
            "line_end": end.0,
            "column_start": start.1,
            "column_end": end.1,
            "is_primary": true,
            "text": lines(text, start, end),
            "label": null,
            "suggested_replacement": edit.text,
            "suggestion_applicability": suggestion.applicability.name(),
            "expansion": null,
        })
    });
    let spans: Vec<Value> = spans.collect();
    json!({ "message": suggestion.help, "code": null, "level": "help", "spans": spans, "children": [], "rendered": null })
}

/// The lines of `text` from `start` to `end`, each with the columns that are in between.
fn lines(text: &str, start: (usize, usize), end: (usize, usize)) -> Vec<Value> {
    let within = text.lines().enumerate().skip(start.0 - 1).take(end.0 + 1 - start.0);
    let line = |(at, line): (usize, &str)| {
        let first = if at + 1 == start.0 { start.1 } else { 1 };
        let last = if at + 1 == end.0 { end.1 } else { line.chars().count() + 1 };
        json!({ "text": line, "highlight_start": first, "highlight_end": last })
    };
    within.map(line).collect()
}

/// The 1-based line and column, in characters, of the byte `at` of `text`.
fn place(text: &str, at: usize) -> (usize, usize) {
    let before = text.get(..at).unwrap_or(text);
    let line = before.rfind('\n').map_or(0, |n| n + 1);
    (before.matches('\n').count() + 1, before[line..].chars().count() + 1)
}

/// The byte of `text` at a 1-based `line` and `column` in characters.
fn byte_offset(text: &str, line: u32, column: u32) -> Option<usize> {
    let before = line.checked_sub(1)? as usize;
    let mut lines = text.split_inclusive('\n').take(before).map(str::len);
    let start = lines.by_ref().sum::<usize>();
    // A line past the end of the file isn't one.
    if text.split_inclusive('\n').count() < before {
        return None;
    }
    let rest = text.get(start..)?;
    let chars = column.checked_sub(1)? as usize;
    rest.char_indices().map(|(at, _)| at).chain(Some(rest.len())).nth(chars).map(|at| start + at)
}

#[cfg(test)]
mod tests {
    use super::{Format, byte_offset, human, line, line_of};
    use crate::{Applicability, Edit, Finding, Level, Lint, Suggestion};
    use std::path::Path;

    #[test]
    fn offsets_count_characters_in_a_line() {
        let text = "ab\nhé x\n";
        assert_eq!(byte_offset(text, 1, 1), Some(0));
        assert_eq!(byte_offset(text, 2, 4), Some(7));
        assert_eq!(byte_offset(text, 3, 1), Some(9));
        assert_eq!(byte_offset(text, 9, 1), None);
    }

    #[test]
    fn each_suggestion_is_a_line_and_a_child() {
        let to = |help: &'static str, text: &str| Suggestion {
            before: Vec::new(),
            help: help.into(),
            applicability: Applicability::MaybeIncorrect,
            edits: vec![Edit { start: 0, end: 3, text: text.into() }],
            or: Vec::new(),
        };
        let suggestion = Suggestion { before: vec!["why".into()], or: vec![to("or", "b")], ..to("try", "a") };
        let (lint, level) = (Lint::ZeroPrefixedLiteral, Level::Warn);
        let found = Finding { lint, level, line: 1, column: 1, message: "c".into(), suggestion: Some(suggestion) };
        assert!(human("d.rs", &found, "").ends_with("\n  = help: why\n  = help: try: `a`\n  = help: or: `b`\n"));
        let text = line(Format::Json, Path::new(env!("CARGO_MANIFEST_DIR")), "src/diagnostic.rs", &found, "");
        let json: serde_json::Value = serde_json::from_str(&text).expect("JSON");
        let new: Vec<_> =
            json["children"].as_array().expect("a list").iter().map(|c| c["spans"][0]["suggested_replacement"].as_str()).collect();
        assert_eq!(new, [None, Some("a"), Some("b")]);
        assert_eq!((&json["children"][0]["message"], &json["children"][0]["level"]), (&"why".into(), &"help".into()));
    }

    #[test]
    fn the_configurations_come_after_what_clippy_suggests() {
        let edits = vec![Edit { start: 0, end: 3, text: String::new() }];
        let suggestion = Suggestion {
            before: Vec::new(),
            help: "remove it".into(),
            applicability: Applicability::MachineApplicable,
            edits,
            or: Vec::new(),
        };
        let (lint, level) = (Lint::NeedlessReturn, Level::Warn);
        let found = Finding { lint, level, line: 1, column: 1, message: "unneeded".into(), suggestion: Some(suggestion) };
        let text = line_of(Format::Json, Path::new(env!("CARGO_MANIFEST_DIR")), "src/diagnostic.rs", &found, "all, wasm");
        let json: serde_json::Value = serde_json::from_str(&text).expect("JSON");
        let children = json["children"].as_array().expect("a list");
        let said: Vec<_> = children.iter().map(|c| (c["level"].as_str(), c["message"].as_str())).collect();
        assert_eq!(said, [(Some("help"), Some("remove it")), (Some("note"), Some("in all, wasm"))]);
    }
}
