//! `scoreboard/engines.toml`: for each lint for which clippy asks rustc for more than types, what answers it in nagz (README, "Which
//! engine answers a lint"). These tests hold it to nagz's lints and the README to it; `scripts/engines.py` compares it with clippy's source.

use crate::Lint;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Table {
    /// The tag of clippy's whose source was read.
    clippy: String,
    lints: BTreeMap<String, Row>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Row {
    group: String,
    files: Vec<String>,
    asks: Vec<Asks>,
    engine: Vec<Engine>,
    #[serde(default)]
    why: String,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Asks {
    Const,
    Mir,
    Layout,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Engine {
    Syntax,
    Types,
    Const,
    Mir,
    Layout,
    Rustc,
}

/// The groups of clippy's that are on when nothing is said.
const DEFAULT: &[&str] = &["complexity", "correctness", "perf", "style", "suspicious"];

fn read(path: &str) -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(path)).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn table() -> Table {
    toml::from_str(&read("scoreboard/engines.toml")).expect("scoreboard/engines.toml")
}

/// What is wrong with a lint's line, given how nagz has the lint: not at all, or with the need of types or without.
fn wrong(row: &Row, needs_types: Option<bool>) -> Option<&'static str> {
    let asked = |engine| match engine {
        Engine::Const => row.asks.contains(&Asks::Const),
        Engine::Mir => row.asks.contains(&Asks::Mir),
        Engine::Layout => row.asks.contains(&Asks::Layout),
        Engine::Syntax | Engine::Types | Engine::Rustc => row.engine.len() == 1,
    };
    let is = |engine| row.engine.contains(&engine);
    if row.files.is_empty() || row.asks.is_empty() || row.engine.is_empty() {
        Some("no file, nothing asked or no engine")
    } else if !row.engine.iter().all(|&engine| asked(engine)) {
        Some("an engine for what clippy doesn't ask, or one beside `syntax`, `types` or `rustc`")
    } else if (is(Engine::Types) || is(Engine::Rustc)) && row.why.is_empty() {
        Some("no `why`")
    } else if is(Engine::Syntax) && needs_types != Some(false) {
        Some("`syntax`, and nagz doesn't answer it from the text")
    } else if is(Engine::Rustc) && needs_types.is_some() {
        Some("`rustc`, and nagz has it")
    } else {
        None
    }
}

#[test]
fn each_line_agrees_with_nagzs_lints() {
    let all: Vec<_> = table()
        .lints
        .iter()
        .filter_map(|(name, row)| {
            let lint = Lint::from_name(&format!("clippy::{name}"));
            Some(format!("{name}: {}", wrong(row, lint.map(Lint::needs_types))?))
        })
        .collect();
    assert!(all.is_empty(), "{all:#?}");
}

#[test]
fn a_line_that_disagrees_is_seen() {
    let row = |engine: &[Engine], why: &str| Row {
        group: "style".into(),
        files: vec!["a.rs".into()],
        asks: vec![Asks::Const],
        engine: engine.to_vec(),
        why: why.into(),
    };
    assert_eq!(wrong(&row(&[Engine::Const], ""), None), None);
    assert_eq!(wrong(&row(&[Engine::Syntax], ""), Some(false)), None);
    assert_eq!(wrong(&row(&[Engine::Rustc], "why"), None), None);
    for (engine, why, needs_types) in [
        (&[][..], "", None),
        (&[Engine::Mir], "", None),
        (&[Engine::Const, Engine::Types], "why", None),
        (&[Engine::Types], "", None),
        (&[Engine::Syntax], "", None),
        (&[Engine::Syntax], "", Some(true)),
        (&[Engine::Rustc], "why", Some(true)),
    ] {
        assert!(wrong(&row(engine, why), needs_types).is_some(), "{engine:?}, {why:?}, {needs_types:?}");
    }
}

#[test]
fn the_table_is_of_the_pinned_clippy() {
    let toolchain: toml::Table = toml::from_str(&read("rust-toolchain.toml")).expect("rust-toolchain.toml");
    let channel = toolchain["toolchain"]["channel"].as_str().expect("a channel");
    let minor = |version: &str| version.rsplit_once('.').expect("three numbers").0.to_owned();
    assert_eq!(
        table().clippy.strip_prefix("rust-").map(minor),
        Some(minor(channel)),
        "a new clippy: run scripts/engines.py on its source, and correct scoreboard/engines.toml"
    );
}

#[test]
fn the_readme_has_the_counts_and_what_stays_with_rustc() {
    let readme = read("README.md");
    let section = readme.split("### Which engine answers a lint\n").nth(1).expect("the section");
    let section = section.split("\n## ").next().expect("its text");
    let table = table();
    let mut counts: BTreeMap<String, [usize; 2]> = BTreeMap::new();
    for row in table.lints.values() {
        let engine = row.engine.iter().map(|e| format!("`{e:?}`").to_lowercase()).collect::<Vec<_>>().join(" and ");
        counts.entry(engine).or_default()[usize::from(!DEFAULT.contains(&row.group.as_str()))] += 1;
    }
    let all = counts.values().fold([0, 0], |sum, n| [sum[0] + n[0], sum[1] + n[1]]);
    counts.insert("**all**".into(), all);
    for (engine, [default, others]) in &counts {
        let line = format!("| {engine} | {default} | {others} |");
        assert!(section.lines().any(|l| l.starts_with(&line)), "no line `{line}` in the README");
    }
    assert_eq!(section.lines().filter(|l| l.starts_with("| ")).count(), counts.len() + 2, "a line in the README for no engine");

    let command = section.lines().find(|l| l.starts_with("cargo clippy ")).expect("the command");
    let on: Vec<_> = command.split(" -W clippy::").skip(1).map(str::trim).collect();
    let rustc: Vec<_> = table.lints.iter().filter(|(_, row)| row.engine == [Engine::Rustc]).map(|(name, _)| name.as_str()).collect();
    assert_eq!(on, rustc);
}
