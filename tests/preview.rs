//! Which lints a run checks (#136): the proven ones, and those in preview that the codebase or the command line asks for.
//!
//! `todo` and `unwrap_used` stand for the lints in preview. When one of them is proven, another takes its place here.

use nagz::{Cache, Config, Level, Lint, Memory, Report, State, lint_change, lint_files};
use std::path::PathBuf;
use std::process::Command;

const LIB: &str = "pub fn f(o: Option<u8>) -> u8 {\n    todo!();\n    o.unwrap()\n}\n";
const LINTS: &str = "[lints.clippy]\ntodo = \"deny\"\nunwrap_used = \"warn\"\n";

fn tree(manifest: &str, lib: &str) -> Memory {
    let manifest = format!("[package]\nname = \"a\"\nedition = \"2024\"\n{manifest}");
    Memory::new([(PathBuf::from("Cargo.toml"), manifest.into_bytes()), (PathBuf::from("src/lib.rs"), lib.as_bytes().to_vec())])
}

fn run(manifest: &str, lib: &str, config: &Config) -> Report {
    lint_files(&tree(manifest, lib), config, &mut Cache::default(), 1)
}

fn found(report: &Report) -> Vec<&'static str> {
    report.findings.iter().map(|(_, f)| f.lint.name()).collect()
}

fn with(names: &[&str]) -> Config {
    let mut config = Config::default();
    for name in names {
        config.preview(name).expect("a lint");
    }
    config
}

/// How many lints are on in a run that turns none on.
fn proven() -> usize {
    Lint::ALL.iter().filter(|l| l.state() == State::Proven).count()
}

/// The reasons that a run isn't a clean answer, without their paths.
fn reasons(report: &Report) -> String {
    report.unchecked().into_iter().map(|(path, why)| format!("{path}: {why}\n")).collect()
}

#[test]
fn no_level_turns_a_lint_in_preview_on() {
    assert_eq!([Lint::Todo, Lint::UnwrapUsed].map(Lint::state), [State::Preview; 2]);
    let mut config = Config::default();
    config.set_on_command_line("clippy::todo", Level::Deny);
    config.set_on_command_line("clippy::restriction", Level::Forbid);
    config.force_warn.push(Lint::Todo);
    let attributes = format!("#![deny(clippy::todo)]\n#![warn(clippy::all, clippy::unwrap_used)]\n{LIB}");
    assert_eq!(found(&run(LINTS, &attributes, &config)), [] as [&str; 0]);
}

#[test]
fn the_root_s_manifest_turns_one_on_at_its_level() {
    let one = run(&format!("{LINTS}[workspace.metadata.nagz]\npreview = [\"clippy::todo\"]\n"), LIB, &Config::default());
    assert_eq!(one.findings.iter().map(|(_, f)| (f.lint, f.level)).collect::<Vec<_>>(), [(Lint::Todo, Level::Deny)]);
    assert_eq!(one.lints.on, proven() + 1);
    // A root with no `[workspace]` may have it under its package.
    let one = run(&format!("{LINTS}[package.metadata.nagz]\npreview = [\"clippy::todo\"]\n"), LIB, &Config::default());
    assert_eq!(found(&one), ["clippy::todo"]);
    // On isn't above allow: the level is still the manifest's.
    let quiet = run("[lints.clippy]\ntodo = \"allow\"\n[package.metadata.nagz]\npreview = [\"clippy::todo\"]\n", LIB, &Config::default());
    assert_eq!((found(&quiet), quiet.unchecked()), (vec![], vec![]));
    let every = run(&format!("{LINTS}[package.metadata.nagz]\npreview = [\"all\"]\n"), LIB, &Config::default());
    // Those that need types are for a run with `--types`, and this one says that it didn't check them.
    let (typed, here): (Vec<Lint>, Vec<Lint>) = Lint::ALL.iter().partition(|l| l.needs_types());
    assert_eq!((found(&every), every.lints.on), (vec!["clippy::todo", "clippy::unwrap_used"], here.len()));
    assert_eq!((every.lints.untyped.into_iter().collect::<Vec<_>>(), every.lints.by_group.len()), (typed, 0));
}

#[test]
fn a_member_is_checked_as_the_root_says() {
    let member = "[package]\nname = \"m\"\nedition = \"2024\"\n[lints.clippy]\ntodo = \"warn\"\n";
    let files = |root: &str, member: &str| {
        let files = [("Cargo.toml", root), ("m/Cargo.toml", member), ("m/src/lib.rs", LIB)];
        Memory::new(files.map(|(p, t)| (PathBuf::from(p), t.as_bytes().to_vec())))
    };
    let lint = |files: &Memory| lint_files(files, &Config::default(), &mut Cache::default(), 1);
    let root = "[workspace]\nmembers = [\"m\"]\n";
    let on = lint(&files(&format!("{root}[workspace.metadata.nagz]\npreview = [\"clippy::todo\"]\n"), member));
    assert_eq!(found(&on), ["clippy::todo"]);
    let own = lint(&files(root, &format!("{member}[package.metadata.nagz]\npreview = [\"clippy::todo\"]\n")));
    assert_eq!(found(&own), [] as [&str; 0]);
    assert!(own.warnings.iter().any(|(path, why)| path == "m/Cargo.toml" && why.contains("in the root's")), "{:?}", own.warnings);
}

#[test]
fn off_silences_a_lint_and_the_command_line_comes_after_it() {
    let typed: Vec<&str> = Lint::ALL.iter().filter(|l| l.needs_types()).map(|l| l.name()).collect();
    let off = format!("off = {:?}", [vec!["clippy::todo"], typed].concat());
    let manifest = format!("{LINTS}[package.metadata.nagz]\npreview = [\"all\"]\n{off}\n");
    let report = run(&manifest, LIB, &Config::default());
    assert_eq!((found(&report), report.unchecked()), (vec!["clippy::unwrap_used"], vec![]));
    assert!(report.lints.notes().is_empty(), "{:?}", report.lints);
    assert_eq!(found(&run(&manifest, LIB, &with(&["clippy::todo"]))), ["clippy::todo", "clippy::unwrap_used"]);
}

/// Clippy looks for `needless_raw_string_hashes` only where `needless_raw_strings` is allowed, and for `unicode_not_nfc` only where
/// `non_ascii_literal` is. That nagz leaves the first of a pair alone doesn't allow it for clippy, which has only the first here.
#[test]
fn a_lint_that_is_off_still_hides_what_clippy_does_not_find() {
    let lib = "pub const A: &str = r#\"abc\"#;\npub const B: &str = \"e\u{301}\";\n";
    let hiding = ["clippy::needless_raw_strings", "clippy::non_ascii_literal"];
    let hidden = ["clippy::needless_raw_string_hashes", "clippy::unicode_not_nfc"];
    let lints = |level: &str| {
        let line = |name: &&str, level: &str| format!("{} = \"{level}\"\n", &name["clippy::".len()..]);
        let first: String = hiding.iter().map(|n| line(n, level)).collect();
        format!("[lints.clippy]\n{first}{}", hidden.iter().map(|n| line(n, "deny")).collect::<String>())
    };
    assert_eq!(found(&run(&lints("warn"), lib, &with(&["all"]))), hiding);
    assert_eq!(found(&run(&lints("warn"), lib, &with(&hidden))), [] as [&str; 0]);
    let off = format!("{}[package.metadata.nagz]\npreview = [\"all\"]\noff = {hiding:?}\n", lints("warn"));
    assert_eq!(found(&run(&off, lib, &Config::default())), [] as [&str; 0]);
    // Where the first is allowed, clippy does look for the second.
    assert_eq!(found(&run(&lints("allow"), lib, &with(&hidden))), hidden);
}

/// The `#[expect]` may be the crate's, in another file than the string, and in one of its builds alone.
#[test]
fn an_expect_of_the_crate_root_hides_what_clippy_does_not_find() {
    let root = |attr: &str| format!("{attr}\npub mod m;\n");
    let m = "pub const A: &str = r#\"abc\"#;\npub const B: &str = \"e\u{301}\";\n";
    let hidden = ["clippy::needless_raw_string_hashes", "clippy::unicode_not_nfc"];
    let manifest = "[package]\nname = \"a\"\n[lints.clippy]\nneedless_raw_string_hashes = \"warn\"\nunicode_not_nfc = \"warn\"\n";
    let found_with = |attr: &str| {
        let files = [("Cargo.toml", manifest), ("src/lib.rs", &root(attr)), ("src/m.rs", m)];
        let held = files.map(|(path, text)| (PathBuf::from(path), text.as_bytes().to_vec()));
        found(&lint_files(&Memory::new(held), &with(&["all"]), &mut Cache::default(), 1)).into_iter().map(String::from).collect::<Vec<_>>()
    };
    let expect = "expect(clippy::needless_raw_strings, clippy::non_ascii_literal)";
    assert_eq!(found_with(""), hidden);
    assert_eq!(found_with(&format!("#![{expect}]")), [""; 0]);
    assert_eq!(found_with(&format!("#![cfg_attr(test, {expect})]")), hidden);
}

#[test]
fn a_name_that_nagz_does_not_know_is_refused() {
    for (table, said) in [
        ("preview = [\"clippy::todoo\"]", "not a lint nagz ports"),
        ("preview = [\"clippy::pedantic\"]", "is a group"),
        ("preview = [\"clippy::cargo\"]", "is a group"),
        ("preview = \"clippy::todo\"", "no list of names"),
        ("preview = [1]", "no list of names"),
        ("off = [\"all\"]", "no lint of clippy's"),
        ("off = [\"clippy::pedantic\"]", "no lint of clippy's"),
        ("off = [\"warnings\"]", "no lint of clippy's"),
        ("on = []", "no key `on`"),
        ("check-cfg-off = \"yes\"", "neither `true` nor `false`"),
        ("skip = \"src\"", "no list of names"),
        ("skip = [\"../x\"]", "`../x` is not a path from the root"),
        ("skip = [\"src\", \"/x\"]", "`/x` is not a path from the root"),
        ("skip = [\".\"]", "`.` names no file"),
    ] {
        let report = run(&format!("[package.metadata.nagz]\n{table}\n"), LIB, &with(&["clippy::todo"]));
        assert!(reasons(&report).contains(said), "{table}: {}", reasons(&report));
    }
    let twice = "[workspace.metadata.nagz]\n[package.metadata.nagz]\n";
    assert!(reasons(&run(twice, LIB, &with(&["clippy::todo"]))).contains("twice"));
    assert!(reasons(&run("[package.metadata]\nnagz = 1\n", LIB, &with(&["clippy::todo"]))).contains("is no table"));
    for name in ["clippy::todoo", "clippy::pedantic", "todo", "warnings"] {
        assert!(Config::default().preview(name).is_err(), "{name}");
    }
}

#[test]
fn what_is_named_and_not_checked_is_said_and_fails_at_deny() {
    // `large_futures` isn't ported; `unused_variables` is rustc's to check, and a group names no lint.
    let lints = "[lints.rust]\nunused_variables = \"deny\"\n[lints.clippy]\nall = { level = \"deny\", priority = -1 }\ntodo = \"deny\"\nlarge_futures = \"deny\"\nunwrap_used = \"warn\"\ndbg_macro = \"allow\"\n";
    let report = run(lints, LIB, &with(&["clippy::exit"]));
    let why = reasons(&report);
    assert_eq!(report.unchecked().len(), 1, "{why}");
    assert!(why.starts_with("Cargo.toml: ") && why.contains("`clippy::todo` (preview)"), "{why}");
    assert!(why.contains("`clippy::large_futures` (not ported)"), "{why}");
    assert!(!why.contains("unwrap_used") && !why.contains("unused_variables") && !why.contains("dbg_macro"), "{why}");
    let notes = report.lints.notes();
    assert!(notes[0].starts_with("3 of the lints") && notes[0].contains("`clippy::unwrap_used` (preview)"), "{notes:?}");
    assert!(notes[1].contains("more lints that are on for clippy") && report.lints.by_group.contains(&Lint::NeedlessReturn), "{notes:?}");

    // What is at warn is at deny under `-D warnings`.
    let mut strict = with(&["clippy::exit"]);
    strict.deny_warnings = true;
    assert!(reasons(&run(lints, LIB, &strict)).contains("unwrap_used"));

    // So it is with the flag, and the last of two holds (#139).
    let named_at = |last: Level| {
        let mut config = with(&["clippy::exit"]);
        let first = if last == Level::Deny { Level::Allow } else { Level::Deny };
        for level in [first, last] {
            config.set_on_command_line("warnings", level);
        }
        let report = run(lints, LIB, &config);
        assert!(reasons(&report).contains("`clippy::todo` (preview)"), "{last:?}: {}", reasons(&report));
        (reasons(&report).contains("unwrap_used"), report.lints.notes()[0].contains("unwrap_used"))
    };
    assert_eq!([Level::Deny, Level::Warn, Level::Allow].map(named_at), [(true, true), (false, true), (false, false)]);

    // One that the command line names has the level of the flag's `warnings`, not of the workspace's.
    let mut config = with(&["clippy::exit"]);
    config.set_on_command_line("clippy::todo", Level::Warn);
    let denied = "[workspace.lints.rust]\nwarnings = \"deny\"\n";
    assert!(reasons(&run(denied, LIB, &config)).contains("the command line: "));
    config.set_on_command_line("warnings", Level::Warn);
    assert_eq!(run(denied, LIB, &config).unchecked(), []);

    // Leaving the two to clippy, or checking what can be checked, settles it.
    let settled = format!("{lints}[package.metadata.nagz]\npreview = [\"clippy::todo\"]\noff = [\"clippy::large_futures\"]\n");
    assert_eq!(run(&settled, LIB, &Config::default()).unchecked(), []);
}

/// A lint that clippy renamed is the same lint by its old name wherever the run is asked for it or says that it wasn't checked.
#[test]
fn an_old_name_is_the_lint_s_everywhere() {
    let table = |keys: &str| format!("[lints.clippy]\noption_unwrap_used = \"deny\"\n[package.metadata.nagz]\n{keys}\n");
    let checked = |keys: &str, config: &Config| run(&table(keys), LIB, config);

    // At deny and not checked: no pass, and it is named.
    let not_checked = checked("preview = [\"clippy::todo\"]", &Config::default());
    assert!(reasons(&not_checked).contains("`clippy::unwrap_used` (preview)"), "{}", reasons(&not_checked));
    // So is one that nagz doesn't port.
    let manifest = "[lints.clippy]\nidentity_conversion = \"deny\"\n[package.metadata.nagz]\npreview = [\"clippy::todo\"]\n";
    let not_ported = run(manifest, LIB, &Config::default());
    assert!(reasons(&not_ported).contains("`clippy::useless_conversion` (not ported)"), "{}", reasons(&not_ported));

    // `off` takes it, and it is off by its new name.
    for off in ["clippy::option_unwrap_used", "clippy::unwrap_used", "clippy::result_unwrap_used"] {
        let report = checked(&format!("preview = [\"all\"]\noff = [\"{off}\"]"), &Config::default());
        assert_eq!((report.unchecked(), found(&report)), (vec![], vec![]), "{off}");
    }
    // `preview` and `--preview` turn it on.
    let by_table = checked("preview = [\"clippy::option_unwrap_used\"]", &Config::default());
    let by_flag = checked("", &with(&["clippy::result_unwrap_used"]));
    for report in [by_table, by_flag] {
        assert_eq!((report.unchecked(), found(&report)), (vec![], vec!["clippy::unwrap_used"]));
    }
    // A group is still none.
    assert!(Config::default().preview("clippy::pedantic").is_err_and(|why| why.contains("is a group")));
}

#[test]
fn a_run_with_no_lint_on_is_no_clean_answer() {
    let report = run("", "pub fn f() {}\n", &Config::default());
    assert_eq!(report.lints.on, proven());
    assert_eq!(report.unchecked().is_empty(), proven() > 0, "{}", reasons(&report));
    assert_eq!(run("", "pub fn f() {}\n", &with(&["clippy::todo"])).unchecked(), []);
}

/// The lints that are on are part of a file's key: an answer from before a lint was turned on isn't used after.
#[test]
fn the_cache_knows_which_lints_were_on() {
    let mut cache = Cache::default();
    let lint = |table: &str, cache: &mut Cache| {
        let report = lint_files(&tree(&format!("{LINTS}[package.metadata.nagz]\n{table}\n"), LIB), &Config::default(), cache, 1);
        (report.hits, found(&report).len())
    };
    assert_eq!(lint("preview = [\"clippy::todo\"]", &mut cache), (0, 1));
    assert_eq!(lint("preview = [\"all\"]", &mut cache), (0, 2));
    assert_eq!(lint("preview = [\"all\"]", &mut cache), (1, 2));
    assert_eq!(lint("preview = [\"clippy::todo\"]", &mut cache), (1, 1));
}

/// So is whether code that is off is checked.
#[test]
fn the_cache_knows_whether_code_that_is_off_was_checked() {
    let mut cache = Cache::default();
    let lint = |table: &str, cache: &mut Cache| {
        let manifest = format!("{LINTS}[package.metadata.nagz]\n{table}\n");
        let report = lint_files(&tree(&manifest, &format!("#[cfg(any())]\n{LIB}")), &with(&["clippy::todo"]), cache, 1);
        (report.hits, found(&report).len())
    };
    assert_eq!(lint("", &mut cache), (0, 0));
    assert_eq!(lint("check-cfg-off = true", &mut cache), (0, 1));
    assert_eq!(lint("", &mut cache), (1, 0));
}

/// With no table and no option, a proven lint is checked at the level that clippy has it at, until `off` leaves it to clippy.
#[test]
fn a_proven_lint_is_checked_by_default() {
    let lib = "#[cfg(all())]\npub fn a() {}\n#[cfg_attr(feature = \"cargo-clippy\", allow(dead_code))]\npub fn b() {}\n\
               #[cfg_attr(clippy, allow(clippy::todo))]\npub fn c() {}\n";
    let all = ["clippy::non_minimal_cfg", "clippy::deprecated_clippy_cfg_attr", "clippy::unnecessary_clippy_cfg"];
    let report = run("", lib, &Config::default());
    assert_eq!((found(&report), report.findings.iter().all(|(_, f)| f.level == Level::Warn)), (all.to_vec(), true));
    assert_eq!(found(&run("[lints.clippy]\nnon_minimal_cfg = \"allow\"\n", lib, &Config::default())), all[1..]);
    assert_eq!(found(&run("[package.metadata.nagz]\noff = [\"clippy::non_minimal_cfg\"]\n", lib, &Config::default())), all[1..]);
}

/// A change that turns a lint on adds every finding of it, as one that raises a level does.
#[test]
fn a_change_that_turns_a_lint_on_adds_its_findings() {
    let table = "[package.metadata.nagz]\npreview = [\"clippy::todo\"]\n";
    let (before, after) = (tree(LINTS, LIB), tree(&format!("{LINTS}{table}off = [\"clippy::unwrap_used\"]\n"), LIB));
    let change = lint_change(&before, &after, &[PathBuf::from("Cargo.toml")], &Config::default(), &mut Cache::default(), 1);
    assert_eq!(change.added.iter().map(|a| a.at.finding.lint).collect::<Vec<_>>(), [Lint::Todo]);
    assert_eq!((change.unchecked, change.unchecked_base), (vec![], vec![]));
    assert_eq!(change.lints.on, proven() + 1);
}

#[test]
fn the_binary_says_it_and_exits_4() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("nagz-test-preview-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("src")).expect("a directory");
    // Nearer than nagz's own.
    std::fs::write(dir.join("clippy.toml"), "").expect("a file");
    std::fs::write(dir.join("Cargo.toml"), format!("[package]\nname = \"a\"\n{LINTS}")).expect("a file");
    std::fs::write(dir.join("src/lib.rs"), "pub fn f() {}\n").expect("a file");
    let run = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_nagz")).arg(&dir).args(args).env_remove("CLIPPY_CONF_DIR").output().expect("nagz runs");
        (out.status.code(), String::from_utf8_lossy(&out.stderr).into_owned())
    };
    let results = [
        run(&["--preview", "clippy::exit"]),
        run(&["--preview", "clippy::todo"]),
        run(&["--preview", "clippy::todo", "-D", "warnings"]),
        run(&["--preview", "clippy::todo", "--preview", "clippy::unwrap_used", "-D", "warnings"]),
        run(&["--preview", "all"]),
        run(&["--preview", "clippy::exit", "-A", "clippy::todo"]),
        run(&["--preview", "clippy::todoo"]),
        run(&["--preview"]),
        run(&["--preview", "all", "--doc-links"]),
    ];
    std::fs::remove_dir_all(&dir).expect("the directory");
    let codes: Vec<_> = results.iter().map(|(code, _)| code.expect("an exit code")).collect();
    assert_eq!(codes, [4, 0, 4, 0, 0, 0, 2, 2, 2], "{results:#?}");
    assert!(
        results[0].1.contains("error: Cargo.toml wasn't checked: it has these lints at deny, and nagz didn't check them: `clippy::todo`")
    );
    assert!(results[1].1.contains("note: 1 of the lints that this run names weren't checked: `clippy::unwrap_used` (preview)"));
    assert!(results[1].1.contains(&format!(" lints={} ", proven() + 1)));
}
