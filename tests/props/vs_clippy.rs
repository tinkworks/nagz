//! Generated crates, linted by nagz and by real clippy (the toolchain of `rust-toolchain.toml`): the findings must be
//! the same, by lint, file and line, except where nagz is known to differ.

use crate::Scratch;
use crate::model::{self, Tree};
use nagz::{Cache, Config, Level, Lint, lint_tree};
use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;
use tear_pbt::prelude::*;

/// A finding: file, line, lint.
type Found = (String, u32, String);

/// Where nagz and clippy are known to differ, by the tag of the construct that causes it: every other difference
/// fails the test. Each says where the difference is written down.
const KNOWN: &[(&str, &str)] = &[
    ("safety:macro-writes-fn", "Lint::gap: an item (or unsafe code) that a macro writes"),
    ("return:in-closure", "Lint::gap: a `return` that ends a closure"),
    ("unwrap:user-type", "Lint::gap: an `unwrap` that isn't Option's or Result's"),
    ("unwrap:gen-ident", "#42 (2): nagz parses every file as edition 2024, where `gen` is a keyword"),
    ("lib-root-attrs", "#42 (1): the library root's inner attributes are applied to the package's other targets"),
    ("same-priority", "#42 (3): a group and a lint at one priority: cargo applies them by name, backwards"),
    ("cfg-attr-other", "#42 (4): a `cfg_attr` whose condition isn't `test` is not evaluated"),
    ("cfg-attr-test-raises", "#42 (4): a `cfg_attr(test, warn(..))` that turns a lint on is not read"),
    ("loaded-twice", "#42 (5): a file that two modules load is linted under one of them"),
    ("member-tests-dir", "#42 (6): `allow-unwrap-in-tests` and `allow-dbg-in-tests` take a workspace member's `tests/` for test code"),
    ("cfg-off", "#42 (7), the README's known limit: nagz evaluates no `cfg`"),
];

/// What clippy reports in the crate at `root` for the lints nagz ports; an error that isn't a lint's means the
/// generator wrote a crate that doesn't compile.
fn clippy(root: &Path) -> Result<BTreeSet<Found>, String> {
    let out = Command::new("cargo")
        .args(["clippy", "--all-targets", "--message-format=json", "--quiet", "--offline"])
        .current_dir(root)
        // A lint at deny stops cargo from building what depends on the crate that has it, and clippy then says nothing about
        // those targets. Warnings keep every target in the answer; the level isn't compared.
        .env("RUSTFLAGS", "--cap-lints=warn")
        .env_remove("CARGO_TARGET_DIR")
        .env("CARGO_INCREMENTAL", "0")
        .env("CARGO_PROFILE_DEV_DEBUG", "0")
        .output()
        .map_err(|e| format!("cargo clippy didn't start: {e}"))?;
    let (mut found, mut finished, mut errors) = (BTreeSet::new(), false, Vec::new());
    let ported: BTreeSet<&str> = Lint::ALL.iter().map(|l| l.name()).collect();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let Ok(m) = serde_json::from_str::<serde_json::Value>(line) else { continue };
        match m["reason"].as_str() {
            Some("build-finished") => finished = true,
            Some("compiler-message") => {
                let msg = &m["message"];
                let code = msg["code"]["code"].as_str().unwrap_or("");
                let text = msg["message"].as_str().unwrap_or("");
                let level = msg["level"].as_str().unwrap_or("");
                if ported.contains(code) {
                    let spans = msg["spans"].as_array().cloned().unwrap_or_default();
                    if let Some(s) = spans.iter().find(|s| s["is_primary"] == true) {
                        let file = s["file_name"].as_str().unwrap_or("");
                        found.insert((
                            file.to_string(),
                            u32::try_from(s["line_start"].as_u64().unwrap_or(0)).unwrap_or(0),
                            code.to_string(),
                        ));
                    }
                } else if level == "error" && !text.starts_with("aborting due to") && !text.starts_with("could not compile") {
                    // A lint at deny is an error too, with its lint's name as the code.
                    let is_lint = code.starts_with("clippy::") || msg["children"].to_string().contains("#[deny(");
                    if !is_lint {
                        errors.push(msg["rendered"].as_str().unwrap_or(text).to_string());
                    }
                }
            }
            _ => {}
        }
    }
    if !errors.is_empty() || !finished {
        return Err(format!("{}\n{}", errors.join("\n"), String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(found)
}

/// What nagz reports for the crate at `root`.
pub(crate) fn nagz(root: &Path) -> BTreeSet<Found> {
    let report = lint_tree(root, &Config::default(), &mut Cache::default(), 2);
    report
        .findings
        .iter()
        .filter(|(_, f)| f.level > Level::Allow)
        .map(|(path, f)| (path.replace('\\', "/"), f.line, f.lint.name().to_string()))
        .collect()
}

/// The differences with the tags of their lines: `(who has it, finding, tags)`.
fn differences(tree: &Tree, clippy: &BTreeSet<Found>, nagz: &BTreeSet<Found>) -> Vec<(&'static str, Found, Vec<&'static str>)> {
    let only = |who: &'static str, a: &BTreeSet<Found>, b: &BTreeSet<Found>| -> Vec<_> {
        a.difference(b).map(|f| (who, f.clone(), tree.tags_at(&f.0, f.1))).collect()
    };
    let mut all = only("nagz only", nagz, clippy);
    all.extend(only("clippy only", clippy, nagz));
    all
}

fn known(tags: &[&str]) -> Option<&'static str> {
    KNOWN.iter().find(|(tag, _)| tags.contains(tag)).map(|(tag, _)| *tag)
}

fn render(tree: &Tree) -> String {
    let mut out = String::new();
    for (path, text) in tree.contents() {
        out += &format!("--- {path}\n{text}");
    }
    out
}

/// The failure message of a crate where nagz and clippy differ: the differences, then the crate.
fn check(case: &model::Case) -> Result<(), String> {
    let tree = case.write();
    let dir = Scratch::new("clippy");
    dir.write(&tree.contents());
    let toolchain =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("rust-toolchain.toml")).expect("rust-toolchain.toml");
    std::fs::write(dir.0.join("rust-toolchain.toml"), toolchain).expect("a file");
    let theirs = clippy(&dir.0).map_err(|e| format!("GENERATOR ERROR: the crate doesn't compile:\n{e}\n{}", render(&tree)))?;
    let ours = nagz(&dir.0);
    let new: Vec<_> = differences(&tree, &theirs, &ours).into_iter().filter(|(_, _, tags)| known(tags).is_none()).collect();
    if new.is_empty() {
        return Ok(());
    }
    let list: String =
        new.iter().map(|(who, (file, line, lint), tags)| format!("  {who}: {lint} at {file}:{line} ({})\n", tags.join(", "))).collect();
    Err(format!("nagz and clippy differ:\n{list}{}", render(&tree)))
}

#[test]
fn nagz_finds_what_clippy_finds() {
    tuned!(
        property(model::case(2), |_cx, case: model::Case| {
            if let Err(e) = check(&case) {
                panic!("{e}");
            }
        }),
        8,
        1000,
        20_261_220
    )
    .max_shrink_trials(400)
    .check();
}
