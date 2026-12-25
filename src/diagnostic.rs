//! A finding as `--message-format` prints it: clippy's text, rustc's JSON diagnostic on one line, or `file:line:col: level: text`.

use crate::{Finding, Level};
use serde_json::json;
use std::path::Path;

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

/// The text of a finding as it is printed by default; `note` is what follows its lint's name in the `= note:` line.
#[must_use]
pub fn human(path: &str, f: &Finding, note: &str) -> String {
    format!("{}: {}\n  --> {path}:{}:{}\n  = note: `{}`{note}\n", f.level.word(), f.message, f.line, f.column, f.lint.name())
}

/// One line for `f` in `format`, which isn't [`Format::Human`]. `root` is where `path` is read from, for the byte offsets of `json`.
///
/// The span ends where it starts: a finding keeps no end yet.
#[must_use]
pub fn line(format: Format, root: &Path, path: &str, f: &Finding, note: &str) -> String {
    if format == Format::Short {
        return format!("{path}:{}:{}: {}: {}", f.line, f.column, f.level.word(), f.message);
    }
    let byte = std::fs::read_to_string(root.join(path)).ok().and_then(|text| byte_offset(&text, f.line, f.column));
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
        "children": [],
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
    let mut json: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
    json["children"] =
        json!([{ "message": format!("in {of}"), "code": null, "level": "note", "spans": [], "children": [], "rendered": null }]);
    json.to_string()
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
    use super::byte_offset;

    #[test]
    fn offsets_count_characters_in_a_line() {
        let text = "ab\nhé x\n";
        assert_eq!(byte_offset(text, 1, 1), Some(0));
        assert_eq!(byte_offset(text, 2, 4), Some(7));
        assert_eq!(byte_offset(text, 3, 1), Some(9));
        assert_eq!(byte_offset(text, 9, 1), None);
    }
}
