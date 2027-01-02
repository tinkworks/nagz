//! `nagz [root] [--message-format human|json|short] [--cache FILE [--cache-max-age DAYS] [--cache-max-size MIB]] [--threads N] [--base REV] [--preview LINT|all].. [--check-cfg-off] [--force-warn LINT].. [--skip PATH].. [-D warnings] [-W|-A|-D|-F LINT]..`
//! `nagz [root] [--features F].. [--all-features] [--no-default-features] [--target T].. [-p NAME].. [--workspace [--exclude NAME]..] [--lib] [--bins] [--bin NAME].. [--tests] [--examples] [--benches] [--all-targets] [--profile NAME|--release] [--locked] [the options above, but --base and --check-cfg-off]`
//! `nagz [root] --config-set FILE [the options above, but cargo's, --base and --check-cfg-off]`
//! `nagz [root] --fix [--allow-dirty] [--allow-no-vcs] [the options above]`
//! `nagz [root] --types [--max-memory MIB] [the options above, but --base and --skip]`
//! `nagz [root] --doc-links [--document-private-items] [--package NAME].. [-D warnings]`
//! `nagz --version`
//!
//! Without `root`, the current directory.
//! Lints every Rust file under `root` at the levels of its root `Cargo.toml` and prints what it
//! finds in clippy's shape, then one line of timings on stderr. With `--base REV`, `root` is in a git
//! checkout: it lints only what the working tree's change since the merge base of `REV` and `HEAD`
//! reaches, on both sides, and prints only the findings the change adds. `--force-warn`
//! reports every place a lint fires, one an attribute allows too, as rustc's flag of that name. `-D warnings` puts what is
//! at warn at deny, as `cargo clippy -- -D warnings` does: an attribute that sets `warnings` still decides, and so does a
//! later `-W`, `-A` or `-F` of it. `-W`, `-A`, `-D` and `-F` set the level of a lint or a group (`-W clippy::pedantic`) after the manifest's and before attributes.
//!
//! It checks the lints that are proven as correct as clippy's, and those in preview that `[workspace.metadata.nagz]` in the
//! root's `Cargo.toml` or `--preview` names. No level turns one in preview on.
//! Of code that a `cfg` is known to leave out of `cargo clippy --workspace --all-targets` on this machine it says nothing, unless
//! `check-cfg-off = true` in that table or `--check-cfg-off` asks for it.
//!
//! With one of cargo's flags (`--features` to `--locked`), it lints what `cargo clippy` with these flags compiles in `root`, and
//! nothing else, at the levels that it has there. Without any, it is as with `--workspace --all-targets`, but code of which nagz can't
//! tell whether that run has it is linted too. `--config-set` names a TOML file with such flags under a name each: each
//! configuration is linted in one run, and a finding is printed once with the names of those that have it.
//!
//! `--skip` leaves out the files at a path from `root` that no crate of the workspace is seen to load.
//! So does `skip` in nagz's table of the root's `Cargo.toml`.
//!
//! With `--cache`, what a file's bytes and levels gave before is taken from `FILE`, and what is new is added. What no run has used
//! for `--cache-max-age` days (14) goes, but not the newest set of its levels and version of nagz; then the least recently used
//! goes until the file has at most `--cache-max-size` MiB (32). A file that isn't a cache of nagz is left as it is.
//!
//! With `--types`, in a build with the `types` feature, `unwrap_used`, `expect_used`, `disallowed_macros`, `disallowed_methods`, `disallowed_types`, `map_unwrap_or`, `modulo_one`,
//! `chars_next_cmp` and `chars_last_cmp` are answered with the types of the workspace, which it loads, in place of the syntax. To `approx_constant`,
//! `cmp_null`, `default_instead_of_iter_empty`, `explicit_write`, `manual_c_str_literals`, `needless_parens_on_range_literals`,
//! `useless_concat`, `zero_ptr` and the six on the format string of `print!` and `write!` it adds what macros make. No level is another,
//! and none of the lints is on for it.
//! `absurd_extreme_comparisons`, `await_holding_lock`, `await_holding_refcell_ref`, `bad_bit_mask`, `erasing_op`, `identity_op`,
//! `impossible_comparisons`, `ineffective_bit_mask`, `is_digit_ascii_radix`, `iter_nth_zero`, `iter_skip_zero`, `iterator_step_by_zero`,
//! `manual_map`, `manual_range_contains`, `min_max`, `out_of_bounds_indexing`, `redundant_comparisons`, `repeat_once`,
//! `reversed_empty_ranges`, `suspicious_splitn`, `unneeded_struct_pattern` and `zero_divided_by_zero` are checked with it alone.
//!
//! With `--fix` it first writes what clippy would for the findings whose suggestion is machine-applicable, as `cargo clippy --fix`
//! does, and prints what is left. With `--base` those are the findings that the change adds. It refuses a tree with changes that aren't committed, unless `--allow-dirty` says otherwise, and one that git
//! doesn't have, unless `--allow-no-vcs` does. A file that the edits would leave not parsing is left as it is.
//!
//! With `--doc-links`, in a build with the `types` feature, it prints instead what `cargo doc` reports of the links in
//! the workspace's docs.
//!
//! The `clippy.toml` of a package is the one that clippy reads: the nearest from the package up to the top of the file system,
//! above `root` too, or from `CLIPPY_CONF_DIR` when that is set.
//!
//! `RUSTFLAGS` gives levels before the arguments here, as cargo hands them to clippy, and `--cap-lints` there caps every level.
//! With `--doc-links` it gives none.
//!
//! `CARGO_BUILD_TARGET` counts for a `cfg_attr` that sets a level on some targets, as cargo reads it.
//!
//! Exit codes: 0 nothing at deny, 1 a finding at deny, 2 a bad argument (a root with no Rust file and a `CLIPPY_CONF_DIR` that names nothing are two), 3 git couldn't
//! answer, 4 nothing at deny, but something of a crate wasn't checked, or not as clippy would have: a finding that hangs on a `cfg` which nagz can't evaluate in a run with cargo's flags, a file that can't be read,
//! nests too deep or is outside of the tree, one that `--fix` couldn't fix, a `mod` with no file, a `Cargo.toml` or `clippy.toml` that cargo or clippy
//! refuses, a lint that a manifest or the command line names at deny and nagz doesn't check, or no lint on at all. What they only
//! warn about is a warning on stderr. With `--doc-links`: 0, 1, 2 (a build without the feature too), 4 the workspace can't be
//! loaded, so nothing was checked, 5 part of it can't be resolved, so the findings printed may not be right or all, whatever
//! their level.

use nagz::diagnostic::{self, Format};
use nagz::{
    Build, CONF_DIR, Cache, CacheFile, Config, Configuration, Dir, Fixes, Found, Limits, Lint, Report, Rustflags, Skip, conf_dir,
    configurations, fix, git, lint_builds, lint_change, lint_tree, read_rustflags, rustflags_from_env,
};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

/// musl's own allocator has one lock for all threads, and the releases for Linux are musl builds.
#[cfg(target_env = "musl")]
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// The command line.
#[derive(Default)]
struct Args {
    root: PathBuf,
    cache_file: Option<PathBuf>,
    limits: Limits,
    threads: Option<usize>,
    /// In bytes.
    max_memory: Option<u64>,
    config: Config,
    base: Option<String>,
    format: Format,
    doc_links: bool,
    types: bool,
    fix: bool,
    allow_dirty: bool,
    allow_no_vcs: bool,
    private_items: bool,
    /// What cargo's flags say.
    build: Build,
    config_set: Option<PathBuf>,
    /// A `--preview`, a `--check-cfg-off`, or a `-W`, `-A`, `-D` or `-F` of a lint or a group, which `--doc-links` doesn't read.
    levels: bool,
}

impl Args {
    /// Reads the arguments after the program's name: options and one directory, in any order. Whatever isn't right is an
    /// error: nagz would check something else than it was asked, and say it is fine.
    fn parse(mut args: impl Iterator<Item = String>) -> Result<Args, String> {
        let mut out = Args::default();
        let mut root = None;
        let mut limited = false;
        while let Some(arg) = args.next() {
            if out.build.take(&arg, &mut || args.next())? {
                continue;
            }
            let mut value = |what: &str| args.next().filter(|v| !v.starts_with('-')).ok_or_else(|| format!("{arg} needs {what}"));
            match arg.as_str() {
                "--cache" => out.cache_file = Some(value("a file")?.into()),
                "--cache-max-age" => {
                    let days = value("a number of days")?;
                    let days: u32 = days.parse().map_err(|_| format!("--cache-max-age {days}: not a number of days"))?;
                    out.limits.max_age = Duration::from_hours(24 * u64::from(days));
                    limited = true;
                }
                "--cache-max-size" => {
                    let size = value("a number of MiB")?;
                    let size: u32 = size.parse().map_err(|_| format!("--cache-max-size {size}: not a number of MiB"))?;
                    out.limits.max_bytes = u64::from(size) << 20;
                    limited = true;
                }
                "--threads" => {
                    let n = value("a number")?;
                    out.threads = Some(n.parse().map_err(|_| format!("--threads {n}: not a number"))?);
                }
                "--max-memory" => {
                    let size = value("a number of MiB")?;
                    let mib: u32 =
                        size.parse().ok().filter(|&n| n > 0).ok_or_else(|| format!("--max-memory {size}: not a number of MiB above 0"))?;
                    out.max_memory = Some(u64::from(mib) << 20);
                }
                "--force-warn" => {
                    let name = value("a lint")?;
                    out.config
                        .force_warn
                        .push(Lint::from_name(&name).ok_or_else(|| format!("--force-warn {name}: not a lint nagz ports"))?);
                }
                "--preview" => {
                    out.config.preview(&value("a lint, or `all`")?).map_err(|why| format!("--preview: {why}"))?;
                    out.levels = true;
                }
                "--check-cfg-off" => {
                    out.config.check_cfg_off = true;
                    out.levels = true;
                }
                "--skip" => out.config.skip.push(skipped_path(&value("a file or a directory")?)?),
                "--deny=warnings" => out.config.set_on_command_line("warnings", nagz::Level::Deny),
                "-D" | "--deny" | "-W" | "--warn" | "-A" | "--allow" | "-F" | "--forbid" => {
                    let name = value("a lint or a group")?;
                    refuse_unknown(&arg, &name)?;
                    let level = command_line_level(&arg);
                    out.config.set_on_command_line(&name, level);
                    out.levels |= !(name == "warnings" && level == nagz::Level::Deny);
                }
                // `-Wclippy::pedantic`, as rustc takes it.
                flag if flag.len() > 2 && flag.get(..2).is_some_and(|f| matches!(f, "-D" | "-W" | "-A" | "-F")) => {
                    let (letter, name) = flag.split_at(2);
                    refuse_unknown(letter, name)?;
                    let level = command_line_level(letter);
                    out.config.set_on_command_line(name, level);
                    out.levels |= !(name == "warnings" && level == nagz::Level::Deny);
                }
                "--message-format" => out.format = message_format(&value("human, json or short")?)?,
                format if format.starts_with("--message-format=") => out.format = message_format(&format["--message-format=".len()..])?,
                "--base" => out.base = Some(value("a revision")?),
                "--doc-links" => out.doc_links = true,
                "--types" => out.types = true,
                "--fix" => out.fix = true,
                "--allow-dirty" => out.allow_dirty = true,
                "--allow-no-vcs" => out.allow_no_vcs = true,
                "--document-private-items" => out.private_items = true,
                "--config-set" => out.config_set = Some(value("a file")?.into()),
                option if option.starts_with('-') => return Err(format!("unknown argument {option}")),
                _ if root.is_none() => root = Some(arg),
                _ => return Err(format!("{arg}: there is a directory already")),
            }
        }
        out.root = root.unwrap_or_else(|| ".".into()).into();
        if !out.root.is_dir() {
            return Err(format!("{}: not a directory", out.root.display()));
        }
        out.check(limited)?;
        Ok(out)
    }

    /// Whether the options go together; `limited` says that the cache has a limit.
    fn check(&self, limited: bool) -> Result<(), String> {
        if limited && self.cache_file.is_none() {
            return Err("--cache-max-age and --cache-max-size go with --cache".into());
        }
        if self.doc_links
            && (self.base.is_some()
                || self.cache_file.is_some()
                || !self.config.force_warn.is_empty()
                || !self.config.skip.is_empty()
                || self.levels)
        {
            return Err(
                "--doc-links reads the whole workspace: it takes no --base, --cache, --preview, --check-cfg-off, --force-warn, --skip, -W, -A, -D or -F of a lint"
                    .into(),
            );
        }
        if self.doc_links && self.format != Format::Human {
            return Err("--message-format goes with the lints, not with --doc-links".into());
        }
        if self.types && (self.base.is_some() || self.doc_links || !self.config.skip.is_empty()) {
            return Err("--types reads the whole workspace: it takes no --base, --doc-links or --skip".into());
        }
        if self.max_memory.is_some() && !self.types {
            return Err("--max-memory goes with --types".into());
        }
        if self.fix && self.doc_links {
            return Err("--fix fixes what the lints find: it takes no --doc-links".into());
        }
        if !self.fix && (self.allow_dirty || self.allow_no_vcs) {
            return Err("--allow-dirty and --allow-no-vcs go with --fix".into());
        }
        if !self.doc_links && self.private_items {
            return Err("--document-private-items goes with --doc-links".into());
        }
        self.check_build()
    }

    /// What cargo's flags and `--config-set` don't go with.
    fn check_build(&self) -> Result<(), String> {
        let given = self.build != Build::default();
        if self.doc_links {
            let packages = Build::of_packages(self.build.packages.clone());
            return if self.build == packages && self.config_set.is_none() {
                Ok(())
            } else {
                Err("of cargo's flags for what is compiled, --doc-links takes --package alone".into())
            };
        }
        if !given && self.config_set.is_none() {
            return Ok(());
        }
        if given && self.config_set.is_some() {
            return Err("--config-set has cargo's flags in its file: it takes none beside it".into());
        }
        if self.base.is_some() || self.config.check_cfg_off {
            return Err("cargo's flags and --config-set go with a run on the tree: they take no --base or --check-cfg-off".into());
        }
        Ok(())
    }
}

/// What `RUSTFLAGS` says of levels. What rustc refuses there is an error here too: `cargo clippy` checks nothing then.
fn rustflags() -> Result<Rustflags, String> {
    let read = rustflags_from_env(|name| std::env::var(name).ok()).map_or_default(|flags| read_rustflags(&flags));
    if let Some(why) = &read.refused {
        return Err(format!("RUSTFLAGS: {why}"));
    }
    if !read.unported.is_empty() {
        eprintln!("note: RUSTFLAGS names what nagz doesn't port, so it wasn't checked: {}", read.unported.join(", "));
    }
    Ok(read)
}

fn main() {
    // `--version` alone prints the version and checks nothing; with anything else it is an unknown argument, as before.
    if let [only] = std::env::args().skip(1).collect::<Vec<_>>().as_slice()
        && matches!(only.as_str(), "--version" | "-V")
    {
        println!("nagz {} (matches clippy {})", env!("CARGO_PKG_VERSION"), nagz::toolchain::CLIPPY);
        return;
    }
    let Args {
        root,
        cache_file,
        limits,
        threads,
        max_memory,
        mut config,
        base,
        format,
        doc_links,
        types,
        fix,
        allow_dirty,
        allow_no_vcs,
        private_items,
        build,
        config_set,
        ..
    } = Args::parse(std::env::args().skip(1)).unwrap_or_else(|why| {
        eprintln!("nagz: {why}");
        std::process::exit(2);
    });
    if doc_links {
        std::process::exit(check_doc_links(&root, build.packages, private_items, config.deny_warnings));
    }
    // Not before: cargo gives rustdoc none of them.
    config.rustflags = rustflags().unwrap_or_else(|why| {
        eprintln!("nagz: {why}");
        std::process::exit(2);
    });
    if let Some(value) = std::env::var_os(CONF_DIR) {
        config.conf_dir = Some(conf_dir(&root, &value).unwrap_or_else(|why| {
            eprintln!("nagz: {why}");
            std::process::exit(2);
        }));
    }
    let vars = std::env::vars_os().map(|(key, value)| (key.to_string_lossy().into_owned(), value.to_string_lossy().into_owned()));
    // Where cargo keeps what is its own.
    let home = std::env::var_os("CARGO_HOME").filter(|dir| !dir.is_empty()).map(PathBuf::from);
    config.read_environment(vars, home.or_else(|| Some(std::env::home_dir()?.join(".cargo"))).as_deref());
    config.build_target = std::env::var("CARGO_BUILD_TARGET").ok().filter(|target| !target.is_empty());
    if let Some(warning) = nagz::toolchain::older_pin(&root) {
        eprintln!("{warning}");
    }
    let threads = threads.unwrap_or_else(|| std::thread::available_parallelism().map_or(1, usize::from));
    let started = Instant::now();
    let (cache_file, cache) = cache_file.map(|path| CacheFile::load(&path)).unzip();
    let mut cache: Cache = cache.unwrap_or_default();
    let loaded = started.elapsed();
    let run = Run { format, threads, max_memory, types, fix, allow_dirty, allow_no_vcs, build, config_set, started, loaded };
    let code = if let Some(rev) = base {
        change(&root, &rev, &config, &mut cache, &run).unwrap_or_else(|e| {
            eprintln!("nagz --base: {e}");
            std::process::exit(3);
        })
    } else {
        whole(&root, &config, &mut cache, &run)
    };
    if let Some(file) = cache_file {
        match file.save(cache, &limits, SystemTime::now()) {
            Err(e) => eprintln!("cache not written: {e}"),
            Ok(Some(size)) if size > limits.max_bytes => {
                eprintln!("note: this run alone used {size} bytes of the cache, more than --cache-max-size allows; they were kept");
            }
            Ok(_) => {}
        }
    }
    std::process::exit(code);
}

/// The configurations in the file of `--config-set`.
fn read_set(path: &Path) -> Result<Vec<Configuration>, String> {
    let shown = path.display();
    let text = std::fs::read_to_string(path).map_err(|e| format!("--config-set {shown}: {e}"))?;
    configurations(&text).map_err(|why| format!("--config-set {shown}: {why}"))
}

/// For each finding, the names of the configurations of `set` that have it, whose places are `of`: none for a set of one without a name.
fn in_configurations(of: &[Vec<usize>], set: &[Configuration]) -> Vec<String> {
    if set.iter().all(|c| c.name.is_empty()) {
        return Vec::new();
    }
    of.iter().map(|at| at.iter().map(|&i| set[i].name.as_str()).collect::<Vec<_>>().join(", ")).collect()
}

/// Print the findings of `report`, each with what `of` says of it, if anything.
fn print_findings(format: Format, root: &Path, report: &Report, of: &[String]) {
    for (i, (path, f)) in report.findings.iter().enumerate() {
        match of.get(i) {
            None => emit(format, root, path, f, ""),
            Some(of) if format == Format::Human => emit(format, root, path, f, &format!(", in {of}")),
            Some(of) => println!("{}", diagnostic::line_of(format, root, path, f, of)),
        }
    }
}

/// Whether `--fix` may write under `root`: nothing there that git couldn't give back.
fn may_fix(root: &Path, allow_dirty: bool, allow_no_vcs: bool) -> Result<(), String> {
    let dirty = match git::dirty(root) {
        Ok(dirty) => dirty,
        Err(_) if allow_no_vcs => return Ok(()),
        Err(e) => {
            return Err(format!(
                "git can't say what is committed here, so the edits may not be undone; --allow-no-vcs fixes all the same: {e}"
            ));
        }
    };
    if allow_dirty || dirty.is_empty() {
        return Ok(());
    }
    let mut named = dirty.iter().take(10).map(|path| format!("\n  {path}")).collect::<String>();
    if dirty.len() > 10 {
        named += &format!("\n  and {} more", dirty.len() - 10);
    }
    Err(format!("these have changes that aren't committed; --allow-dirty fixes all the same:{named}"))
}

/// Say what `--fix` wrote, and what it didn't.
fn note_fixes(fixes: &Fixes) {
    for (path, count) in &fixes.fixed {
        eprintln!("fixed {path} ({count} {})", if *count == 1 { "fix" } else { "fixes" });
    }
    for (path, why) in &fixes.refused {
        eprintln!("error: {path} wasn't fixed: {why}");
    }
    if fixes.more {
        eprintln!("note: --fix stopped after {} rounds with more to fix: run it again", Fixes::ROUNDS);
    }
}

/// Exit with 2 when `--fix` may not write under `root`: see [`may_fix`].
fn refuse_to_fix(root: &Path, run: &Run) {
    if let Err(why) = may_fix(root, run.allow_dirty, run.allow_no_vcs) {
        eprintln!("nagz --fix: {why}");
        std::process::exit(2);
    }
}

/// What `lint` finds, after fixing it with `--fix`, and what that did. When a run fails, what the rounds before it wrote is said first.
fn fixed<R: Found, E>(root: &Path, run: &Run, mut lint: impl FnMut() -> Result<R, E>) -> Result<(R, Fixes), E> {
    if !run.fix {
        return Ok((lint()?, Fixes::default()));
    }
    let (left, fixes) = fix(root, lint);
    if left.is_err() {
        note_fixes(&fixes);
    }
    Ok((left?, fixes))
}

/// Why a run can't go on, and the code to exit with.
struct Stop {
    why: String,
    code: i32,
}

/// What a run is told, beside the levels.
struct Run {
    format: Format,
    threads: usize,
    #[cfg_attr(not(feature = "types"), expect(dead_code, reason = "only the engine of the types has a limit"))]
    max_memory: Option<u64>,
    types: bool,
    fix: bool,
    allow_dirty: bool,
    allow_no_vcs: bool,
    /// What cargo's flags say.
    build: Build,
    config_set: Option<PathBuf>,
    started: Instant,
    /// How long the cache took to load.
    loaded: Duration,
}

/// Lint the tree at `root`, after fixing it with `--fix`: print what is found; the code to exit with.
fn whole(root: &Path, config: &Config, cache: &mut Cache, run: &Run) -> i32 {
    let Run { format, threads, types, started, loaded, ref build, ref config_set, .. } = *run;
    if let Err(e) = std::fs::read_dir(root) {
        eprintln!("{}: not a directory that can be read: {e}", root.display());
        std::process::exit(2);
    }
    let stop = |Stop { why, code }: Stop| -> ! {
        eprintln!("{why}");
        std::process::exit(code);
    };
    let refused = |why: String| Stop { why: format!("nagz: {why}"), code: 2 };
    let one = || Ok(vec![Configuration { name: String::new(), build: build.clone() }]);
    let set = (*build != Build::default() || config_set.is_some())
        .then(|| config_set.as_deref().map_or_else(one, read_set).unwrap_or_else(|why| stop(refused(why))));
    if run.fix {
        refuse_to_fix(root, run);
    }
    // With each finding, the configurations that have it.
    let lint = || match &set {
        Some(set) if types => builds_with_types(root, config, set, cache, run),
        Some(set) => lint_builds(&Dir::new(root), config, set, cache, threads).map_err(refused),
        None if types => Ok((with_types(root, config, cache, run)?, Vec::new())),
        None => Ok((lint_tree(root, config, cache, threads), Vec::new())),
    };
    let ((report, places), fixes) = fixed(root, run, lint).unwrap_or_else(|why| stop(why));
    let of = set.map_or_else(Vec::new, |set| in_configurations(&places, &set));
    note_skips(&report.skips);
    let unchecked = report.unchecked();
    if report.files == 0 && report.unchecked_files().is_empty() {
        eprintln!("{}: no Rust file to check", root.display());
        std::process::exit(2);
    }
    print_findings(format, root, &report, &of);
    note_fixes(&fixes);
    eprintln!(
        "files={} lints={} cache_hits={} findings={} threads={threads} cache_load_ms={} total_ms={}",
        report.files,
        report.lints.on,
        report.hits,
        report.findings.len(),
        loaded.as_millis(),
        started.elapsed().as_millis()
    );
    note_skipped(&report.skipped);
    note_lints(&report.lints);
    note_unseen(&report.guessed, &report.alone);
    for path in &report.unloaded {
        eprintln!("note: {path} wasn't linted: no crate is seen to load it");
    }
    warn(&report.warnings);
    let denied = report.findings.iter().any(|(_, f)| f.level >= nagz::Level::Deny);
    let code = exit_code(denied, &unchecked, &[]);
    if code == 0 && !fixes.refused.is_empty() { 4 } else { code }
}

/// `--message-format`'s value: cargo's `json-*` variants have no meaning here, so they are an error and not `json`.
fn message_format(name: &str) -> Result<Format, String> {
    Format::from_name(name).ok_or_else(|| format!("--message-format {name}: nagz prints human, json or short"))
}

/// Print one finding in `format`.
fn emit(format: Format, root: &Path, path: &str, f: &nagz::Finding, note: &str) {
    if format == Format::Human {
        println!("{}", diagnostic::human(path, f, note));
    } else {
        println!("{}", diagnostic::line(format, root, path, f, note));
    }
}

/// A name that is no ported lint and no group is an error, as with `--force-warn`: a typo would pass in silence.
fn refuse_unknown(flag: &str, name: &str) -> Result<(), String> {
    if Config::knows(name) { Ok(()) } else { Err(format!("{flag} {name}: not a lint nagz ports, nor a group")) }
}

/// The path of a `--skip`.
fn skipped_path(given: &str) -> Result<PathBuf, String> {
    Skip::path_from(given).map_err(|why| format!("--skip {given:?} {why}"))
}

/// Say what each `--skip` left out. One where there is no Rust file is a bad argument: the files it is for are linted, or
/// they are gone. One of nagz's table is said by [`nagz::Report::unchecked`].
fn note_skips(skips: &[Skip]) {
    for Skip { path, by_table, left_out, linted, .. } in skips.iter().filter(|s| s.there) {
        let but = if *linted == 0 { String::new() } else { format!(", and {linted} linted, which a crate loads or may load") };
        let by = if *by_table { "`skip` in Cargo.toml," } else { "--skip" };
        eprintln!("note: {by} {}: {left_out} files left out{but}", path.display());
    }
    if let Some(skip) = skips.iter().find(|s| !s.by_table && !s.there) {
        eprintln!("nagz: --skip {}: no Rust file there, from the root", skip.path.display());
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

/// Name what wasn't read and no crate is seen to use, which is no error: a macro or an `include!` that nagz doesn't follow may.
fn note_skipped(paths: &[String]) {
    for path in paths {
        eprintln!("note: {path} wasn't checked: it can't be read or nests too deep, and no crate is seen to use it");
    }
}

/// Say which lints the run was asked for and didn't check.
fn note_lints(lints: &nagz::Checked) {
    for note in lints.notes() {
        eprintln!("note: {note}");
    }
}

/// Name what no crate is seen to load: what was guessed of it, and the files whose findings may not be clippy's.
fn note_unseen(guessed: &[(String, String)], alone: &[String]) {
    for (path, why) in guessed {
        eprintln!("note: {path}: {why}");
    }
    for path in alone {
        eprintln!("note: {path}: linted by itself: no crate is seen to load it, so the levels and `cfg(test)` of its modules are unknown");
    }
}

/// Say what cargo or clippy would warn about.
fn warn(warnings: &[(String, String)]) {
    for (path, why) in warnings {
        eprintln!("warning: {path}: {why}");
    }
}

/// The code to exit with, after naming what wasn't checked, at the head and at the base.
fn exit_code(denied: bool, unchecked: &[(String, String)], at_base: &[(String, String)]) -> i32 {
    for (path, why) in unchecked {
        eprintln!("error: {path} wasn't checked: {why}");
    }
    for (path, why) in at_base {
        eprintln!("error: {path} wasn't checked at the base, so what it had already may count as added: {why}");
    }
    if denied { 1 } else { 4 * i32::from(!(unchecked.is_empty() && at_base.is_empty())) }
}

/// `--base`: print what the change adds, after fixing it with `--fix`; the code to exit with.
fn change(root: &Path, rev: &str, config: &Config, cache: &mut Cache, run: &Run) -> Result<i32, git::GitError> {
    let Run { format, threads, .. } = *run;
    let started = Instant::now();
    let base_commit = git::merge_base(root, rev)?;
    let base = git::Commit::new(root, &base_commit)?;
    if run.fix {
        refuse_to_fix(root, run);
    }
    let mut changed = 0;
    // A fix may be in a file that the change had left as it was, so what changed is asked again.
    let lint = || {
        let paths = git::changed_since(root, &base_commit)?;
        changed = paths.len();
        let found = lint_change(&base, &git::Worktree::new(root)?, &paths, config, cache, threads);
        // Before anything is fixed: what the base had would count as added.
        if base.failed() > 0 {
            return Err(git::GitError(format!("git cat-file couldn't give {} of the base's files", base.failed())));
        }
        Ok(found)
    };
    let (found, fixes) = fixed(root, run, lint)?;
    note_skips(&found.skips);
    for a in &found.added {
        let (f, item) = (&a.at.finding, if a.at.item.is_empty() { "the file's top level" } else { &a.at.item });
        let note = format!(": {} in `{item}`, {} at the base", a.head, a.base);
        emit(format, root, &a.at.path, f, &note);
    }
    note_fixes(&fixes);
    eprintln!(
        "base={base_commit} lints={} changed={changed} base_files={} head_files={} cache_hits={} added={} threads={threads} total_ms={}",
        found.lints.on,
        found.base_files,
        found.head_files,
        found.hits,
        found.added.len(),
        started.elapsed().as_millis()
    );
    note_skipped(&found.skipped);
    note_lints(&found.lints);
    note_unseen(&found.guessed, &found.alone);
    warn(&found.warnings);
    let denied = found.added.iter().any(|a| a.at.finding.level >= nagz::Level::Deny);
    let code = exit_code(denied, &found.unchecked, &found.unchecked_base);
    Ok(if code == 0 && !fixes.refused.is_empty() { 4 } else { code })
}

/// `--types`: the report with the answers of types, and a line on stderr that says what they cost.
#[cfg(feature = "types")]
fn with_types(root: &Path, config: &Config, cache: &mut Cache, run: &Run) -> Result<Report, Stop> {
    let with = nagz::types::Resources { threads: run.threads, max_memory: run.max_memory };
    let (report, work) = nagz::types::lint_tree_typed(root, config, cache, &with).map_err(|e| no_types(&e))?;
    note_work(work);
    Ok(report)
}

/// The same for what `set` compiles; with each finding, the configurations that have it.
#[cfg(feature = "types")]
fn builds_with_types(
    root: &Path,
    config: &Config,
    set: &[Configuration],
    cache: &mut Cache,
    run: &Run,
) -> Result<(Report, Vec<Vec<usize>>), Stop> {
    let with = nagz::types::Resources { threads: run.threads, max_memory: run.max_memory };
    let (found, work) = nagz::types::lint_builds_typed(root, config, set, cache, &with).map_err(|e| no_types(&e))?;
    note_work(work);
    Ok(found)
}

#[cfg(feature = "types")]
fn no_types(e: &nagz::types::Error) -> Stop {
    Stop { why: format!("nagz --types: {e}"), code: if matches!(e, nagz::types::Error::Argument(_)) { 2 } else { 4 } }
}

#[cfg(feature = "types")]
fn note_work(work: Option<nagz::types::Work>) {
    if let Some(work) = work {
        // The proc macro server and cargo aren't in it.
        let peak = nagz::types::peak_memory().map_or_else(String::new, |bytes| format!(" peak_mib={}", bytes >> 20));
        eprintln!(
            "types: load_ms={} infer_ms={} crates={} bodies={} inferred={}{peak}",
            work.load.as_millis(),
            work.infer.as_millis(),
            work.crates,
            work.bodies,
            work.inferred
        );
    } else {
        eprintln!("note: --types: no lint on types is on, so nothing was loaded for them");
    }
}

#[cfg(not(feature = "types"))]
fn with_types(_: &Path, _: &Config, _: &mut Cache, _: &Run) -> Result<Report, Stop> {
    Err(no_types())
}

#[cfg(not(feature = "types"))]
fn builds_with_types(_: &Path, _: &Config, _: &[Configuration], _: &mut Cache, _: &Run) -> Result<(Report, Vec<Vec<usize>>), Stop> {
    Err(no_types())
}

#[cfg(not(feature = "types"))]
fn no_types() -> Stop {
    Stop { why: "--types needs a nagz built with `--features types`".into(), code: 2 }
}

/// `--doc-links`: print rustdoc's findings on the links in the docs; the exit code.
#[cfg(feature = "types")]
fn check_doc_links(root: &Path, packages: Vec<String>, private_items: bool, deny_warnings: bool) -> i32 {
    use nagz::doclinks::{Error, Options, check_doc_links};
    let started = Instant::now();
    let report = match check_doc_links(root, &Options { packages, private_items, deny_warnings }) {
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
fn check_doc_links(_: &Path, _: Vec<String>, _: bool, _: bool) -> i32 {
    eprintln!("--doc-links needs a nagz built with `--features types`");
    2
}
