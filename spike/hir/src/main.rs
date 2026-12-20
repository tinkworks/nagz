//! Type-level lints on rust-analyzer's `ra_ap_hir` (tinkworks/nagz#3, #19), printed the way nagz prints, so
//! `scripts/scoreboard.py`'s reader takes them. The lints and the incremental check are in `engine.rs`.
//!
//! `nagz-hir-spike <workspace root> [--threads N] [--edit <file> [--with <new text> | --body]].. [--times N]`: loads
//! the workspace, lints it and prints the findings, with the time of each phase on stderr. Each `--edit` then changes
//! a file in memory and checks again: to the text of another file, or N times by a statement in its first function
//! (`--body`) or by a new function. After an edit `--with` a text the findings are printed again, after a line `== `
//! and the file. What rust-analyzer panics on is named on stderr, and the exit code is then 3.
//!
//! `--doc-links [--private-items]` and `--index` are the other two experiments, in `doclinks.rs` and `index.rs`.

#![deny(unsafe_code)]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Instant;

use engine::{Engine, Finding};
use ide_db::RootDatabase;
use ra_ap_hir as hir;
use ra_ap_hir::Semantics;
use ra_ap_ide_db as ide_db;
use ra_ap_load_cargo::{LoadCargoConfig, ProcMacroServerChoice, load_workspace_at};
use ra_ap_project_model::{CargoConfig, CargoFeatures, RustLibSource};
use ra_ap_vfs::{FileId, Vfs, VfsPath};

mod doclinks;
mod engine;
mod index;

struct Args {
    root: PathBuf,
    threads: usize,
    times: usize,
    doc_links: bool,
    private_items: bool,
    index: bool,
    edits: Vec<Edit>,
    /// `--random N [--seed S]`: N edits to random files of the workspace, one process.
    random: usize,
    seed: u64,
}

struct Edit {
    file: PathBuf,
    how: How,
}

enum How {
    Function,
    Body,
    Text(PathBuf),
}

fn args() -> Result<Args, String> {
    let mut args = std::env::args().skip(1);
    let root = args.next().ok_or(
        "usage: nagz-hir-spike <root> [--threads N] [--edit <file> [--with <file> | --body]].. [--times N] [--random N [--seed S]]",
    )?;
    let root = std::fs::canonicalize(&root).map_err(|e| format!("{root}: {e}"))?;
    let mut out =
        Args { root, threads: 1, times: 3, doc_links: false, private_items: false, index: false, edits: Vec::new(), random: 0, seed: 1 };
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or(format!("{arg} needs a value"));
        let number = |v: String| v.parse::<usize>().map_err(|e| format!("{arg} {v}: {e}"));
        match arg.as_str() {
            "--threads" => out.threads = number(value()?)?,
            "--random" => out.random = number(value()?)?,
            "--seed" => out.seed = number(value()?)? as u64,
            "--times" => out.times = number(value()?)?,
            "--edit" => out.edits.push(Edit { file: value()?.into(), how: How::Function }),
            "--with" | "--body" => {
                let how = if arg == "--body" { How::Body } else { How::Text(value()?.into()) };
                out.edits.last_mut().ok_or(format!("{arg} goes after an --edit"))?.how = how;
            }
            "--doc-links" => out.doc_links = true,
            "--private-items" => out.private_items = true,
            "--index" => out.index = true,
            _ => return Err(format!("unknown argument {arg}")),
        }
    }
    Ok(out)
}

fn main() {
    let args = args().unwrap_or_else(|e| {
        eprintln!("nagz-hir: {e}");
        std::process::exit(2);
    });
    let root = args.root.clone();
    // `--doc-links`: rustdoc's crates, as `cargo doc --workspace` builds them: libraries and binaries, no tests, no
    // `cfg(test)`.
    let doc_links = args.doc_links;
    let start = Instant::now();
    let cargo = CargoConfig {
        all_targets: !doc_links,
        set_test: !doc_links,
        features: CargoFeatures::Selected { features: vec![], no_default_features: false },
        sysroot: Some(RustLibSource::Discover),
        ..CargoConfig::default()
    };
    let load = LoadCargoConfig {
        load_out_dirs_from_check: true,
        with_proc_macro_server: ProcMacroServerChoice::Sysroot,
        prefill_caches: false,
        num_worker_threads: std::thread::available_parallelism().map_or(1, usize::from),
        proc_macro_processes: 1,
    };
    let (db, vfs, _proc) = load_workspace_at(&root, &cargo, &load, &|_| {}).expect("load");
    eprintln!("nagz-hir: load {:.2} s, peak RSS {}", start.elapsed().as_secs_f64(), peak());

    let files = workspace_files(&vfs, &root);
    if doc_links {
        hir::attach_db(&db, || {
            let t = Instant::now();
            let sema = Semantics::new(&db);
            // Libraries and binaries: what `cargo doc` documents, not tests, examples or benches.
            let target = |f: &FileId| {
                let p = vfs.file_path(*f).to_string();
                !["/tests/", "/examples/", "/benches/"].iter().any(|d| p.contains(d))
            };
            let files: Vec<FileId> = files.iter().copied().filter(target).collect();
            let krates: Vec<hir::Crate> = files
                .iter()
                .filter_map(|&f| sema.file_to_module_def(f).map(|m| m.krate(&db)))
                .collect::<std::collections::HashSet<_>>()
                .into_iter()
                .collect();
            let exported = doclinks::Exported::of(&sema, &vfs, &krates, doclinks::doc_disabled_features(&root));
            let mut found = BTreeSet::new();
            doclinks::lint(&sema, &exported, &vfs, &root, &files, args.private_items, &mut found);
            eprintln!("nagz-hir: doc links {} files {:.2} s", files.len(), t.elapsed().as_secs_f64());
            eprintln!("nagz-hir: peak RSS {}", peak());
            print(&found);
        });
        return;
    }
    if args.index {
        // nagz#9: a table of signatures, then syntax only.
        hir::attach_db(&db, || {
            let table = index::build_timed(&db);
            let sema = Semantics::new(&db);
            let t = Instant::now();
            let mut found = BTreeSet::new();
            let counts = index::lint(&sema, &table, &vfs, &root, &files, &mut found);
            eprintln!(
                "nagz-hir: index lint {} files {:.2} s; unknown: {} statements, {} unwraps",
                files.len(),
                t.elapsed().as_secs_f64(),
                counts.unknown_must_use,
                counts.unknown_unwrap
            );
            eprintln!("nagz-hir: peak RSS {}", peak());
            print(&found);
        });
        return;
    }
    if !lint(&args, db, &vfs, &files) {
        eprintln!("nagz-hir: not everything was linted");
        std::process::exit(3);
    }
}

/// Returns whether everything could be linted, each time.
fn lint(args: &Args, db: RootDatabase, vfs: &Vfs, files: &[FileId]) -> bool {
    let name = |&f: &FileId| {
        let path = vfs.file_path(f).to_string();
        (f, Path::new(&path).strip_prefix(&args.root).expect("under the root").display().to_string())
    };
    let mut engine = Engine::new(db, files.iter().map(name), args.threads);
    let t = Instant::now();
    let found = engine.check();
    let (crates, bodies, secs) = (engine.crates().len(), engine::linted(), t.elapsed().as_secs_f64());
    eprintln!("nagz-hir: first pass {secs:.2} s, {} threads, {crates} crates, {bodies} bodies", args.threads);
    eprintln!("nagz-hir: peak RSS {}", peak());
    print(&found);
    let mut whole = all_linted(&engine);
    for edit in &args.edits {
        let path = std::fs::canonicalize(args.root.join(&edit.file)).expect("the file to edit");
        let vpath = VfsPath::from(ra_ap_paths::AbsPathBuf::assert_utf8(path.clone()));
        let (file, _) = vfs.file_id(&vpath).expect("a file of the workspace");
        let mut text = std::fs::read_to_string(&path).expect("the file to edit");
        let times = if matches!(edit.how, How::Text(_)) { 1 } else { args.times };
        for n in 0..times {
            match &edit.how {
                How::Text(new) => text = std::fs::read_to_string(new).expect("the new text"),
                How::Body => {
                    let body = text.find("fn ").and_then(|f| text[f..].find('{').map(|b| f + b + 1));
                    text.insert_str(body.expect("a function"), &format!(" let _nagz_hir_edit = {n};"));
                }
                How::Function => text.push_str(&format!("\nfn __nagz_hir_edit_{n}() {{}}\n")),
            }
            let (t, before) = (Instant::now(), engine::linted());
            engine.change([(file, text.clone())]);
            let found = engine.check();
            let (secs, bodies) = (t.elapsed().as_secs_f64(), engine::linted() - before);
            eprintln!("nagz-hir: edit {}: {secs:.3} s, {bodies} bodies linted, {} findings", edit.file.display(), found.len());
            if matches!(edit.how, How::Text(_)) {
                println!("== {}", edit.file.display());
                print(&found);
            }
            whole &= all_linted(&engine);
        }
    }
    whole & random_edits(args, &mut engine, vfs, files)
}

/// `--random N`: N edits to random workspace files in this process, each checked, with the process's memory every 25.
/// An edit puts a statement in a function's body, adds one with an unwrap (a finding), adds a function, or puts the file
/// back as it was on disk. Only memory is measured, not that the answer is right: `props.rs` does that.
fn random_edits(args: &Args, engine: &mut Engine, vfs: &Vfs, files: &[FileId]) -> bool {
    let mut state = args.seed.max(1);
    let mut next = |n: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % n as u64) as usize
    };
    let original: Vec<(FileId, String)> = files
        .iter()
        .filter_map(|&f| {
            let path: &Path = vfs.file_path(f).as_path()?.as_ref();
            Some((f, std::fs::read_to_string(path).ok()?))
        })
        .filter(|(_, text)| text.find("fn ").is_some_and(|f| text[f..].contains('{')))
        .collect();
    let mut current: Vec<String> = original.iter().map(|(_, text)| text.clone()).collect();
    let (mut whole, mut slowest, start) = (true, 0.0_f64, Instant::now());
    for n in 0..args.random {
        let i = next(original.len());
        let text = &mut current[i];
        let body = text.find("fn ").and_then(|f| text[f..].find('{').map(|b| f + b + 1)).expect("a function");
        match next(4) {
            0 => text.insert_str(body, &format!(" let _nagz_hir_edit = {n};")),
            1 => text.insert_str(body, " Some(1u8).unwrap();"),
            2 => text.push_str(&format!("\nfn __nagz_hir_edit_{n}() {{}}\n")),
            _ => text.clone_from(&original[i].1),
        }
        let t = Instant::now();
        engine.change([(original[i].0, text.clone())]);
        let found = engine.check();
        slowest = slowest.max(t.elapsed().as_secs_f64());
        whole &= all_linted(engine);
        if (n + 1) % 25 == 0 {
            eprintln!("nagz-hir: random edit {}: {} findings, RSS {}, peak {}", n + 1, found.len(), rss(), peak());
        }
    }
    eprintln!("nagz-hir: {} random edits in {:.1} s, the slowest {slowest:.2} s", args.random, start.elapsed().as_secs_f64());
    whole
}

/// Names what rust-analyzer panicked on.
fn all_linted(engine: &Engine) -> bool {
    let failures = engine.failures();
    failures.iter().for_each(|what| eprintln!("nagz-hir: not linted: {what}"));
    failures.is_empty()
}

fn peak() -> String {
    status("VmHWM")
}

/// The memory the process holds now.
fn rss() -> String {
    status("VmRSS")
}

fn status(field: &str) -> String {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| s.lines().find(|l| l.starts_with(field)).map(|l| l.split_whitespace().nth(1).unwrap_or("?").to_owned()))
        .map_or_else(|| "?".to_owned(), |kb| format!("{:.2} GB", kb.parse::<f64>().unwrap_or(0.0) / 1_048_576.0))
}

fn workspace_files(vfs: &Vfs, root: &Path) -> Vec<FileId> {
    let target = root.join("target");
    let mut files: Vec<(String, FileId)> = vfs
        .iter()
        .filter_map(|(id, path)| {
            let p = path.as_path()?;
            let p: &Path = p.as_ref();
            (p.starts_with(root) && !p.starts_with(&target) && p.extension().is_some_and(|e| e == "rs"))
                .then(|| (p.display().to_string(), id))
        })
        .collect();
    files.sort();
    files.into_iter().map(|(_, id)| id).collect()
}

fn print(found: &BTreeSet<Finding>) {
    for (path, line, col, lint, message) in found {
        let level = if *lint == "unused_must_use" { "error" } else { "warning" };
        println!("{level}: {message}\n  --> {path}:{line}:{col}\n   = note: `{lint}`\n");
    }
    eprintln!("nagz-hir: {} findings", found.len());
}
