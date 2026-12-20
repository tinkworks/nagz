//! `nagz <root> [--cache FILE] [--threads N] [--force-warn LINT]..`
//!
//! Lints every Rust file under `root` at the levels of its root `Cargo.toml` and prints what it
//! finds in clippy's shape, then one line of timings on stderr. `--force-warn` reports every place a lint fires,
//! one an attribute allows too, as rustc's flag of that name.

use nagz::{Cache, Config, Lint, lint_tree};
use std::path::PathBuf;
use std::time::Instant;

fn main() {
    let mut args = std::env::args().skip(1);
    let root = PathBuf::from(args.next().unwrap_or_else(|| ".".into()));
    let (mut cache_file, mut threads) = (None, std::thread::available_parallelism().map_or(1, usize::from));
    let mut config = Config::default();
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
            other => {
                eprintln!("unknown argument {other}");
                std::process::exit(2);
            }
        }
    }
    let started = Instant::now();
    let mut cache = cache_file.as_ref().and_then(|p| std::fs::read(p).ok()).map_or_default(|b| Cache::from_bytes(&b));
    let loaded = started.elapsed();
    let report = lint_tree(&root, &config, &mut cache, threads);
    let linted = started.elapsed();
    if let Some(Err(e)) = cache_file.as_ref().map(|path| std::fs::write(path, cache.to_bytes())) {
        eprintln!("cache not written: {e}");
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
        linted.as_millis()
    );
    let failed = report.findings.iter().any(|(_, f)| f.level >= nagz::Level::Deny);
    std::process::exit(i32::from(failed));
}
