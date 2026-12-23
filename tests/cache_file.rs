//! `--cache FILE`: the file is only ever a cache of nagz, and runs that share it don't lose each other's sets.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};

/// A directory under `CARGO_TARGET_TMPDIR` with a crate in `a`, removed on drop.
struct Dir(PathBuf);

impl Dir {
    fn new() -> Dir {
        static N: AtomicU32 = AtomicU32::new(0);
        let name = format!("nagz-test-cache-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed));
        let dir = Dir(Path::new(env!("CARGO_TARGET_TMPDIR")).join(name));
        dir.package("a");
        dir
    }

    /// A package `name` whose one finding is its own.
    fn package(&self, name: &str) {
        fs::create_dir_all(self.0.join(name).join("src")).expect("a directory");
        fs::write(self.0.join(name).join("Cargo.toml"), format!("[package]\nname = \"{name}\"\n[lints.clippy]\ndbg_macro = \"warn\"\n"))
            .expect("a file");
        fs::write(self.0.join(name).join("src/lib.rs"), format!("pub fn {name}() {{\n    dbg!(1);\n}}\n")).expect("a file");
    }

    fn command(&self, package: &str, cache: &Path, more: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_nagz"));
        command.arg(self.0.join(package)).arg("--cache").arg(cache).args(more);
        command
    }

    /// Lint `a`, with the finding it has.
    fn run(&self, cache: &Path, more: &[&str]) -> Output {
        let out = self.command("a", cache, more).output().expect("nagz runs");
        assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
        assert!(String::from_utf8_lossy(&out.stdout).contains("--> src/lib.rs:2:5"), "{out:?}");
        out
    }

    /// The names of the files beside the packages.
    fn files(&self) -> Vec<String> {
        let entries = fs::read_dir(&self.0).expect("a listing").map(|e| e.expect("an entry"));
        let mut names: Vec<String> = entries.filter(|e| !e.path().is_dir()).map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        names
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn a_file_that_is_no_cache_is_left_as_it_is() {
    let d = Dir::new();
    let file = d.0.join("notes.md");
    for text in ["# Notes\n", "{\"entries\":{}}", "{\"name\":\"a\"}\n"] {
        fs::write(&file, text).expect("a file");
        let out = d.run(&file, &["--cache-max-age", "0", "--cache-max-size", "0"]);
        assert!(stderr(&out).contains("cache not written: it is there and isn't a cache of nagz"), "{}", stderr(&out));
        assert_eq!(fs::read_to_string(&file).expect("the file"), text);
    }
    // A directory, and what is in it.
    let out = d.run(&d.0.join("a"), &[]);
    assert!(stderr(&out).contains("cache not written: it isn't a regular file"), "{}", stderr(&out));
    assert_eq!(d.files(), ["notes.md"]);
}

#[test]
fn a_run_that_adds_nothing_leaves_the_file_alone() {
    let d = Dir::new();
    let file = d.0.join("cache");
    d.run(&file, &[]);
    let first = fs::read(&file).expect("the cache");
    let modified = fs::metadata(&file).and_then(|m| m.modified()).expect("a time");
    let out = d.run(&file, &[]);
    assert!(stderr(&out).contains("cache_hits=1 "), "{}", stderr(&out));
    assert_eq!(fs::read(&file).expect("the cache"), first);
    assert_eq!(fs::metadata(&file).and_then(|m| m.modified()).expect("a time"), modified);
    // What it used is over the limit, and stays.
    fs::write(d.0.join("a/src/lib.rs"), "pub fn a() {\n    dbg!(2);\n}\n").expect("a file");
    let out = d.run(&file, &["--cache-max-size", "0"]);
    assert!(stderr(&out).contains("more than --cache-max-size allows"), "{}", stderr(&out));
    assert!(stderr(&d.run(&file, &[])).contains("cache_hits=1 "));
    assert_eq!(d.files(), ["cache"]);
}

#[cfg(unix)]
#[test]
fn a_link_stays_a_link_and_the_file_behind_it_keeps_its_permissions() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let d = Dir::new();
    let (link, real) = (d.0.join("link"), d.0.join("real"));
    // To nothing first: the file is made where the link says.
    symlink(&real, &link).expect("a link");
    d.run(&link, &[]);
    fs::set_permissions(&real, fs::Permissions::from_mode(0o600)).expect("permissions");
    fs::write(d.0.join("a/src/lib.rs"), "// Edited.\nfn f() { dbg!(1); }\n").expect("a file");
    let before = fs::read(&real).expect("the cache");
    let out = d.command("a", &link, &[]).output().expect("nagz runs");
    assert!(stderr(&out).contains("cache_hits=0 ") && !stderr(&out).contains("not written"), "{}", stderr(&out));
    assert!(fs::symlink_metadata(&link).expect("the link").is_symlink());
    assert_ne!(fs::read(&real).expect("the cache"), before);
    assert_eq!(fs::metadata(&real).expect("the cache").permissions().mode() & 0o777, 0o600);
    // To a file that somebody else made.
    fs::write(d.0.join("precious"), "mine").expect("a file");
    fs::remove_file(&link).expect("the link goes");
    symlink(d.0.join("precious"), &link).expect("a link");
    let out = d.command("a", &link, &[]).output().expect("nagz runs");
    assert!(stderr(&out).contains("isn't a cache of nagz"), "{}", stderr(&out));
    assert_eq!(fs::read_to_string(d.0.join("precious")).expect("the file"), "mine");
    assert_eq!(d.files(), ["link", "precious", "real"]);
}

/// Every run prunes all it may, and none loses what another one that ran at the same time found.
#[test]
fn runs_at_once_on_one_file_keep_each_other_s_sets() {
    let d = Dir::new();
    let file = d.0.join("cache");
    let names: Vec<String> = (0..12).map(|i| format!("p{i}")).collect();
    for name in &names {
        d.package(name);
    }
    for _ in 0..3 {
        let _ = fs::remove_file(&file);
        let start = |name: &String| d.command(name, &file, &[]).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().expect("nagz starts");
        let running: Vec<_> = names.iter().map(start).collect();
        for child in running {
            let out = child.wait_with_output().expect("nagz ends");
            assert!(out.status.success() && !stderr(&out).contains("not written"), "{}", stderr(&out));
        }
        for name in &names {
            let out = d.command(name, &file, &[]).output().expect("nagz runs");
            assert!(stderr(&out).contains("cache_hits=1 "), "{name}: {}", stderr(&out));
        }
    }
    assert_eq!(d.files(), ["cache"]);
}

/// A stopped run may keep the lock: this one gives its findings, and says that it kept nothing.
#[test]
fn a_file_that_stays_locked_is_not_written() {
    let d = Dir::new();
    let file = d.0.join("cache");
    let lock = fs::File::create(&file).expect("a file");
    lock.lock().expect("a lock");
    let out = d.run(&file, &[]);
    assert!(stderr(&out).contains("cache not written: another process keeps it locked"), "{}", stderr(&out));
    assert_eq!(fs::read(&file).expect("the file"), b"");
    assert_eq!(d.files(), ["cache"]);
}
