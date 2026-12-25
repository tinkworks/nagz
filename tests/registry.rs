//! Every lint is whole: a file in `src/lints/` that the build took, a gap, a fixture that marks it, a line in the scoreboard.
//! These read the directories, so a new lint is checked without being named here.

use nagz::{Config, Level, Lint, lint_source};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

#[expect(dead_code, reason = "the build script's own steps; these tests call its functions")]
#[path = "../build.rs"]
mod build;

fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

/// Every file below `dir`.
fn files(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir).expect("a directory") {
        let path = entry.expect("an entry").path();
        if path.is_dir() {
            found.extend(files(&path));
        } else {
            found.push(path);
        }
    }
    found
}

/// The lines and lints that `text` marks with `//~ lint`, or `#~ lint` in a manifest. `//~^^ lint` marks the line two above.
fn marks(text: &str) -> BTreeSet<(u32, String)> {
    let mark = |(i, line): (usize, &str)| {
        let (_, mark) = line.split_once("//~").or_else(|| line.split_once("#~"))?;
        let name = mark.trim_start_matches('^');
        Some((u32::try_from(i + 1 - (mark.len() - name.len())).ok()?, name.trim().to_string()))
    };
    text.lines().enumerate().filter_map(mark).collect()
}

fn named(all: impl IntoIterator<Item = Lint>) -> BTreeSet<String> {
    all.into_iter().map(|l| l.name().to_string()).collect()
}

/// The ported lints that `seen` doesn't have.
fn missing(seen: &BTreeSet<String>) -> Vec<String> {
    named(Lint::ALL.iter().copied()).difference(seen).cloned().collect()
}

#[test]
fn every_file_of_the_lint_directory_is_a_lint() {
    let of_files: Vec<String> = build::modules(&root().join("src/lints")).expect("only lints").into_iter().map(|(name, _)| name).collect();
    let of_lints: Vec<&str> = Lint::ALL.iter().map(|l| l.name().trim_start_matches("clippy::")).collect();
    assert_eq!(of_files, of_lints, "a lint's file has the lint's name");
    assert_eq!(named(Lint::ALL.iter().copied()).len(), Lint::ALL.len(), "two lints have one name");
    for &lint in Lint::ALL {
        assert_eq!(Lint::from_name(lint.name()), Some(lint));
        assert_eq!(lint.name().starts_with("clippy::"), lint.group() != nagz::Group::RustcAllowed, "{}", lint.name());
    }
}

#[test]
fn every_lint_says_its_gap() {
    let silent: Vec<_> = Lint::ALL.iter().filter(|l| l.gap().trim().is_empty()).map(|l| l.name()).collect();
    assert!(silent.is_empty(), "no `gap` in src/lints/: {silent:?}");
}

#[test]
fn every_lint_has_a_fixture() {
    let texts = files(&root().join("fixtures")).into_iter().map(|f| fs::read_to_string(f).expect("a fixture"));
    let marked = texts.flat_map(|t| marks(&t)).map(|(_, lint)| lint).collect();
    assert_eq!(missing(&marked), [""; 0], "no file of fixtures/ marks these");
}

#[test]
fn every_lint_is_on_the_scoreboard() {
    let mut recorded = BTreeSet::new();
    for file in files(&root().join("scoreboard/fixtures")) {
        let record: serde_json::Value = serde_json::from_slice(&fs::read(&file).expect("a record")).expect("JSON");
        recorded.extend(record.as_object().expect("lints").keys().cloned());
    }
    assert_eq!(missing(&recorded), [""; 0], "run scripts/scoreboard.py fixtures --update");
}

/// Each fixture that is one file, without the crate that the scoreboard puts it in. One that has files or settings beside it
/// needs that crate, and so does a program (`// bin`).
#[test]
fn a_seeded_fixture_s_findings_are_its_marks() {
    let mut checked = 0;
    for file in files(&root().join("fixtures/seeded")) {
        let name = file.file_name().and_then(|n| n.to_str()).expect("a name");
        let Some(stem) = name.strip_suffix(".rs.txt") else { continue };
        let text = fs::read_to_string(&file).expect("a fixture");
        let alone = file.parent() == Some(&root().join("fixtures/seeded"))
            && !file.with_file_name(stem).exists()
            && !file.with_file_name(format!("{stem}.clippy.toml")).exists()
            && !text.starts_with("// bin");
        if !alone {
            continue;
        }
        let marks = marks(&text);
        let mut config = Config::default();
        let of_file: BTreeSet<Lint> = marks.iter().filter_map(|(_, name)| Lint::from_name(name)).collect();
        for &lint in &of_file {
            config.set(lint, Level::Warn);
        }
        let found: BTreeSet<_> = lint_source(&text, &config)
            .into_iter()
            .filter(|f| of_file.contains(&f.lint))
            .map(|f| (f.line, f.lint.name().to_string()))
            .collect();
        assert_eq!(found, marks, "{name}");
        checked += 1;
    }
    assert!(checked > 50, "{checked} fixtures");
}

/// A small tree of the files that [`build::fingerprint`] reads.
fn tree(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("registry").join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("src/lints")).expect("a directory");
    for file in ["Cargo.lock", "Cargo.toml", "build.rs", "src/lib.rs", "src/lints/a.rs"] {
        fs::write(dir.join(file), format!("{file}\n")).expect("a file");
    }
    dir
}

#[test]
fn the_fingerprint_is_of_the_sources() {
    let hash = |dir: &Path| build::fingerprint(dir).expect("a hash");
    assert_eq!(format!("{:032x}", hash(root())), nagz::FINGERPRINT, "the build's is this source's");

    let (one, two) = (tree("one"), tree("two"));
    let same = hash(&one);
    assert_eq!(hash(&two), same, "where it is doesn't matter");
    fs::write(two.join("src/lib.rs"), "src/lib.rs\r\n").expect("a file");
    fs::write(two.join("src/.hidden"), "").expect("a file");
    fs::write(two.join("README.md"), "").expect("a file");
    assert_eq!(hash(&two), same, "nor do line ends, nor what isn't built");

    for file in ["Cargo.lock", "Cargo.toml", "build.rs", "src/lib.rs", "src/lints/a.rs"] {
        let before = fs::read(one.join(file)).expect("a file");
        fs::write(one.join(file), "other").expect("a file");
        assert_ne!(hash(&one), same, "{file}");
        fs::write(one.join(file), before).expect("a file");
    }
    assert_eq!(hash(&one), same);
    fs::rename(one.join("src/lints/a.rs"), one.join("src/lints/b.rs")).expect("a rename");
    assert_ne!(hash(&one), same, "a file's name counts");
    fs::remove_file(two.join("Cargo.lock")).expect("a file");
    assert!(build::fingerprint(&two).is_err(), "no lock, no answer");
    let _ = fs::remove_dir_all(one);
    let _ = fs::remove_dir_all(two);
}

#[test]
fn a_stray_file_in_a_listed_directory_fails_the_build() {
    let dir = tree("stray").join("src/lints");
    fs::create_dir(dir.join("b")).expect("a directory");
    assert!(build::modules(&dir).is_err(), "a directory without mod.rs");
    fs::write(dir.join("b/mod.rs"), "").expect("a file");
    let names: Vec<_> = build::modules(&dir).expect("two modules").into_iter().map(|(name, _)| name).collect();
    assert_eq!(names, ["a", "b"]);
    for stray in ["c.rs.orig", "notes.md", "Upper.rs", "a-b.rs"] {
        fs::write(dir.join(stray), "").expect("a file");
        assert!(build::modules(&dir).is_err(), "{stray}");
        fs::remove_file(dir.join(stray)).expect("a file");
    }
    let _ = fs::remove_dir_all(dir.join("../.."));
}
