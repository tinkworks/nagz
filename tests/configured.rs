//! The built binary with cargo's flags (#105): what they compile, what they refuse, and several configurations in one run. The property
//! test `tests/props/configured.rs` compares the same with real clippy.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

/// A directory under `CARGO_TARGET_TMPDIR`, removed on drop.
struct Dir(PathBuf);

impl Dir {
    fn new(files: &[(&str, &str)]) -> Dir {
        static N: AtomicU32 = AtomicU32::new(0);
        let name = format!("nagz-test-configured-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed));
        let dir = Dir(Path::new(env!("CARGO_TARGET_TMPDIR")).join(name));
        for (path, text) in files.iter().chain(&[("clippy.toml", "")]) {
            let path = dir.0.join(path);
            std::fs::create_dir_all(path.parent().expect("a parent")).expect("a directory");
            std::fs::write(path, text).expect("a file");
        }
        dir
    }

    /// The findings as `file:line`, with the names of their configurations if there are any, then the exit code and stderr.
    fn run(&self, args: &str) -> (Vec<String>, Option<i32>, String) {
        self.run_with(args, &[])
    }

    fn run_with(&self, args: &str, vars: &[(&str, &str)]) -> (Vec<String>, Option<i32>, String) {
        let out = Command::new(env!("CARGO_BIN_EXE_nagz"))
            .arg(&self.0)
            .args(["--preview", "all", "--message-format", "short"])
            .args(args.split_whitespace())
            .env_remove("CLIPPY_CONF_DIR")
            .env_remove("RUSTFLAGS")
            .env_remove("CARGO_ENCODED_RUSTFLAGS")
            .env_remove("CARGO_BUILD_RUSTFLAGS")
            .env_remove("CARGO_BUILD_TARGET")
            .env_remove("RUSTC_WRAPPER")
            .env("CARGO_HOME", self.0.join("no-home"))
            .envs(vars.iter().copied())
            .output()
            .expect("nagz runs");
        let found = String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(|line| {
                let mut parts = line.splitn(4, ':');
                let place = [parts.next(), parts.next()].map(Option::unwrap_or_default).join(":");
                place + line.rfind(" (in ").map_or("", |at| &line[at..])
            })
            .collect();
        (found, out.status.code(), String::from_utf8_lossy(&out.stderr).into_owned())
    }

    fn found(&self, args: &str) -> Vec<String> {
        let (found, code, stderr) = self.run(args);
        assert_eq!(code, Some(0), "{args}: {stderr}");
        found
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const LINTS: &str = "[lints.clippy]\nunwrap_used = \"warn\"\n";

/// A line with a finding under each of `cfgs`.
fn under(cfgs: &[&str]) -> String {
    cfgs.iter().map(|cfg| format!("#[cfg({cfg})] pub fn f(o: Option<u8>) -> u8 {{ o.unwrap() }}\n")).collect()
}

fn package(more: &str) -> String {
    format!("[package]\nname = \"a\"\nversion = \"0.0.0\"\nedition = \"2021\"\n{more}{LINTS}")
}

#[test]
fn a_target_s_code_is_linted_and_no_other_s() {
    let code = under(&["windows", "target_arch = \"wasm32\"", "target_env = \"gnu\"", "not(windows)", "target_pointer_width = \"32\""]);
    let dir = Dir::new(&[
        ("Cargo.toml", &package("")),
        ("src/lib.rs", &(code + "#[cfg(windows)]\nmod w;\n#[cfg(not(windows))]\nmod gone;\n")),
        ("src/w.rs", &under(&["not(miri)"])),
        ("src/gone.rs", ""),
    ]);
    assert_eq!(dir.found("--target x86_64-pc-windows-gnu"), ["src/lib.rs:1", "src/lib.rs:3", "src/w.rs:1"]);
    let wasm = ["src/lib.rs:2", "src/lib.rs:4", "src/lib.rs:5"];
    assert_eq!(dir.found("--target=wasm32-unknown-unknown"), wasm);
    // As cargo reads it where no flag says one: the environment before the configuration.
    std::fs::create_dir_all(dir.0.join(".cargo")).expect("a directory");
    std::fs::write(dir.0.join(".cargo/config.toml"), "[build]\ntarget = \"wasm32-unknown-unknown\"\n").expect("a file");
    assert_eq!(dir.found("--lib"), wasm);
    let (found, ..) = dir.run_with("--lib", &[("CARGO_BUILD_TARGET", "x86_64-pc-windows-gnu")]);
    assert_eq!(found, ["src/lib.rs:1", "src/lib.rs:3", "src/w.rs:1"]);
    // Two targets are one run.
    let both = "--target x86_64-pc-windows-gnu --target wasm32-unknown-unknown";
    assert_eq!(dir.found(both), ["src/lib.rs:1", "src/lib.rs:2", "src/lib.rs:3", "src/lib.rs:4", "src/lib.rs:5", "src/w.rs:1"]);
}

/// Each as `cargo check` 1.100.1 has it, or an error (2026-12-25).
#[test]
fn a_target_that_the_configuration_may_name_elsewhere_is_an_error() {
    let of = |config: &str, home: &str| {
        Dir::new(&[
            ("Cargo.toml", &package("")),
            ("src/lib.rs", &under(&["windows", "target_family = \"wasm\"", "unix"])),
            (".cargo/config.toml", config),
            ("no-home/config.toml", home),
        ])
    };
    let include = "include = [\"more.toml\"]\n";
    let (one, list) = ("[build]\ntarget = \"wasm32-unknown-unknown\"\n", "[build]\ntarget = [\"wasm32-unknown-unknown\"]\n");
    let windows = "[build]\ntarget = [\"x86_64-pc-windows-gnu\"]\n";
    let with = |text: &str| format!("{include}{text}");
    // A list is joined with the one that the other file has.
    for (config, home) in [(include, ""), (include, one), ("", include), (&with(list), ""), (list, include), ("target = [", "")] {
        let dir = of(config, home);
        let (found, code, stderr) = dir.run("--lib");
        assert_eq!((found.len(), code), (0, Some(2)), "{config}{home}: {stderr}");
        assert!(stderr.contains("which target cargo builds for isn't known"), "{config}{home}: {stderr}");
        let named = dir.run("--lib --target x86_64-pc-windows-gnu").0;
        assert_eq!(named, ["src/lib.rs:1"], "{config}{home}");
        // The list that it may name would be joined with the variable's.
        assert_eq!(dir.run_with("--lib", &[("CARGO_BUILD_TARGET", "wasm32-unknown-unknown")]).1, Some(2), "{config}{home}");
    }
    // What a file names itself goes first, and one target ends the search.
    assert_eq!(of(&with(one), "").found("--lib"), ["src/lib.rs:2"]);
    assert_eq!(of(one, include).found("--lib"), ["src/lib.rs:2"]);
    assert_eq!(of(list, windows).found("--lib"), ["src/lib.rs:1", "src/lib.rs:2"]);
    // So does the variable, but a list has it too.
    let by_environment = |config: &str| of(config, "").run_with("--lib", &[("CARGO_BUILD_TARGET", "x86_64-pc-windows-gnu")]).0;
    assert_eq!(by_environment(one), ["src/lib.rs:1"]);
    assert_eq!(by_environment(list), ["src/lib.rs:1", "src/lib.rs:2"]);
}

/// Each as `cargo clippy` 1.100.1 compiles it (2026-12-25).
#[test]
fn the_profile_test_lints_what_is_asked_for_as_a_test_s_build() {
    let dir = Dir::new(&[
        ("Cargo.toml", &(package("") + "[profile.mine]\ninherits = \"test\"\n")),
        ("src/lib.rs", &under(&["test", "not(test)", "debug_assertions"])),
    ]);
    for args in ["--profile test", "--lib --profile test"] {
        assert_eq!(dir.found(args), ["src/lib.rs:1", "src/lib.rs:3"], "{args}");
    }
    assert_eq!(dir.found("--profile mine"), ["src/lib.rs:2", "src/lib.rs:3"]);
}

#[test]
fn a_module_with_no_file_counts_only_where_it_is_compiled() {
    let dir = Dir::new(&[("Cargo.toml", &package("")), ("src/lib.rs", "#[cfg(windows)]\nmod w;\n")]);
    assert_eq!(dir.found("--target wasm32-unknown-unknown"), [""; 0]);
    let (_, code, stderr) = dir.run("--target x86_64-pc-windows-gnu");
    assert_eq!(code, Some(4), "{stderr}");
    assert!(stderr.contains("there is no file for `mod w`"), "{stderr}");
}

/// As `cargo clippy` 1.100.1 has it (2026-12-25): rustc keeps the attributes of a crate that are above the `cfg` which leaves it out.
#[test]
fn the_head_of_a_crate_that_a_cfg_leaves_out_is_linted() {
    let manifest = package("[features]\nx = []\n").replace("unwrap_used", "doc_markdown = \"warn\"\nunwrap_used");
    let code = "//! a_b\n/// a_b\npub fn f(o: Option<u8>) -> u8 { o.unwrap() }\n";
    let head = |above: &str, cfg: &str, below: &str| format!("//! a_b\n{above}#![{cfg}]\n{below}{code}");
    let module = head("", "cfg(windows)", "");
    let files = [
        ("Cargo.toml", manifest),
        ("src/lib.rs", "mod m;\n".to_string()),
        // Not of a module: its `mod` goes with it.
        ("src/m.rs", module.clone()),
        ("tests/plain.rs", module),
        ("tests/given.rs", head("", "cfg_attr(unix, cfg(windows))", "")),
        ("tests/second.rs", head("#![cfg(unix)]\n//! a_b\n", "cfg(windows)", "")),
        // A level counts when it is above the `cfg`, and one below doesn't.
        ("tests/allowed.rs", head("#![allow(clippy::doc_markdown)]\n", "cfg(windows)", "#![warn(clippy::doc_markdown)]\n")),
        ("tests/later.rs", head("", "cfg(windows)", "#![allow(clippy::doc_markdown)]\n")),
        ("tests/feature.rs", head("", "cfg(feature = \"x\")", "")),
    ];
    let dir = Dir::new(&files.each_ref().map(|(path, text)| (*path, text.as_str())));
    let off = ["tests/given.rs:1", "tests/later.rs:1", "tests/plain.rs:1", "tests/second.rs:1", "tests/second.rs:3"];
    let with = |feature: &[&str]| {
        let mut all: Vec<String> = off.iter().chain(feature).map(ToString::to_string).collect();
        all.sort();
        all
    };
    assert_eq!(dir.found("--target x86_64-unknown-linux-gnu --all-targets"), with(&["tests/feature.rs:1"]));
    let on = ["tests/feature.rs:1", "tests/feature.rs:3", "tests/feature.rs:4", "tests/feature.rs:5"];
    assert_eq!(dir.found("--target x86_64-unknown-linux-gnu --all-targets --features x"), with(&on));
}

#[test]
fn a_cfg_that_is_not_known_is_an_error_and_no_finding() {
    let lib = under(&["has_x", "not(has_x)", "unix", "feature = \"f\""]);
    let manifest = package("[features]\nf = []\n[lints.rust]\nunexpected_cfgs = \"allow\"\n");
    let files = [("Cargo.toml", manifest), ("src/lib.rs", lib), ("build.rs", "fn main() {}\n".to_string())];
    let dir = Dir::new(&files.each_ref().map(|(path, text)| (*path, text.as_str())));
    let (found, code, stderr) = dir.run("--target x86_64-unknown-linux-gnu --lib");
    assert_eq!((found, code), (vec!["src/lib.rs:3".to_string()], Some(4)), "{stderr}");
    assert!(
        stderr.contains("error: src/lib.rs wasn't checked: whether `clippy::unwrap_used` is there depends, for line 1, 2, on a `cfg`"),
        "{stderr}"
    );
    // A second answer, from the cache, says as much.
    let cached = format!("--target x86_64-unknown-linux-gnu --lib --cache {}", dir.0.join("cache").display());
    let [(first, code, _), (second, again, stderr)] = [dir.run(&cached), dir.run(&cached)];
    assert_eq!((&first, code), (&second, again));
    assert!(code == Some(4) && stderr.contains("line 1, 2, on a `cfg`"), "{stderr}");
    // Without the script nothing sets it.
    std::fs::remove_file(dir.0.join("build.rs")).expect("a file");
    assert_eq!(dir.found("--target x86_64-unknown-linux-gnu --lib"), ["src/lib.rs:2", "src/lib.rs:3"]);
}

#[test]
fn a_profile_decides_debug_assertions() {
    let manifest = package("") + "[profile.ci]\ninherits = \"dev\"\n[profile.bare]\ninherits = \"ci\"\ndebug-assertions = false\n";
    let dir = Dir::new(&[("Cargo.toml", &manifest), ("src/lib.rs", &under(&["debug_assertions", "not(debug_assertions)"]))]);
    for (args, want) in [("--lib", 1), ("--profile ci", 1), ("--release", 2), ("--profile bare --locked", 2)] {
        assert_eq!(dir.found(args), [format!("src/lib.rs:{want}")], "{args}");
    }
    assert_eq!(dir.run("--profile none").1, Some(2));
}

/// Each as `cargo check` 1.100.1 compiles it, or an error (2026-12-25).
#[test]
fn what_else_sets_debug_assertions_is_followed_or_an_error() {
    let lib = under(&["debug_assertions", "not(debug_assertions)"]);
    let of = |manifest: &str, config: &str| {
        Dir::new(&[
            ("Cargo.toml", &(package("") + manifest)),
            (".cargo/config.toml", config),
            ("src/lib.rs", &lib),
            ("build.rs", "fn main() {}\n"),
        ])
    };
    let off = "debug-assertions = false\n";
    let unknown = |dir: &Dir, args: &str, vars: &[(&str, &str)]| {
        let (found, code, stderr) = dir.run_with(args, vars);
        assert_eq!((found.len(), code), (0, Some(4)), "{args} {vars:?}: {stderr}");
        assert!(stderr.contains("depends, for line 1, 2, on a `cfg`"), "{args} {vars:?}: {stderr}");
    };
    for (manifest, config) in [
        (format!("[profile.dev.package.a]\n{off}"), String::new()),
        (format!("[profile.dev.package.\"a@0.0.0\"]\n{off}"), String::new()),
        (format!("[profile.dev.package.\"path+file:///x/a#0.0.0\"]\n{off}"), String::new()),
        (String::new(), format!("[profile.dev]\n{off}")),
        (String::new(), format!("[profile.dev.package.a]\n{off}")),
        (String::new(), "include = [\"more.toml\"]\n".to_string()),
    ] {
        let dir = of(&manifest, &config);
        // An `include` may name the target too.
        unknown(&dir, if config.contains("include") { "--lib --target host-tuple" } else { "--lib" }, &[]);
        if !config.contains("include") {
            // Another profile has none of it, and it says what this one has anyway.
            assert_eq!(dir.found("--lib --release"), ["src/lib.rs:2"], "{manifest}{config}");
        }
    }
    let dir = of("[profile.my-ci]\ninherits = \"dev\"\n", "");
    for (args, key, value) in [
        ("--lib", "CARGO_PROFILE_DEV_DEBUG_ASSERTIONS", "false"),
        ("--lib --profile my-ci", "CARGO_PROFILE_DEV_DEBUG_ASSERTIONS", "false"),
        ("--lib --profile my-ci", "CARGO_PROFILE_MY_CI_DEBUG_ASSERTIONS", "false"),
        ("--lib --profile my-ci", "CARGO_PROFILE_MY_CI_INHERITS", "release"),
        ("--lib --release", "CARGO_PROFILE_RELEASE_DEBUG_ASSERTIONS", "true"),
        ("--lib", "RUSTFLAGS", "-O"),
        ("--lib", "RUSTFLAGS", "@flags"),
    ] {
        unknown(&dir, args, &[(key, value)]);
    }
    for (key, value) in [
        ("CARGO_PROFILE_RELEASE_DEBUG_ASSERTIONS", "true"),
        ("CARGO_PROFILE_DEV_DEBUG_ASSERTIONS", "true"),
        ("CARGO_PROFILE_DEV_BUILD_OVERRIDE_DEBUG_ASSERTIONS", "false"),
    ] {
        let (found, code, stderr) = dir.run_with("--lib", &[(key, value)]);
        assert_eq!((found, code), (vec!["src/lib.rs:1".to_string()], Some(0)), "{key}: {stderr}");
    }
    // Neither is of the library of a member.
    for table in ["package.\"*\"", "package.b", "build-override"] {
        assert_eq!(of(&format!("[profile.dev.{table}]\n{off}"), "").found("--lib"), ["src/lib.rs:1"], "{table}");
    }
    let script = lib.clone() + "fn main() {}\n";
    let manifest = package("") + "[profile.dev.build-override]\n" + off;
    let dir = Dir::new(&[("Cargo.toml", &manifest), ("src/lib.rs", ""), ("build.rs", &script)]);
    unknown(&dir, "--lib", &[]);
    assert_eq!(dir.found("--lib --release"), ["build.rs:2"]);
}

/// Each as `cargo check` 1.100.1 compiles it, or an error (2026-12-25).
#[test]
fn a_test_s_panic_is_its_target_s_whatever_the_profile() {
    let lib = under(&["all(test, panic = \"unwind\")", "all(test, panic = \"abort\")", "all(not(test), panic = \"abort\")"]);
    let abort = "[profile.dev]\npanic = \"abort\"\n";
    let of = |manifest: &str, config: &str| {
        Dir::new(&[("Cargo.toml", &(package("") + manifest)), (".cargo/config.toml", config), ("src/lib.rs", &lib)])
    };
    let plain = of("", "");
    assert_eq!(plain.found("--lib --tests"), ["src/lib.rs:1"]);
    assert_eq!(plain.found("--target wasm32-unknown-unknown --lib --tests"), ["src/lib.rs:2", "src/lib.rs:3"]);
    for flags in ["-Cpanic=abort", "-C panic=abort", "--codegen=panic=abort"] {
        let (found, code, stderr) = plain.run_with("--lib --tests", &[("RUSTFLAGS", flags)]);
        assert_eq!((found.len(), code), (0, Some(4)), "{flags}: {stderr}");
        assert!(stderr.contains("line 1, 2, 3, on a `cfg`"), "{flags}: {stderr}");
    }
    for (dir, vars) in [(of(abort, ""), vec![]), (of("", abort), vec![]), (plain, vec![("CARGO_PROFILE_DEV_PANIC", "abort")])] {
        let (found, code, stderr) = dir.run_with("--lib --tests", &vars);
        assert_eq!((found, code), (vec!["src/lib.rs:1".to_string()], Some(4)), "{vars:?}: {stderr}");
        assert!(stderr.contains("for line 3, on a `cfg`"), "{vars:?}: {stderr}");
    }
}

#[test]
fn several_configurations_are_one_run_and_a_finding_names_those_that_have_it() {
    let set = "wasm = \"--target wasm32-unknown-unknown\"\nwindows = [\"--target\", \"x86_64-pc-windows-msvc\", \"--features\", \"f\"]\n";
    let lib = under(&["not(miri)", "windows", "not(windows)", "feature = \"f\"", "test"]);
    let dir = Dir::new(&[("Cargo.toml", &package("[features]\nf = []\n")), ("src/lib.rs", &lib), ("set.toml", set)]);
    let (found, code, stderr) = dir.run(&format!("--config-set {}", dir.0.join("set.toml").display()));
    let want = ["src/lib.rs:1 (in wasm, windows)", "src/lib.rs:2 (in windows)", "src/lib.rs:3 (in wasm)", "src/lib.rs:4 (in windows)"];
    assert_eq!((found.as_slice(), code), (want.map(String::from).as_slice(), Some(0)), "{stderr}");
}

#[test]
fn a_file_that_no_crate_loads_is_not_linted_and_said() {
    let dir = Dir::new(&[
        ("Cargo.toml", &package("")),
        ("src/lib.rs", &(under(&["not(miri)"]) + "include!(\"inc.rs\");\n")),
        ("src/inc.rs", &under(&["not(miri)"])),
        ("src/loose.rs", &under(&["not(miri)"])),
        ("tests/t.rs", &under(&["not(miri)"])),
    ]);
    let (found, code, stderr) = dir.run("--lib");
    assert_eq!((found, code), (["src/inc.rs:1", "src/lib.rs:1"].map(String::from).to_vec(), Some(0)), "{stderr}");
    assert!(stderr.contains("note: src/loose.rs wasn't linted: no crate is seen to load it"), "{stderr}");
    assert!(!stderr.contains("tests/t.rs"), "another run has it: {stderr}");
}

#[test]
fn what_cargo_refuses_is_a_bad_argument() {
    let dir = Dir::new(&[("Cargo.toml", &package("[features]\nf = []\n")), ("src/lib.rs", "")]);
    for (args, why) in [
        ("--features g", "no package that is selected has it"),
        ("-p b", "the workspace has no such member"),
        ("--exclude a", "--exclude goes with --workspace"),
        ("--workspace --exclude a", "no package of the workspace is left"),
        ("--bin b", "no package that is selected has such a binary"),
        ("--examples", "cargo compiles no Rust file of the tree with these flags"),
        ("--target none-such", "isn't one that rustc has built in"),
        ("--lib=x", "--lib takes no value"),
        ("--features", "--features needs a feature"),
        ("--lib --base HEAD", "take no --base"),
        ("--config-set none.toml --base HEAD", "take no --base"),
        ("--config-set none.toml --fix", "none.toml"),
        ("--lib --check-cfg-off", "--check-cfg-off"),
        ("--config-set none.toml", "none.toml"),
    ] {
        let (found, code, stderr) = dir.run(args);
        assert_eq!((found.len(), code), (0, Some(2)), "{args}: {stderr}");
        assert!(stderr.contains(why), "{args}: {stderr}");
    }
    let nothing = Dir::new(&[("src/lib.rs", "")]);
    assert_eq!(nothing.run("--lib").1, Some(2));
}
