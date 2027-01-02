//! `lint_groups_priority`, ported from clippy 1.101.0's `cargo/lint_groups_priority.rs`: a lint group in `Cargo.toml`
//! with the priority of a lint of another level. Cargo passes the lints to rustc in the order of their priority and
//! then their name, so the group can come after the lint and undo it.
//!
//! clippy 1.101.0 has it for rustc's groups alone: its code is that of 1.100.1, but it finds no group of its own any more, so a
//! `[lints.clippy]` table has no finding (tried on both, 2026-12-31).
//!
//! clippy reads the file `Cargo.toml` in the directory it runs in: for a package of a workspace that is the workspace's.
//! So the root's `[lints]` and `[workspace.lints]` are read, and no other manifest.

use crate::files::Files;
use crate::work::metered;
use crate::{Config as Levels, Finding, Lint};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use toml::de::{DeTable, DeValue};

/// Lint groups of rustc: what `rustc -W help` lists (1.101.0), and `bad_style`, the old name of `nonstandard_style`.
/// `warnings` is not here: it is left out.
const RUSTC_GROUPS: &[&str] = &[
    "bad_style",
    "deprecated_safe",
    "future_incompatible",
    "keyword_idents",
    "let_underscore",
    "nonstandard_style",
    "refining_impl_trait",
    "rust_2018_compatibility",
    "rust_2018_idioms",
    "rust_2021_compatibility",
    "rust_2024_compatibility",
    "unknown_or_malformed_diagnostic_attributes",
    "unused",
];

/// Lint groups of clippy.
pub(crate) const CLIPPY_GROUPS: &[&str] =
    &["all", "cargo", "complexity", "correctness", "default", "nursery", "pedantic", "perf", "restriction", "style", "suspicious"];

/// A finding in a manifest: where the group's name is (1-based line and column) and what clippy says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Found {
    pub(crate) line: u32,
    pub(crate) column: u32,
    pub(crate) message: String,
}

/// The level and priority a lint has in the table.
struct Config<'a> {
    level: &'a str,
    /// `None` when it isn't written.
    priority: Option<i64>,
}

impl<'a> Config<'a> {
    fn parse(value: &'a DeValue<'_>) -> Option<Config<'a>> {
        match value {
            DeValue::String(level) => Some(Config { level, priority: None }),
            DeValue::Table(table) => {
                let level = table.get("level")?.get_ref().as_str()?;
                let priority = match table.get("priority") {
                    Some(priority) => {
                        let integer = priority.get_ref().as_integer()?;
                        Some(i64::from_str_radix(integer.as_str(), integer.radix()).ok()?)
                    }
                    None => None,
                };
                Some(Config { level, priority })
            }
            _ => None,
        }
    }

    fn priority(&self) -> i64 {
        self.priority.unwrap_or(0)
    }
}

fn check_table(table: &DeTable<'_>, groups: &[&str], text: &str, out: &mut Vec<Found>) {
    let mut lints = Vec::new();
    let mut found = Vec::new();
    for (name, value) in table {
        if name.get_ref() == "warnings" {
            continue;
        }
        let Some(config) = Config::parse(value.get_ref()) else { continue };
        if groups.contains(&&**name.get_ref()) {
            found.push((name, config));
        } else {
            lints.push(config);
        }
    }
    for (group, config) in found {
        if lints.iter().any(|lint| lint.priority() == config.priority() && lint.level != config.level) {
            let (line, column) = position(text, group.span().start);
            out.push(Found {
                line,
                column,
                message: format!("lint group `{}` has the same priority ({}) as a lint", group.get_ref(), config.priority()),
            });
        }
    }
}

/// 1-based line and column, in characters, of the byte offset `at`.
pub(crate) fn position(text: &str, at: usize) -> (u32, u32) {
    let before = text.get(..at).unwrap_or(text);
    let line = before.matches('\n').count() + 1;
    let column = before.rsplit('\n').next().map_or(0, |l| l.chars().count()) + 1;
    (u32::try_from(line).unwrap_or(u32::MAX), u32::try_from(column).unwrap_or(u32::MAX))
}

/// What clippy says of the manifest `text`, in the order of the file. One that doesn't parse has nothing.
pub(crate) fn groups_priority(text: &str) -> Vec<Found> {
    let Ok(document) = DeTable::parse(text) else { return Vec::new() };
    let mut out = Vec::new();
    let root = document.get_ref();
    let workspace = root.get("workspace").and_then(|w| w.get_ref().as_table());
    for table in std::iter::once(root).chain(workspace) {
        let Some(lints) = table.get("lints").and_then(|l| l.get_ref().as_table()) else { continue };
        if let Some(table) = lints.get("rust").and_then(|t| t.get_ref().as_table()) {
            check_table(table, RUSTC_GROUPS, text, &mut out);
        }
    }
    let by_place: BTreeMap<(u32, u32), Found> = out.into_iter().map(|f| ((f.line, f.column), f)).collect();
    by_place.into_values().collect()
}

/// Add to `findings`, which are in the order of their paths and places, those of the manifest in the root of `source`, for
/// crates with these `levels`.
pub(crate) fn add(source: &dyn Files, findings: &mut Vec<(String, Finding)>, levels: impl FnOnce() -> Vec<(Levels, bool)>) {
    let Some(text) = source.text(&source.root().join("Cargo.toml")) else { return };
    let found = of_manifest(&text, levels);
    if !found.is_empty() {
        findings.extend(found.into_iter().map(|f| ("Cargo.toml".to_string(), f)));
        findings.sort_by(|(a, f), (b, g)| (Path::new(a), f.line, f.column).cmp(&(Path::new(b), g.line, g.column)));
    }
}

/// The findings in the root manifest `text` for crates with these `levels`: one for each level that is not allow in one
/// of them, as clippy prints it once for each crate it compiles.
fn of_manifest(text: &str, levels: impl FnOnce() -> Vec<(Levels, bool)>) -> Vec<Finding> {
    let found = metered("lint_groups_priority", || {
        let found = groups_priority(text);
        if !found.is_empty() {
            crate::work::found(Lint::LintGroupsPriority);
        }
        found
    });
    if found.is_empty() {
        return Vec::new();
    }
    let levels: BTreeSet<_> =
        levels().iter().flat_map(|(config, test)| config.levels_at(Lint::LintGroupsPriority, &[*test], &[], &[])).collect();
    levels
        .into_iter()
        .flat_map(|level| {
            found.iter().map(move |f| Finding {
                lint: Lint::LintGroupsPriority,
                level,
                line: f.line,
                column: f.column,
                message: f.message.clone(),
                suggestion: None,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str) -> Vec<(u32, u32, String)> {
        groups_priority(text).into_iter().map(|f| (f.line, f.column, f.message)).collect()
    }

    #[test]
    fn a_group_and_a_lint_of_another_level_at_one_priority() {
        let text = "[lints.rust]\nunused = \"warn\"\ndead_code = \"allow\"\n";
        assert_eq!(lines(text), [(2, 1, "lint group `unused` has the same priority (0) as a lint".to_string())]);
    }

    #[test]
    fn a_lower_priority_or_the_same_level_is_fine() {
        assert_eq!(lines("[lints.rust]\nunused = { level = \"warn\", priority = -1 }\ndead_code = \"allow\"\n"), []);
        assert_eq!(lines("[lints.rust]\nunused = \"warn\"\ndead_code = \"warn\"\n"), []);
        assert_eq!(lines("[lints.rust]\nunused = \"warn\"\ndead_code = { level = \"allow\", priority = 1 }\n"), []);
    }

    #[test]
    fn what_cargo_reads_is_read() {
        let text = "[workspace.lints.rust]\nunused = \"warn\"\nwarnings = \"deny\"\ndead_code = \"allow\"\n[lints.rust]\nnonstandard_style = { level = \"warn\", priority = 0x1 }\nnon_snake_case = { level = \"deny\", priority = 1 }\n";
        let found = lines(text);
        assert_eq!(found.iter().map(|f| f.0).collect::<Vec<_>>(), [2, 6]);
        assert_eq!(found[1].2, "lint group `nonstandard_style` has the same priority (1) as a lint");
    }

    #[test]
    fn a_group_of_clippy_s_has_no_finding() {
        assert_eq!(lines("[lints.clippy]\npedantic = \"warn\"\ntodo = \"allow\"\n"), []);
        assert_eq!(lines("[workspace.lints.clippy]\nall = \"warn\"\ntodo = \"allow\"\n"), []);
    }

    #[test]
    fn what_is_not_a_table_of_lints_is_left_alone() {
        assert_eq!(lines("not toml"), []);
        assert_eq!(lines("[lints.rust]\nunused = \"warn\"\n"), []);
        assert_eq!(lines("[lints.rust]\nunused = true\ndead_code = \"allow\"\n"), []);
    }
}
