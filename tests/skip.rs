//! `--skip`: what it leaves out, and what it doesn't because clippy lints it (#98).

use nagz::{Cache, Config, Memory, Report, lint_change, lint_files};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};

const UNWRAP: &str = "pub fn f(o: Option<u8>) -> u8 { o.unwrap() }\n";
const PACKAGE: &str = "[package]\nname = \"p\"\nedition = \"2024\"\n[lints.clippy]\nunwrap_used = \"warn\"\n";

fn memory(files: &[(&str, &str)]) -> Memory {
    Memory::new(files.iter().map(|(p, t)| (PathBuf::from(p), t.as_bytes().to_vec())))
}

fn skipping(skip: &[&str]) -> Config {
    let mut config = Config::with_every_preview();
    config.skip = skip.iter().map(PathBuf::from).collect();
    config
}

fn lint(files: &[(&str, &str)], skip: &[&str], cache: &mut Cache) -> Report {
    lint_files(&memory(files), &skipping(skip), cache, 1)
}

/// The files with a finding.
fn found(report: &Report) -> Vec<&str> {
    let mut paths: Vec<&str> = report.findings.iter().map(|(path, _)| path.as_str()).collect();
    paths.dedup();
    paths
}

/// Clippy lints what a target, a `mod` or a `#[path]` of a member loads, so a skip never hides that.
#[test]
fn a_file_that_a_crate_loads_is_linted_wherever_it_is() {
    let files = [
        ("Cargo.toml", &*format!("{PACKAGE}[[bench]]\nname = \"b\"\npath = \"bench/target.rs\"\n")),
        ("src/lib.rs", "#[path = \"../bench/by_path.rs\"]\nmod p;\nmacros! { #[path = \"../bench/by_macro.rs\"] mod m; }\n"),
        ("bench/target.rs", &format!("mod below;\n{UNWRAP}")),
        ("bench/below.rs", UNWRAP),
        ("bench/by_path.rs", UNWRAP),
        ("bench/by_macro.rs", UNWRAP),
        ("bench/alone.rs", UNWRAP),
        ("bench/deep/er.rs", UNWRAP),
        ("bench2/alone.rs", UNWRAP),
        ("other.rs", UNWRAP),
    ];
    let loaded = ["bench/below.rs", "bench/by_macro.rs", "bench/by_path.rs", "bench/target.rs"];
    let report = lint(&files, &["bench"], &mut Cache::default());
    assert_eq!(found(&report), [&loaded[..], &["bench2/alone.rs", "other.rs"]].concat());
    assert_eq!((report.skips[0].left_out, report.skips[0].linted, report.skips[0].there), (2, 4, true));
    // One file, and one path in another.
    let report = lint(&files, &["bench", "bench/deep", "other.rs", "bench/alone"], &mut Cache::default());
    assert_eq!(found(&report), [&loaded[..], &["bench2/alone.rs"]].concat());
    let counts: Vec<_> = report.skips.iter().map(|s| (s.left_out, s.linted, s.there)).collect();
    assert_eq!(counts, [(2, 4, true), (1, 0, true), (1, 0, true), (0, 0, false)]);
}

/// `cargo clippy --workspace` checks no package that isn't a member, such as a test's fixture: its lints that need the crate
/// are left out too, and what it lacks is no error.
#[test]
fn a_package_that_is_no_member_is_left_out() {
    let fixture = "#[path = \"twice.rs\"]\nmod one;\n#[path = \"twice.rs\"]\nmod two;\nmod gone;\npub unsafe fn u() {}\n";
    let mut files = vec![
        ("Cargo.toml", PACKAGE),
        ("src/lib.rs", UNWRAP),
        ("tests/fixtures/x/Cargo.toml", PACKAGE),
        ("tests/fixtures/x/src/lib.rs", fixture),
        ("tests/fixtures/x/src/twice.rs", UNWRAP),
    ];
    let all = lint(&files, &[], &mut Cache::default());
    let lints: Vec<&str> = all.findings.iter().map(|(_, f)| f.lint.name()).collect();
    for lint in ["clippy::missing_safety_doc", "clippy::duplicate_mod"] {
        assert!(lints.contains(&lint), "{lints:?}");
    }
    assert_eq!(all.unchecked().len(), 1, "its `mod gone;` has no file");
    let report = lint(&files, &["tests/fixtures"], &mut Cache::default());
    assert_eq!((found(&report), report.unchecked()), (vec!["src/lib.rs"], vec![]));
    // As a member it is linted.
    let root = format!("{PACKAGE}[workspace]\nmembers = [\"tests/fixtures/x\"]\n");
    files[0].1 = &root;
    let (all, report) = (lint(&files, &[], &mut Cache::default()), lint(&files, &["tests/fixtures"], &mut Cache::default()));
    assert_eq!((&report.findings, report.unchecked()), (&all.findings, all.unchecked()));
    assert!(found(&all).len() > 1);
}

/// A crate has the file, and nagz didn't follow it so deep: that stays an error.
#[test]
fn a_file_below_too_many_modules_is_not_taken_for_one_that_no_crate_loads() {
    let path = |depth: usize| format!("src/{}.rs", vec!["m"; depth].join("/"));
    for below in ["mod m;\n", "x! { mod m; }\n"] {
        let mut files = vec![("Cargo.toml".to_string(), PACKAGE), ("src/lib.rs".to_string(), below)];
        files.extend((1..70).map(|i| (path(i), below)));
        files.push((path(70), UNWRAP));
        let files: Vec<(&str, &str)> = files.iter().map(|(p, t)| (p.as_str(), *t)).collect();
        let all = lint(&files, &[], &mut Cache::default());
        let report = lint(&files, &["src/m"], &mut Cache::default());
        assert_eq!((report.unchecked().len(), report.unchecked()), (1, all.unchecked()), "{below}");
    }
}

/// A member and a package that is none may both load a file, each by a `mod` or by one in a macro's tokens: only what the member
/// does counts.
#[test]
fn only_what_a_member_loads_is_kept_by_a_mod_or_in_a_macro() {
    let ways = |path: &str| [format!("#[path = \"{path}\"]\nmod s;\n"), format!("x! {{ #[path = \"{path}\"] mod s; }}\n")];
    let members = ways("../fx/src/s.rs");
    for fixture in ways("s.rs") {
        let mut files = vec![
            ("Cargo.toml", PACKAGE),
            ("src/lib.rs", ""),
            ("fx/Cargo.toml", PACKAGE),
            ("fx/src/lib.rs", &*fixture),
            ("fx/src/s.rs", "mod below;\npub fn g() -> u8 {\n    return 1;\n}\n"),
            ("fx/src/below.rs", UNWRAP),
            ("fx/src/s/below.rs", UNWRAP),
        ];
        let report = lint(&files, &["fx"], &mut Cache::default());
        assert_eq!((found(&report), report.skips[0].left_out), (vec![], 4), "{fixture}");
        for member in &members {
            files[1].1 = member;
            let report = lint(&files, &["fx"], &mut Cache::default());
            assert!(found(&report).contains(&"fx/src/s.rs") && found(&report).contains(&"fx/src/below.rs"), "{member}{fixture}");
            assert_eq!(report.skips[0].left_out, 2, "{member}{fixture}: its own root and what nobody loads");
        }
    }
}

/// What a file that is left out loads from outside of the tree is as little of an error as what it lacks in it.
#[test]
fn a_package_that_is_left_out_may_lead_out_of_the_tree() {
    let out = "#[path = \"../../../out.rs\"]\nmod z;\n";
    let given = "#[cfg_attr(unix, path = \"../../../out.rs\")]\nmod z;\n";
    for text in [out, given] {
        let mut files =
            vec![("Cargo.toml", PACKAGE), ("src/lib.rs", ""), ("fx/Cargo.toml", PACKAGE), ("fx/src/lib.rs", text), ("fx/src/z.rs", "")];
        assert_eq!(lint(&files, &[], &mut Cache::default()).outside, ["../out.rs"], "{text}");
        assert_eq!(lint(&files, &["fx"], &mut Cache::default()).unchecked(), [], "{text}");
        // A member that has the same file is told.
        files[1].1 = "#[path = \"../../out.rs\"]\nmod z;\n";
        assert_eq!(lint(&files, &["fx"], &mut Cache::default()).outside, ["../out.rs"], "{text}");
    }
}

/// A `tests` that is a link out of the tree is an error in a member, and not in a package that is left out.
#[test]
fn a_target_directory_that_leads_out_of_the_tree_is_an_error_in_a_member_alone() {
    let member = format!("{PACKAGE}[workspace]\nmembers = [\"fx\"]\n");
    for (root, outside) in [(PACKAGE, &[][..]), (&member, &["fx/tests"])] {
        let files = [("Cargo.toml", root), ("src/lib.rs", ""), ("fx/Cargo.toml", PACKAGE), ("fx/src/lib.rs", "")];
        let bytes = files.iter().map(|(p, t)| (PathBuf::from(p), t.as_bytes().to_vec()));
        let memory = Memory::with_links(bytes, [(PathBuf::from("fx/tests"), PathBuf::from("/out/t"))]);
        assert_eq!(lint_files(&memory, &skipping(&[]), &mut Cache::default(), 1).outside, ["fx/tests"], "{root}");
        assert_eq!(lint_files(&memory, &skipping(&["fx"]), &mut Cache::default(), 1).outside, outside, "{root}");
    }
}

/// A run with a skip and one without may take turns with one cache.
#[test]
fn a_skip_is_in_no_cache_key() {
    let package = "[package]\nname = \"p\"\n[lints]\nworkspace = true\n[workspace.lints.clippy]\nunwrap_used = \"warn\"\n";
    let files = [("Cargo.toml", package), ("src/lib.rs", UNWRAP), ("bench/a.rs", UNWRAP)];
    let mut cache = Cache::default();
    assert_eq!(found(&lint(&files, &["bench"], &mut cache)), ["src/lib.rs"]);
    let all = lint(&files, &[], &mut cache);
    assert_eq!((found(&all), all.hits), (vec!["bench/a.rs", "src/lib.rs"], 1));
    let again = lint(&files, &["bench"], &mut cache);
    assert_eq!((found(&again), again.hits, again.files), (vec!["src/lib.rs"], 1, 1));
}

/// The package that loads the changed file has no changed file itself, so `--base` has to look for it.
#[test]
fn base_lints_a_skipped_file_that_a_crate_of_another_package_loads() {
    let root = "[workspace]\nmembers = [\"a\", \"b\"]\n";
    let base = [
        ("Cargo.toml", root),
        ("a/Cargo.toml", PACKAGE),
        ("a/src/lib.rs", ""),
        ("b/Cargo.toml", PACKAGE),
        ("b/src/lib.rs", "#[path = \"../../a/bench/x.rs\"]\nmod x;\n"),
        ("a/bench/x.rs", ""),
        ("a/bench/y.rs", ""),
    ];
    let mut head = base;
    (head[5].1, head[6].1) = (UNWRAP, UNWRAP);
    let changed = ["a/bench/x.rs", "a/bench/y.rs"].map(PathBuf::from);
    let change = lint_change(&memory(&base), &memory(&head), &changed, &skipping(&["a/bench"]), &mut Cache::default(), 1);
    let added: Vec<&str> = change.added.iter().map(|a| a.at.path.as_str()).collect();
    assert_eq!(added, ["a/bench/x.rs"]);
}

/// A directory under `CARGO_TARGET_TMPDIR`, removed on drop.
struct Dir(PathBuf);

impl Dir {
    fn new(files: &[(&str, &str)]) -> Dir {
        static N: AtomicU32 = AtomicU32::new(0);
        let name = format!("nagz-test-skip-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed));
        let dir = Dir(Path::new(env!("CARGO_TARGET_TMPDIR")).join(name));
        std::fs::create_dir_all(&dir.0).expect("a directory");
        for (rel, text) in files {
            dir.write(rel, text.as_bytes());
        }
        dir
    }

    fn write(&self, rel: &str, bytes: &[u8]) {
        let path = self.0.join(rel);
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("a directory");
        std::fs::write(path, bytes).expect("a file");
    }

    fn git(&self, args: &[&str]) {
        let who = ["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"];
        let out = Command::new("git").arg("-C").arg(&self.0).args(who).args(args).output().expect("git runs");
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    }

    /// The exit code, what is found where and stderr.
    fn nagz(&self, args: &[&str]) -> (Option<i32>, Vec<String>, String) {
        let every: &[&str] = if args.contains(&"--doc-links") { &[] } else { &["--preview", "all"] };
        let Output { status, stdout, stderr } =
            Command::new(env!("CARGO_BIN_EXE_nagz")).arg(&self.0).args(every).args(args).output().expect("nagz runs");
        let stdout = String::from_utf8_lossy(&stdout).into_owned();
        let places = stdout.lines().filter_map(|l| l.trim().strip_prefix("--> ")).map(str::to_string).collect();
        (status.code(), places, String::from_utf8_lossy(&stderr).into_owned())
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn the_command_line_says_what_it_left_out_and_refuses_what_leaves_out_nothing() {
    let d = Dir::new(&[("Cargo.toml", PACKAGE), ("src/lib.rs", ""), ("bench/a.rs", UNWRAP)]);
    d.write("bench/latin.rs", b"// \xe9\n");
    assert_eq!(d.nagz(&["-D", "warnings"]).0, Some(1));
    for path in ["bench", "bench/", "./bench"] {
        let (code, places, stderr) = d.nagz(&["-D", "warnings", "--skip", path]);
        assert_eq!((code, places.len()), (Some(0), 0), "{path}: {stderr}");
        assert!(stderr.starts_with("note: --skip bench: 2 files left out\nfiles=1 "), "{path}: {stderr}");
    }
    let (code, _, stderr) = d.nagz(&["--skip", "src"]);
    assert!(code == Some(0) && stderr.contains("note: --skip src: 0 files left out, and 1 linted, which a crate loads"), "{stderr}");
    let absolute = d.0.join("bench");
    let wrong = ["bnch", "Cargo.toml", "", ".", "src/../bench", "../x", absolute.to_str().expect("UTF-8")];
    for path in wrong {
        // A good one beside it doesn't help.
        let (code, places, stderr) = d.nagz(&["--skip", "bench/a.rs", "--skip", path]);
        assert_eq!((code, places.len()), (Some(2), 0), "{path:?}: {stderr}");
        assert!(stderr.contains("nagz: --skip"), "{path:?}: {stderr}");
    }
    assert_eq!(d.nagz(&["--skip"]).0, Some(2));
    let (code, _, stderr) = d.nagz(&["--doc-links", "--skip", "bench"]);
    assert!(code == Some(2) && stderr.contains("it takes no"), "{stderr}");
}

/// Nothing left to lint is no pass.
#[test]
fn a_skip_of_every_file_is_a_bad_argument() {
    let d = Dir::new(&[("bench/a.rs", UNWRAP)]);
    let (code, _, stderr) = d.nagz(&["--skip", "bench"]);
    assert!(code == Some(2) && stderr.contains("no Rust file to check"), "{stderr}");
    // That no lint is on either (#136) doesn't change it.
    let out = Command::new(env!("CARGO_BIN_EXE_nagz")).arg(&d.0).args(["--skip", "bench"]).output().expect("nagz runs");
    assert_eq!(out.status.code(), Some(2), "{}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn base_leaves_the_same_files_out() {
    let d = Dir::new(&[("Cargo.toml", PACKAGE), ("src/lib.rs", ""), ("bench/a.rs", ""), ("old/b.rs", "")]);
    d.git(&["init", "-q", "-b", "main"]);
    d.git(&["add", "-A"]);
    d.git(&["commit", "-q", "-m", "base"]);
    d.write("bench/a.rs", UNWRAP.as_bytes());
    std::fs::remove_dir_all(d.0.join("old")).expect("removed");
    let base = ["-D", "warnings", "--base", "main"];
    assert_eq!(d.nagz(&base).1, ["bench/a.rs:1:33"]);
    // A path that only the base has is one: the change that deletes it doesn't fail for it.
    let (code, places, stderr) = d.nagz(&[&base[..], &["--skip", "bench", "--skip", "old"]].concat());
    assert_eq!((code, places.len()), (Some(0), 0), "{stderr}");
    assert!(stderr.contains("note: --skip bench: 1 files left out\n"), "{stderr}");
    assert_eq!(d.nagz(&[&base[..], &["--skip", "bnch"]].concat()).0, Some(2));
    // Once a crate loads the file, its finding is the change's, though the file is skipped.
    d.write("src/lib.rs", b"#[path = \"../bench/a.rs\"]\nmod a;\n");
    let (code, places, stderr) = d.nagz(&[&base[..], &["--skip", "bench"]].concat());
    assert_eq!((code, places), (Some(1), vec!["bench/a.rs:1:33".to_string()]), "{stderr}");
}

/// [`PACKAGE`] with `skip` in its nagz table.
fn package_skipping(skip: &str) -> String {
    format!("{PACKAGE}[package.metadata.nagz]\nskip = [{skip}]\n")
}

/// mek gives nagz no options (#44), so a repository says in its manifest what to leave out.
#[test]
fn the_root_s_table_leaves_files_out_as_the_option_does() {
    let manifest = package_skipping("\"bench\", \"./old/\"");
    let files = [
        ("Cargo.toml", &*manifest),
        ("src/lib.rs", "#[path = \"../bench/loaded.rs\"]\nmod p;\n"),
        ("bench/loaded.rs", UNWRAP),
        ("bench/alone.rs", UNWRAP),
        ("old/x.rs", UNWRAP),
        ("other.rs", UNWRAP),
    ];
    let of = |report: &Report| -> Vec<_> {
        report.skips.iter().map(|s| (s.path.to_str().expect("UTF-8").to_string(), s.by_table, s.left_out, s.linted)).collect()
    };
    let report = lint(&files, &[], &mut Cache::default());
    assert_eq!((found(&report), report.unchecked()), (vec!["bench/loaded.rs", "other.rs"], vec![]));
    assert_eq!(of(&report), [("bench".into(), true, 1, 1), ("old".into(), true, 1, 0)]);
    // The caller's are more of them, and one that both have is the caller's.
    let report = lint(&files, &["other.rs", "old"], &mut Cache::default());
    assert_eq!(found(&report), ["bench/loaded.rs"]);
    assert_eq!(of(&report), [("other.rs".into(), false, 1, 0), ("old".into(), false, 1, 0), ("bench".into(), true, 1, 1)]);
}

/// A caller that only asks whether the answer is whole, as mek does, isn't told that all is well.
#[test]
fn a_path_of_the_table_without_a_rust_file_is_an_error() {
    let manifest = package_skipping("\"bnch\", \"bench\"");
    let files = [("Cargo.toml", &*manifest), ("src/lib.rs", ""), ("bench/a.rs", UNWRAP)];
    let report = lint(&files, &[], &mut Cache::default());
    let why = report.unchecked();
    assert!(why.len() == 1 && why[0].0 == "Cargo.toml" && why[0].1.contains("names bnch"), "{why:?}");
    let d = Dir::new(&files);
    let (code, places, stderr) = d.nagz(&["-D", "warnings"]);
    assert_eq!((code, places.len()), (Some(4), 0), "{stderr}");
    assert!(stderr.contains("note: `skip` in Cargo.toml, bench: 1 files left out\n"), "{stderr}");
    assert!(stderr.contains("error: Cargo.toml wasn't checked: `skip` in nagz's table names bnch"), "{stderr}");
    d.write("Cargo.toml", package_skipping("\"bench\"").as_bytes());
    assert_eq!(d.nagz(&["-D", "warnings"]).0, Some(0));
}

/// Each side of a change has its own table.
#[test]
fn a_change_that_edits_the_table_adds_what_it_no_longer_leaves_out() {
    let [none, bench, both] = ["", "\"bench\"", "\"old\", \"bench\""].map(package_skipping);
    let tree = |manifest: &str, old: &str| memory(&[("Cargo.toml", manifest), ("src/lib.rs", ""), ("bench/a.rs", UNWRAP), (old, UNWRAP)]);
    let change = |base: &Memory, head: &Memory, config: &Config| {
        let changed = ["Cargo.toml", "old/a.rs", "src/new.rs"].map(PathBuf::from);
        let change = lint_change(base, head, &changed, config, &mut Cache::default(), 1);
        let added: Vec<String> = change.added.iter().map(|a| a.at.path.clone()).collect();
        (added, change.unchecked.len(), change.unchecked_base.len())
    };
    let every = skipping(&[]);
    assert_eq!(change(&tree(&none, "old/a.rs"), &tree(&both, "old/a.rs"), &every), (vec![], 0, 0));
    let added = vec!["bench/a.rs".to_string(), "old/a.rs".to_string()];
    assert_eq!(change(&tree(&both, "old/a.rs"), &tree(&none, "old/a.rs"), &every), (added, 0, 0));
    // The base has no file for one of its paths: the head, where that is put right, isn't at fault.
    let moved = vec!["src/new.rs".to_string()];
    assert_eq!(change(&tree(&both, "src/new.rs"), &tree(&bench, "src/new.rs"), &every), (vec![], 0, 0));
    // The change deletes the last file there, and leaves the path in its table; the caller's own path may be the base's.
    assert_eq!(change(&tree(&both, "old/a.rs"), &tree(&both, "src/new.rs"), &every), (moved.clone(), 1, 0));
    assert_eq!(change(&tree(&bench, "old/a.rs"), &tree(&bench, "src/new.rs"), &skipping(&["old"])), (moved, 0, 0));
}
