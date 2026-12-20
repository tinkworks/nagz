//! `nagz <root> [--cache FILE] [--threads N] [--base REV] [--force-warn LINT].. [-D warnings] [-W|-A|-D|-F LINT]..`
//!
//! Lints every Rust file under `root` at the levels of its root `Cargo.toml` and prints what it
//! finds in clippy's shape, then one line of timings on stderr. With `--base REV`, `root` is in a git
//! checkout: it lints only what the working tree's change since the merge base of `REV` and `HEAD`
//! reaches, on both sides, and prints only the findings the change adds. `--force-warn`
//! reports every place a lint fires, one an attribute allows too, as rustc's flag of that name. `-D warnings` puts what is
//! at warn at deny, as `cargo clippy -- -D warnings` does: an attribute that sets `warnings` still decides. `-W`, `-A`, `-D` and
//! `-F` set the level of a lint or a group (`-W clippy::pedantic`) after the manifest's and before attributes.
//!
//! Exit codes: 0 nothing at deny, 1 a finding at deny, 2 a bad argument (a root with no Rust file is one), 3 git couldn't
//! answer, 4 nothing at deny, but a file of a crate wasn't checked, or not in every way that its crates have it.

use nagz::{Cache, Config, Lint, git, lint_change, lint_tree};
use std::path::{Path, PathBuf};
use std::time::Instant;

fn main() {
    let mut args = std::env::args().skip(1);
    let root = PathBuf::from(args.next().unwrap_or_else(|| ".".into()));
    let (mut cache_file, mut threads) = (None, std::thread::available_parallelism().map_or(1, usize::from));
    let mut config = Config::default();
    let mut base = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--cache" => cache_file = args.next().map(PathBuf::from),
            "--threads" => threads = args.next().and_then(|n| n.parse().ok()).unwrap_or(threads),
            "--force-warn" => {
                let name = args.next().unwrap_or_default();
                let Some(lint) = Lint::from_name(&name) else {
                    eprintln!("--force-warn {name}: not a lint nagz ports");
                    std::process::exit(2);
                };
                config.force_warn.push(lint);
            }
            "-Dwarnings" | "--deny=warnings" => config.deny_warnings = true,
            "-D" | "--deny" | "-W" | "--warn" | "-A" | "--allow" | "-F" | "--forbid" => {
                let Some(name) = args.next() else {
                    eprintln!("{arg} needs a lint or a group");
                    std::process::exit(2);
                };
                refuse_unknown(&arg, &name);
                if matches!(arg.as_str(), "-D" | "--deny") && name == "warnings" {
                    config.deny_warnings = true;
                } else {
                    config.set_on_command_line(&name, command_line_level(&arg));
                }
            }
            // `-Wclippy::pedantic`, as rustc takes it.
            flag if flag.len() > 2 && flag.get(..2).is_some_and(|f| matches!(f, "-D" | "-W" | "-A" | "-F")) => {
                let (letter, name) = flag.split_at(2);
                refuse_unknown(letter, name);
                config.set_on_command_line(name, command_line_level(letter));
            }
            "--base" => {
                let Some(rev) = args.next() else {
                    eprintln!("--base needs a revision");
                    std::process::exit(2);
                };
                base = Some(rev);
            }
            other => {
                eprintln!("unknown argument {other}");
                std::process::exit(2);
            }
        }
    }
    let started = Instant::now();
    let mut cache = cache_file.as_ref().and_then(|p| std::fs::read(p).ok()).map_or_default(|b| Cache::from_bytes(&b));
    let loaded = started.elapsed();
    let code = if let Some(rev) = base {
        change(&root, &rev, &config, &mut cache, threads).unwrap_or_else(|e| {
            eprintln!("nagz --base: {e}");
            std::process::exit(3);
        })
    } else {
        if let Err(e) = std::fs::read_dir(&root) {
            eprintln!("{}: not a directory that can be read: {e}", root.display());
            std::process::exit(2);
        }
        let report = lint_tree(&root, &config, &mut cache, threads);
        if report.files == 0 && report.unlisted.is_empty() {
            eprintln!("{}: no Rust file to check", root.display());
            std::process::exit(2);
        }
        for (path, f) in &report.findings {
            println!("{}: {}\n  --> {path}:{}:{}\n  = note: `{}`\n", f.level.word(), f.message, f.line, f.column, f.lint.name());
        }
        eprintln!(
            "files={} cache_hits={} findings={} threads={threads} cache_load_ms={} total_ms={}",
            report.files,
            report.hits,
            report.findings.len(),
            loaded.as_millis(),
            started.elapsed().as_millis()
        );
        note_skipped(&report.skipped);
        exit_code(
            report.findings.iter().any(|(_, f)| f.level >= nagz::Level::Deny),
            &[(&report.unreadable, UNREADABLE), (&report.unlisted, UNLISTED), (&report.cut, CUT)],
        )
    };
    if let Some(Err(e)) = cache_file.as_ref().map(|path| std::fs::write(path, cache.to_bytes())) {
        eprintln!("cache not written: {e}");
    }
    std::process::exit(code);
}

/// Exit 2 for a name that is no ported lint and no group, as `--force-warn` does: a typo would pass in silence.
fn refuse_unknown(flag: &str, name: &str) {
    if !Config::knows(name) {
        eprintln!("{flag} {name}: not a lint nagz ports, nor a group");
        std::process::exit(2);
    }
}

/// The level that `-W` and the like set.
fn command_line_level(flag: &str) -> nagz::Level {
    match flag {
        "-A" | "--allow" => nagz::Level::Allow,
        "-W" | "--warn" => nagz::Level::Warn,
        "-F" | "--forbid" => nagz::Level::Forbid,
        _ => nagz::Level::Deny,
    }
}

const UNREADABLE: &str = "wasn't checked: it can't be read as UTF-8 text";
const UNLISTED: &str = "wasn't checked: the directory can't be listed, and may hold a crate's files";
const CUT: &str = "wasn't checked in every way that its crates have it: more than 64 differ, or it is below more than 64 other files";
const UNREADABLE_BASE: &str = "wasn't checked at the base, where it can't be read as UTF-8 text: what it had already counts as added";
const CUT_BASE: &str = "wasn't checked at the base in every way that its crates have it: what it had already may count as added";

/// Name what wasn't read and no crate uses, which is no error.
fn note_skipped(paths: &[String]) {
    for path in paths {
        eprintln!("note: {path} wasn't checked: it can't be read, and no crate uses it");
    }
}

/// The code to exit with, after naming the files that weren't checked, each list with what is said of them.
fn exit_code(denied: bool, unchecked: &[(&[String], &str)]) -> i32 {
    for (paths, what) in unchecked {
        for path in *paths {
            eprintln!("error: {path} {what}");
        }
    }
    if denied { 1 } else { 4 * i32::from(unchecked.iter().any(|(paths, _)| !paths.is_empty())) }
}

/// `--base`: print what the change adds; the code to exit with.
fn change(root: &Path, rev: &str, config: &Config, cache: &mut Cache, threads: usize) -> Result<i32, git::GitError> {
    let started = Instant::now();
    let base_commit = git::merge_base(root, rev)?;
    let changed = git::changed_since(root, &base_commit)?;
    let base = git::Commit::new(root, &base_commit)?;
    let head = git::Worktree::new(root)?;
    let found = lint_change(&base, &head, &changed, config, cache, threads);
    if base.failed() > 0 {
        return Err(git::GitError(format!("git cat-file couldn't give {} of the base's files", base.failed())));
    }
    for a in &found.added {
        let (f, item) = (&a.at.finding, if a.at.item.is_empty() { "the file's top level" } else { &a.at.item });
        println!(
            "{}: {}\n  --> {}:{}:{}\n  = note: `{}`: {} in `{item}`, {} at the base\n",
            f.level.word(),
            f.message,
            a.at.path,
            f.line,
            f.column,
            f.lint.name(),
            a.head,
            a.base
        );
    }
    eprintln!(
        "base={base_commit} changed={} base_files={} head_files={} cache_hits={} added={} threads={threads} total_ms={}",
        changed.len(),
        found.base_files,
        found.head_files,
        found.hits,
        found.added.len(),
        started.elapsed().as_millis()
    );
    note_skipped(&found.skipped);
    let unchecked: [(&[String], &str); 4] =
        [(&found.unreadable, UNREADABLE), (&found.cut, CUT), (&found.unreadable_base, UNREADABLE_BASE), (&found.cut_base, CUT_BASE)];
    Ok(exit_code(found.added.iter().any(|a| a.at.finding.level >= nagz::Level::Deny), &unchecked))
}
