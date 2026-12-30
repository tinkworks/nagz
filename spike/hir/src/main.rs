//! Type-level lints on rust-analyzer's `ra_ap_hir` (tinkworks/nagz#3, #19), printed the way nagz prints, so
//! `scripts/scoreboard.py`'s reader takes them. The lints and the incremental check are in `engine.rs`.
//!
//! `nagz-hir-spike <workspace root> [--threads N] [--edit <file> [--with <new text> | --body]].. [--times N]`: loads
//! the workspace, lints it and prints the findings, with the time of each phase on stderr. Each `--edit` then changes
//! a file in memory and checks again: to the text of another file, or N times by a statement in its first function
//! (`--body`) or by a new function. After an edit `--with` a text the findings are printed again, after a line `== `
//! and the file. What rust-analyzer panics on is named on stderr, and the exit code is then 3.
//!
//! `--facts <index> build|check|update|verify` keeps the answers in a file (tinkworks/nagz#9, `engine/facts.rs`): makes the
//! index, checks the workspace as it is now with it and no engine, brings it up to date, or does that and compares it with a
//! new one.
//!
//! `--doc-links [--private-items]` and `--index [--layouts <directory>]` are two other experiments, in `doclinks.rs` and
//! `index.rs`. `--index` checks `clippy::large_enum_variant` too (`large_enum.rs`), with the sizes of std's types that rustc
//! gave once for the toolchain (`layouts.rs`): they are kept in the directory, `nagz-hir` in cargo's target directory by default.
//!
//! `--errors [--target TRIPLE] [--no-default-features] [--cargo-config FILE] [--cfg NAME]..` prints the compile errors that
//! the workspace has on that target instead (`errors.rs`), and again for each `--overlay DIR`: the workspace with the files
//! of DIR in place of its own, in the same process. `--cargo-config` and `--cfg` say what `cargo --config FILE` would:
//! rust-analyzer asks for rustc's `cfg`s without the file, so a `--cfg` of its flags is given here too. The exit code is 1
//! when there are errors, and 3 when some couldn't be printed or a module couldn't be checked.

#![deny(unsafe_code)]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Instant;

use engine::facts::scripts::Inputs;
use engine::{Engine, Finding};
use ide_db::RootDatabase;
use ide_db::base_db::SourceDatabase;
use ra_ap_cfg::{CfgAtom, CfgDiff};
use ra_ap_hir as hir;
use ra_ap_hir::Semantics;
use ra_ap_ide_db as ide_db;
use ra_ap_load_cargo::{LoadCargoConfig, ProcMacroServerChoice, load_workspace};
use ra_ap_project_model::{
    CargoConfig, CargoFeatures, CfgOverrides, ProjectManifest, ProjectWorkspace, ProjectWorkspaceKind, RustLibSource,
};
use ra_ap_syntax::ast::HasName;
use ra_ap_syntax::{AstNode, ast};
use ra_ap_vfs::{FileId, Vfs, VfsPath};

/// The bytes the process holds now, counted by the allocator: what `--random` reports, and `engine/props.rs` tests.
#[global_allocator]
static ALLOCATOR: &stats_alloc::StatsAlloc<std::alloc::System> = &stats_alloc::INSTRUMENTED_SYSTEM;

fn live_bytes() -> usize {
    // A reallocation is counted in both of these already.
    let stats = ALLOCATOR.stats();
    stats.bytes_allocated.saturating_sub(stats.bytes_deallocated)
}

mod doclinks;
mod engine;
mod errors;
mod facts_run;
mod index;
mod large_enum;
mod layouts;

struct Args {
    root: PathBuf,
    threads: usize,
    times: usize,
    doc_links: bool,
    private_items: bool,
    index: bool,
    facts: Option<(PathBuf, Facts)>,
    errors: bool,
    target: Option<String>,
    no_default_features: bool,
    cargo_config: Option<PathBuf>,
    cfgs: Vec<String>,
    overlays: Vec<PathBuf>,
    /// Where the layouts of std's types are kept.
    layouts: Option<PathBuf>,
    edits: Vec<Edit>,
    /// `--random N [--seed S]`: N edits to random files of the workspace, one process.
    random: usize,
    /// `--types K`: how many types of other lengths each random edit puts in.
    types: usize,
    /// `--slack MB` (0: before every check) and `--no-prune`: when the engine prunes, see `Engine::prune_over`.
    slack: Option<usize>,
    seed: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Facts {
    Build,
    Check,
    Update,
    Verify,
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
        "usage: nagz-hir-spike <root> [--threads N] [--edit <file> [--with <file> | --body]].. [--times N] [--random N [--seed S] [--types K] [--slack MB | --no-prune]] [--facts <index> build|check|update|verify]",
    )?;
    let root = std::fs::canonicalize(&root).map_err(|e| format!("{root}: {e}"))?;
    let mut out = Args {
        root,
        threads: 1,
        times: 3,
        doc_links: false,
        private_items: false,
        index: false,
        facts: None,
        errors: false,
        target: None,
        no_default_features: false,
        cargo_config: None,
        cfgs: Vec::new(),
        overlays: Vec::new(),
        layouts: None,
        edits: Vec::new(),
        random: 0,
        types: 1,
        slack: Some(engine::SLACK),
        seed: 1,
    };
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or(format!("{arg} needs a value"));
        let number = |v: String| v.parse::<usize>().map_err(|e| format!("{arg} {v}: {e}"));
        match arg.as_str() {
            "--threads" => out.threads = number(value()?)?,
            "--random" => out.random = number(value()?)?,
            "--types" => out.types = number(value()?)?.max(1),
            "--slack" => out.slack = Some(number(value()?)? << 20),
            "--no-prune" => out.slack = None,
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
            "--facts" => {
                let (file, what) = (value()?, value()?);
                let what = match what.as_str() {
                    "build" => Facts::Build,
                    "check" => Facts::Check,
                    "update" => Facts::Update,
                    "verify" => Facts::Verify,
                    _ => return Err(format!("--facts {file} {what}: build, check, update or verify")),
                };
                out.facts = Some((file.into(), what));
            }
            "--errors" => out.errors = true,
            "--target" => out.target = Some(value()?),
            "--no-default-features" => out.no_default_features = true,
            "--cargo-config" => {
                let file = value()?;
                out.cargo_config = Some(std::fs::canonicalize(&file).map_err(|e| format!("{file}: {e}"))?);
            }
            "--cfg" => out.cfgs.push(value()?),
            "--overlay" => out.overlays.push(value()?.into()),
            "--layouts" => out.layouts = Some(value()?.into()),
            _ => return Err(format!("unknown argument {arg}")),
        }
    }
    if out.facts.is_some() && (out.errors || out.doc_links || out.index || out.random > 0 || !out.edits.is_empty() || out.layouts.is_some())
    {
        return Err("--facts takes no --errors, --doc-links, --index, --layouts, --random or --edit".into());
    }
    let build = out.target.is_some() || out.no_default_features || out.cargo_config.is_some() || !out.cfgs.is_empty();
    if !out.errors && (build || !out.overlays.is_empty()) {
        return Err("--target, --no-default-features, --cargo-config, --cfg and --overlay go with --errors".into());
    }
    if out.errors && (out.doc_links || out.index || out.random > 0 || !out.edits.is_empty() || out.layouts.is_some()) {
        return Err("--errors takes no --doc-links, --index, --layouts, --random or --edit".into());
    }
    Ok(out)
}

/// An error the user can act on: said, and exit code 2.
fn fail(what: &str) -> ! {
    eprintln!("nagz-hir: {what}");
    std::process::exit(2)
}

fn main() {
    let args = args().unwrap_or_else(|e| {
        eprintln!("nagz-hir: {e}");
        std::process::exit(2);
    });
    let root = args.root.clone();
    let start = Instant::now();
    let conf = ["clippy.toml", ".clippy.toml"].iter().find_map(|name| std::fs::read_to_string(root.join(name)).ok());
    engine::enum_variant_size(&conf.unwrap_or_default());
    let mut facts = args.facts.as_ref().map(|(file, what)| facts_run::Run::new(&root, file, *what));
    // `check` has no use for an engine, nor has an index that is up to date.
    if let Some(run) = &mut facts
        && let Some(code) = run.without_engine()
    {
        std::process::exit(code);
    }
    // `--doc-links`: rustdoc's crates, as `cargo doc --workspace` builds them: libraries and binaries, no tests, no
    // `cfg(test)`.
    let doc_links = args.doc_links;
    let cargo = CargoConfig {
        all_targets: !doc_links,
        set_test: !doc_links,
        features: CargoFeatures::Selected { features: vec![], no_default_features: args.no_default_features },
        target: args.target.clone(),
        config_path: args.cargo_config.clone().map(ra_ap_paths::AbsPathBuf::assert_utf8),
        cfg_overrides: CfgOverrides {
            global: CfgDiff::new(args.cfgs.iter().map(|c| cfg_atom(c)).collect(), Vec::new()),
            ..CfgOverrides::default()
        },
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
    // As `load_workspace_at` does, but a build script that failed is kept: its output is then missing.
    let found = |what: &dyn std::fmt::Display, e: &dyn std::fmt::Display| -> ! { fail(&format!("{what}: {e}")) };
    let manifest = ProjectManifest::discover_single(&ra_ap_paths::AbsPathBuf::assert_utf8(root.clone()))
        .unwrap_or_else(|e| found(&root.display(), &e));
    let mut workspace = ProjectWorkspace::load(manifest, &cargo, &|_| {}).unwrap_or_else(|e| found(&root.display(), &e));
    let mut not_linted = Vec::new();
    let scripts = workspace.run_build_scripts(&cargo, &|_| {}).unwrap_or_else(|e| found(&"build scripts", &e));
    let failed =
        scripts.error().map(|e| format!("a build script failed, so what it writes is missing: {}", e.lines().next().unwrap_or("")));
    not_linted.extend(failed);
    // A crate root rust-analyzer can't read isn't a crate for it: no file of the vfs, so the loop below never sees it.
    let roots = crate_roots(&workspace);
    let outside = outside(&workspace, &root);
    let layouts = args.layouts.clone().unwrap_or_else(|| target_directory(&workspace, &root).join("nagz-hir"));
    workspace.set_build_scripts(scripts);
    let mut inputs = Inputs::default();
    if facts.is_some() {
        not_linted.extend(read_by_scripts(&workspace, &root, &mut inputs));
    }
    let not_built = not_built(&workspace);
    let known_cfgs = !workspace.rustc_cfg.is_empty();
    if let Some(target) = args.target.as_ref().filter(|_| !known_cfgs) {
        fail(&format!("rustc gives no cfg for the target {target}"));
    }
    let std_missing = workspace.sysroot.is_rust_lib_src_empty();
    if args.errors && std_missing {
        fail("no source of the standard library: every use of it would be an error (`rustup component add rust-src`)");
    }
    let (mut db, vfs, _proc) = load_workspace(workspace, &cargo.extra_env, &load).unwrap_or_else(|e| found(&root.display(), &e));
    eprintln!("nagz-hir: load {:.2} s, peak RSS {}", start.elapsed().as_secs_f64(), peak());

    let files = workspace_files(&vfs, &root);
    // A folder in no package of its own is found in a workspace above it, which has none of its files: nothing to lint.
    if files.is_empty() && !roots.iter().any(|r| r.starts_with(&root)) {
        fail(&format!("{}: no crate of the workspace is in it", root.display()));
    }
    // rust-analyzer reads a file that isn't UTF-8 with its bad bytes replaced, and one it can't read as empty or not at all.
    let paths = files.iter().map(|&file| PathBuf::from(vfs.file_path(file).to_string())).chain(roots);
    not_linted.extend(paths.filter_map(|path| unread(&path, &root)));
    not_linted.sort();
    not_linted.dedup();
    if args.errors {
        std::process::exit(compile_errors(&args, &mut db, &vfs, &files, &not_built, &not_linted));
    }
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
            large_enums(&sema, &vfs, &root, &files, &layouts, &mut found);
            eprintln!("nagz-hir: peak RSS {}", peak());
            print(&found);
        });
        return;
    }
    if let Some(run) = facts {
        let engine = engine_of(&args, db, &vfs, &files);
        std::process::exit(run.with_engine(engine, &not_linted, &outside, &inputs));
    }
    if !lint(&args, db, &vfs, &files, &not_linted) {
        eprintln!("nagz-hir: not everything was linted");
        std::process::exit(3);
    }
}

/// `name` or `key="value"`, as rustc's `--cfg` takes it.
fn cfg_atom(cfg: &str) -> CfgAtom {
    match cfg.split_once('=') {
        Some((key, value)) => CfgAtom::KeyValue { key: hir::Symbol::intern(key), value: hir::Symbol::intern(value.trim_matches('"')) },
        None => CfgAtom::Flag(hir::Symbol::intern(cfg)),
    }
}

/// `--errors`: prints them, and again after each edit. The exit code: 0 none, 1 some, 3 not everything was checked.
fn compile_errors(
    args: &Args,
    db: &mut RootDatabase,
    vfs: &Vfs,
    files: &[FileId],
    not_built: &BTreeSet<PathBuf>,
    not_checked: &[String],
) -> i32 {
    engine::one_source_root(db, |file| files.contains(&file));
    let names: std::collections::HashMap<FileId, String> = files.iter().map(|&f| (f, shown(vfs, &args.root, f))).collect();
    let (mut any, mut whole) = (false, not_checked.is_empty());
    not_checked.iter().for_each(|what| eprintln!("nagz-hir: not checked: {what}"));
    let mut pass = |db: &RootDatabase, what: &str| {
        let t = Instant::now();
        let errors = errors::check(db, args.threads, &|f| names.get(&f).cloned(), &|root| {
            not_built.contains(Path::new(&vfs.file_path(root).to_string()))
        });
        let secs = t.elapsed().as_secs_f64();
        eprintln!("nagz-hir: {what}: {secs:.2} s, {} modules, {} threads, peak RSS {}", errors.modules, args.threads, peak());
        errors.failed.iter().for_each(|f| eprintln!("nagz-hir: not checked: {f}"));
        if errors.follow > 0 {
            eprintln!("nagz-hir: {} more that may only follow from a name that names nothing", errors.follow);
        }
        for &file in &errors.elsewhere {
            eprintln!("nagz-hir: errors not printed: in {}, which isn't a file of the workspace's own", vfs.file_path(file));
        }
        // Held back with no name to blame: what is wrong first is somewhere this doesn't look.
        whole &= errors.elsewhere.is_empty() && (errors.follow == 0 || !errors.found.is_empty());
        any |= !errors.found.is_empty();
        whole &= errors.failed.is_empty() && errors.modules > 0;
        print(&errors.found);
    };
    pass(db, "errors");
    let mut original: Vec<(FileId, String)> = Vec::new();
    for dir in &args.overlays {
        let mut texts: std::collections::BTreeMap<FileId, String> = original.drain(..).collect();
        let before = texts.clone();
        for (&file, name) in &names {
            let new = dir.join(name);
            if new.is_file() {
                let text = std::fs::read_to_string(&new).unwrap_or_else(|e| fail(&format!("{}: {e}", new.display())));
                let own = before.get(&file).cloned().unwrap_or_else(|| db.file_text(file).text(db).to_string());
                original.push((file, own));
                texts.insert(file, text);
            }
        }
        let shown = dir.display();
        if original.is_empty() {
            fail(&format!("--overlay {shown}: holds no file of the workspace"));
        }
        let mut change = ide_db::base_db::FileChange::default();
        texts.into_iter().for_each(|(file, text)| change.change_file(file, Some(text)));
        change.apply(db);
        println!("== {shown}");
        pass(db, &format!("{} files of {shown}", original.len()));
    }
    if whole { i32::from(any) } else { 3 }
}

/// A file's path under the root.
fn shown(vfs: &Vfs, root: &Path, file: FileId) -> String {
    let path = vfs.file_path(file).to_string();
    Path::new(&path).strip_prefix(root).expect("under the root").display().to_string()
}

/// `clippy::large_enum_variant`, with the layouts kept in `dir`.
fn large_enums(sema: &Semantics<'_, RootDatabase>, vfs: &Vfs, root: &Path, files: &[FileId], dir: &Path, found: &mut BTreeSet<Finding>) {
    let t = Instant::now();
    let mut facts = layouts::Facts::open(root, dir).unwrap_or_else(|e| fail(&e));
    let checked = large_enum::check(sema, files, &mut facts).unwrap_or_else(|e| fail(&e));
    for node in &checked.large {
        let message = "large size difference between variants".to_owned();
        index::report(sema, node, "clippy::large_enum_variant", message, found, vfs, root);
    }
    // clippy reports these in the macro; `report` has no place for them.
    let in_macros = checked.large.iter().filter(|node| sema.original_range_opt(node).is_none());
    let in_macros = in_macros.map(|node| (node.clone(), "it is too large, and a macro's own definition writes it".to_owned()));
    let unknown: Vec<_> = checked.unknown.iter().cloned().chain(in_macros).collect();
    for (node, why) in &unknown {
        let name = ast::Enum::cast(node.clone()).and_then(|e| e.name());
        let range = sema.original_range(name.as_ref().map_or(node, |name| name.syntax()));
        let file = range.file_id.file_id(sema.db);
        let text = sema.parse_guess_edition(file).syntax().text().to_string();
        let line = text[..usize::from(range.range.start())].matches('\n').count() + 1;
        let path = vfs.file_path(file).to_string();
        let path = Path::new(&path).strip_prefix(root).unwrap_or(Path::new(&path)).display().to_string();
        eprintln!("nagz-hir: large_enum_variant: unknown: {path}:{line}: {why}");
    }
    eprintln!(
        "nagz-hir: large_enum_variant {} enums {:.2} s, {} unknown; layouts: {} kept, {} probed in {} runs of rustc",
        checked.enums,
        t.elapsed().as_secs_f64(),
        unknown.len(),
        facts.len(),
        facts.probed,
        facts.runs
    );
}

fn engine_of(args: &Args, db: RootDatabase, vfs: &Vfs, files: &[FileId]) -> Engine {
    let name = |&f: &FileId| {
        let path = vfs.file_path(f).to_string();
        (f, Path::new(&path).strip_prefix(&args.root).expect("under the root").display().to_string())
    };
    Engine::new(db, files.iter().map(name), args.threads)
}

/// Returns whether everything could be linted, each time.
fn lint(args: &Args, db: RootDatabase, vfs: &Vfs, files: &[FileId], not_linted: &[String]) -> bool {
    let mut engine = engine_of(args, db, vfs, files);
    engine.prune_over(args.slack);
    let t = Instant::now();
    let found = engine.check();
    let (crates, bodies, secs) = (engine.crates().len(), engine::linted(), t.elapsed().as_secs_f64());
    eprintln!("nagz-hir: first pass {secs:.2} s, {} threads, {crates} crates, {bodies} bodies", args.threads);
    eprintln!("nagz-hir: peak RSS {}", peak());
    print(&found);
    not_linted.iter().for_each(|what| eprintln!("nagz-hir: not linted: {what}"));
    let mut whole = all_linted(&engine) && not_linted.is_empty();
    for edit in &args.edits {
        let shown = edit.file.display();
        let path = std::fs::canonicalize(args.root.join(&edit.file)).unwrap_or_else(|e| fail(&format!("--edit {shown}: {e}")));
        let vpath = VfsPath::from(ra_ap_paths::AbsPathBuf::assert_utf8(path.clone()));
        let Some((file, _)) = vfs.file_id(&vpath) else { fail(&format!("--edit {shown}: not a file of the workspace")) };
        let mut text = std::fs::read_to_string(&path).unwrap_or_else(|e| fail(&format!("--edit {shown}: {e}")));
        let times = if matches!(edit.how, How::Text(_)) { 1 } else { args.times };
        for n in 0..times {
            match &edit.how {
                How::Text(new) => {
                    text = std::fs::read_to_string(new).unwrap_or_else(|e| fail(&format!("--with {}: {e}", new.display())));
                }
                How::Body => {
                    let body = text.find("fn ").and_then(|f| text[f..].find('{').map(|b| f + b + 1));
                    let Some(body) = body else { fail(&format!("--body {shown}: no function in it")) };
                    text.insert_str(body, &format!(" let _nagz_hir_edit = {n};"));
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

/// `--random N`: N edits to random workspace files in this process, each checked, with the memory every 25. Each edit
/// replaces what the last one put in that file with something of another type (an array of another length, a parameter of
/// another type), adds an `unwrap` (a finding) or puts the file back as it was on disk, so the edits differ in their types,
/// not only in their text. Only memory and time are measured, not that the answer is right: `props.rs` does that.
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
        let marker = |kind: usize, n: usize| match kind {
            0 => {
                let one = |n: usize| {
                    format!(
                        "let _: (Option<[u8; {n}]>, Result<[u16; {n}], &'static [u8; {m}]>, Box<dyn Fn([u8; {n}]) -> [u16; {m}]>) = loop {{}};",
                        m = n + 7
                    )
                };
                let types: String = (0..args.types).map(|k| one(n * args.types + k)).collect::<Vec<_>>().join(" ");
                format!(" /*nagz-hir*/ {types} /*end*/")
            }
            _ => " /*nagz-hir*/ Some(1u8).unwrap(); /*end*/".to_owned(),
        };
        // What an earlier edit put in a function's body, or after the file.
        let drop_marker = |text: &mut String| {
            if let Some(from) = text.find(" /*nagz-hir*/") {
                let to = text[from..].find("/*end*/").map_or(from, |e| from + e + "/*end*/".len());
                text.replace_range(from..to, "");
            }
        };
        let item = |n: usize| {
            format!(
                "\n/*nagz-hir-item*/ struct NagzHir{n}<T>(T); impl<T> NagzHir{n}<T> {{ fn m(&self) -> [u16; {n}] {{ loop {{}} }} }} fn __nagz_hir_edit(_: NagzHir{n}<[u8; {n}]>) {{}} /*end*/\n"
            )
        };
        match next(4) {
            0 => {
                drop_marker(text);
                let body = text.find("fn ").and_then(|f| text[f..].find('{').map(|b| f + b + 1)).expect("a function");
                text.insert_str(body, &marker(0, n + 1));
            }
            1 => {
                drop_marker(text);
                let body = text.find("fn ").and_then(|f| text[f..].find('{').map(|b| f + b + 1)).expect("a function");
                text.insert_str(body, &marker(1, n));
            }
            2 => {
                if let Some(from) = text.find("\n/*nagz-hir-item*/") {
                    let to = text[from..].find("/*end*/\n").map_or(from, |e| from + e + "/*end*/\n".len());
                    text.replace_range(from..to, "");
                }
                text.push_str(&item(n));
            }
            _ => text.clone_from(&original[i].1),
        }
        let t = Instant::now();
        engine.change([(original[i].0, text.clone())]);
        let found = engine.check();
        slowest = slowest.max(t.elapsed().as_secs_f64());
        whole &= all_linted(engine);
        if (n + 1) % 25 == 0 {
            let mb = |b: usize| b as f64 / 1_048_576.0;
            eprintln!(
                "nagz-hir: random edit {}: {} findings, live {:.0} MB, RSS {}, {} prunes, {} skipped",
                n + 1,
                found.len(),
                mb(live_bytes()),
                rss(),
                engine.pruned(),
                engine.skipped()
            );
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

/// Where cargo builds the workspace.
fn target_directory(workspace: &ProjectWorkspace, root: &Path) -> PathBuf {
    match &workspace.kind {
        ProjectWorkspaceKind::Cargo { cargo, .. } => AsRef::<Path>::as_ref(cargo.target_directory()).to_owned(),
        _ => root.join("target"),
    }
}

/// What the build scripts read, of every package. Returns those of which that isn't known.
fn read_by_scripts(workspace: &ProjectWorkspace, root: &Path, inputs: &mut Inputs) -> Vec<String> {
    let ProjectWorkspaceKind::Cargo { cargo, .. } = &workspace.kind else { return Vec::new() };
    let target = target_directory(workspace, root);
    let built = cargo.build_directory().map_or_else(|| target.clone(), |d| AsRef::<Path>::as_ref(d).to_owned());
    let mut unknown = Vec::new();
    for package in workspace.to_roots() {
        let mut paths = package.include.iter().map(AsRef::<Path>::as_ref);
        let Some(dir) = paths.next() else { continue };
        // Beside the package's directory it has the parents of its targets, and the `OUT_DIR` if a script ran.
        let outs: BTreeSet<&Path> = paths.filter(|p| p.ends_with("out") && (p.starts_with(&target) || p.starts_with(&built))).collect();
        let local = cargo.packages().any(|p| cargo[p].is_local && Path::new(cargo[p].manifest.as_str()).parent() == Some(dir));
        unknown.extend(outs.into_iter().filter_map(|out| inputs.of_script(root, dir, local, out).err()));
    }
    unknown
}

/// The directories of the packages that aren't under the root and come by a path, not from a registry or a git repository.
fn outside(workspace: &ProjectWorkspace, root: &Path) -> Vec<PathBuf> {
    let ProjectWorkspaceKind::Cargo { cargo, .. } = &workspace.kind else { return Vec::new() };
    let local = cargo.packages().filter(|&p| cargo[p].is_local);
    let dirs = local.filter_map(|p| Path::new(cargo[p].manifest.as_str()).parent().map(Path::to_owned));
    dirs.filter(|dir| !dir.starts_with(root)).collect::<BTreeSet<_>>().into_iter().collect()
}

/// The root file of each target of the workspace's own packages.
fn crate_roots(workspace: &ProjectWorkspace) -> Vec<PathBuf> {
    let ProjectWorkspaceKind::Cargo { cargo, .. } = &workspace.kind else { return Vec::new() };
    let members = cargo.packages().filter(|&p| cargo[p].is_member);
    members.flat_map(|p| cargo[p].targets.iter().map(|&t| Path::new(cargo[t].root.as_str()).to_owned())).collect()
}

/// The root files of targets that cargo leaves out, since a feature in their `required-features` is off.
fn not_built(workspace: &ProjectWorkspace) -> BTreeSet<PathBuf> {
    let ProjectWorkspaceKind::Cargo { cargo, .. } = &workspace.kind else { return BTreeSet::new() };
    let targets = cargo.packages().filter(|&p| cargo[p].is_member).flat_map(|p| cargo[p].targets.iter().map(move |&t| (p, t)));
    targets
        .filter(|&(p, t)| cargo[t].required_features.iter().any(|f| !cargo[p].active_features.contains(f)))
        .map(|(_, t)| Path::new(cargo[t].root.as_str()).to_owned())
        .collect()
}

/// Why a file that rust-analyzer lints (or would) can't be read as the source it is, if it can't.
fn unread(path: &Path, root: &Path) -> Option<String> {
    let problem = match std::fs::read(path) {
        Ok(bytes) if std::str::from_utf8(&bytes).is_ok() => return None,
        Ok(_) => "isn't UTF-8".to_owned(),
        Err(e) => format!("can't be read: {e}"),
    };
    Some(format!("{} {problem}", path.strip_prefix(root).unwrap_or(path).display()))
}

/// Whether it is a code of rustc's, `E0308`.
fn is_code(lint: &str) -> bool {
    lint.strip_prefix('E').is_some_and(|n| n.len() == 4 && n.bytes().all(|b| b.is_ascii_digit()))
}

fn print(found: &BTreeSet<Finding>) {
    for (path, line, col, lint, message) in found {
        let error = *lint == "unused_must_use" || lint.starts_with("ra::") || is_code(lint);
        let level = if error { "error" } else { "warning" };
        println!("{level}: {message}\n  --> {path}:{line}:{col}\n   = note: `{lint}`\n");
    }
    eprintln!("nagz-hir: {} findings", found.len());
}
