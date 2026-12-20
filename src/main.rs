//! `nagz [root] [--cache FILE] [--threads N] [--base REV] [--force-warn LINT]..`
//! `nagz [root] --doc-links [--document-private-items] [--package NAME]...`
//!
//! Without `root`, the current directory.
//! Lints every Rust file under `root` at the levels of its root `Cargo.toml` and prints what it
//! finds in clippy's shape, then one line of timings on stderr. With `--base REV`, `root` is in a git
//! checkout: it lints only what the working tree's change since the merge base of `REV` and `HEAD`
//! reaches, on both sides, and prints only the findings the change adds. `--force-warn`
//! reports every place a lint fires, one an attribute allows too, as rustc's flag of that name.
//!
//! With `--doc-links`, in a build with the `types` feature, it prints instead what `cargo doc` reports of the links in
//! the workspace's docs.
//!
//! Exit codes: 0 nothing at deny, 1 a finding at deny, 2 a bad argument, 3 git couldn't answer, 4 the workspace can't be
//! loaded, so nothing was checked, 5 part of it can't be resolved, so the findings printed may not be right or all.

use nagz::{Cache, Config, Lint, git, lint_change, lint_tree};
use std::path::{Path, PathBuf};
use std::time::Instant;

/// The command line.
#[derive(Default)]
struct Args {
    root: PathBuf,
    cache_file: Option<PathBuf>,
    threads: Option<usize>,
    config: Config,
    base: Option<String>,
    doc_links: bool,
    private_items: bool,
    packages: Vec<String>,
}

impl Args {
    /// Reads the arguments after the program's name: options and one directory, in any order. Whatever isn't right is an
    /// error: nagz would check something else than it was asked, and say it is fine.
    fn parse(mut args: impl Iterator<Item = String>) -> Result<Args, String> {
        let mut out = Args::default();
        let mut root = None;
        while let Some(arg) = args.next() {
            let mut value = |what: &str| args.next().filter(|v| !v.starts_with('-')).ok_or_else(|| format!("{arg} needs {what}"));
            match arg.as_str() {
                "--cache" => out.cache_file = Some(value("a file")?.into()),
                "--threads" => {
                    let n = value("a number")?;
                    out.threads = Some(n.parse().map_err(|_| format!("--threads {n}: not a number"))?);
                }
                "--force-warn" => {
                    let name = value("a lint")?;
                    out.config
                        .force_warn
                        .push(Lint::from_name(&name).ok_or_else(|| format!("--force-warn {name}: not a lint nagz ports"))?);
                }
                "--base" => out.base = Some(value("a revision")?),
                "--doc-links" => out.doc_links = true,
                "--document-private-items" => out.private_items = true,
                "--package" | "-p" => out.packages.push(value("a package's name")?),
                option if option.starts_with('-') => return Err(format!("unknown argument {option}")),
                _ if root.is_none() => root = Some(arg),
                _ => return Err(format!("{arg}: there is a directory already")),
            }
        }
        out.root = root.unwrap_or_else(|| ".".into()).into();
        if !out.root.is_dir() {
            return Err(format!("{}: not a directory", out.root.display()));
        }
        if out.doc_links && (out.base.is_some() || out.cache_file.is_some() || !out.config.force_warn.is_empty()) {
            return Err("--doc-links reads the whole workspace: it takes no --base, --cache or --force-warn".into());
        }
        if !out.doc_links && (out.private_items || !out.packages.is_empty()) {
            return Err("--document-private-items and --package go with --doc-links".into());
        }
        Ok(out)
    }
}

fn main() {
    let Args { root, cache_file, threads, config, base, doc_links, private_items, packages } = Args::parse(std::env::args().skip(1))
        .unwrap_or_else(|why| {
            eprintln!("nagz: {why}");
            std::process::exit(2);
        });
    if doc_links {
        std::process::exit(check_doc_links(&root, packages, private_items));
    }
    let threads = threads.unwrap_or_else(|| std::thread::available_parallelism().map_or(1, usize::from));
    let started = Instant::now();
    let mut cache = cache_file.as_ref().and_then(|p| std::fs::read(p).ok()).map_or_default(|b| Cache::from_bytes(&b));
    let loaded = started.elapsed();
    let failed = if let Some(rev) = base {
        change(&root, &rev, &config, &mut cache, threads).unwrap_or_else(|e| {
            eprintln!("nagz --base: {e}");
            std::process::exit(3);
        })
    } else {
        let report = lint_tree(&root, &config, &mut cache, threads);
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
        report.findings.iter().any(|(_, f)| f.level >= nagz::Level::Deny)
    };
    if let Some(Err(e)) = cache_file.as_ref().map(|path| std::fs::write(path, cache.to_bytes())) {
        eprintln!("cache not written: {e}");
    }
    std::process::exit(i32::from(failed));
}

/// `--base`: print what the change adds; whether any of it is at deny.
fn change(root: &Path, rev: &str, config: &Config, cache: &mut Cache, threads: usize) -> Result<bool, git::GitError> {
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
    Ok(found.added.iter().any(|a| a.at.finding.level >= nagz::Level::Deny))
}

/// `--doc-links`: print rustdoc's findings on the links in the docs; the exit code.
#[cfg(feature = "types")]
fn check_doc_links(root: &Path, packages: Vec<String>, private_items: bool) -> i32 {
    use nagz::doclinks::{Error, Options, check_doc_links};
    let started = Instant::now();
    let report = match check_doc_links(root, &Options { packages, private_items }) {
        Ok(report) => report,
        Err(e) => {
            eprintln!("nagz --doc-links: {e}");
            return if matches!(e, Error::Argument(_)) { 2 } else { 4 };
        }
    };
    for f in &report.findings {
        println!("{}: {}\n  --> {}:{}:{}\n  = note: `{}`\n", f.level.word(), f.message, f.path, f.line, f.column, f.kind.name());
    }
    for gap in &report.gaps {
        eprintln!("not resolved: {gap}");
    }
    eprintln!(
        "crates={} items={} links={} findings={} unresolved={} total_ms={}",
        report.crates,
        report.items,
        report.links,
        report.findings.len(),
        report.gaps.len(),
        started.elapsed().as_millis()
    );
    if !report.gaps.is_empty() {
        return 5;
    }
    i32::from(report.findings.iter().any(|f| f.level >= nagz::Level::Deny))
}

#[cfg(not(feature = "types"))]
fn check_doc_links(_: &Path, _: Vec<String>, _: bool) -> i32 {
    eprintln!("--doc-links needs a nagz built with `--features types`");
    2
}
