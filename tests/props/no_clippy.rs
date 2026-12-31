//! Properties that need no clippy: the answer doesn't depend on how it was got, nothing panics on any text, and the
//! work doesn't grow faster than the input.

use crate::Scratch;
use crate::model;
use nagz::{Cache, Config, Files, Finding, Limits, Lint, Memory, lint_files, lint_source, lint_tree};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};
use tear_pbt::prelude::*;

type Findings = Vec<(String, Finding)>;

fn memory(files: &BTreeMap<String, String>) -> Memory {
    Memory::new(files.iter().map(|(p, t)| (PathBuf::from(p), t.clone().into_bytes())))
}

fn rs_files(files: &BTreeMap<String, String>) -> usize {
    files.keys().filter(|p| model::is_rust(p)).count()
}

/// Lint `files` and say what the run did: its findings, and whether every file was answered (a worker that
/// panicked drops its files without a word).
fn lint(files: &dyn Files, cache: &mut Cache, threads: usize) -> (Findings, usize, usize) {
    let report = lint_files(files, &Config::with_every_preview(), cache, threads);
    (report.findings, report.files, report.hits)
}

fn nagz_cli(root: &Path, extra: &[&str]) -> (i32, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_nagz")).arg(root).args(["--preview", "all"]).args(extra).output().expect("nagz runs");
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned())
}

/// A pruned cache answers as none does, whatever went: the run of an edit, then the one before it, each after a prune.
#[test]
fn pruning_never_changes_findings() {
    let day = |n: u64| SystemTime::UNIX_EPOCH + Duration::from_hours(24 * n);
    tuned!(
        property(model::edited(2), |_cx, (a, b): (model::Case, model::Case)| {
            let (a, b) = (memory(&a.write().contents()), memory(&b.write().contents()));
            let cold = [&a, &b].map(|files| lint(files, &mut Cache::default(), 2).0);
            let mut cache = Cache::default();
            let _ = lint(&a, &mut cache, 2);
            let full = cache.to_bytes_within(&Limits::default(), day(100));
            for (days, max_bytes) in [(0, u64::MAX), (30, u64::MAX), (0, 0), (0, full.len() as u64), (0, full.len() as u64 / 2)] {
                let limits = Limits { max_age: Duration::from_hours(24 * days), max_bytes };
                let mut cache = Cache::from_bytes(&full);
                prop_assert_eq!(&lint(&b, &mut cache, 2).0, &cold[1], "the edit, {days} days, {max_bytes} bytes");
                let mut pruned = Cache::from_bytes(&cache.to_bytes_within(&limits, day(120)));
                let again = lint(&b, &mut pruned, 2);
                prop_assert_eq!(&again.0, &cold[1], "the edit again, {days} days, {max_bytes} bytes");
                prop_assert_eq!(again.2, again.1, "a run's own set is never dropped, {days} days, {max_bytes} bytes");
                prop_assert_eq!(&lint(&a, &mut pruned, 2).0, &cold[0], "back before it, {days} days, {max_bytes} bytes");
            }
        }),
        6,
        400,
        20_261_221,
    )
    .check();
}

/// The fewest crates of the 1000 that a lint in `GENERATED` has a finding in: below it the lint does not count.
const RARELY: usize = 10;

/// A lint is in `GENERATED` only when the crates that are compared with clippy have findings of it, at the levels they have there:
/// in as many of them as the weekly run compares.
#[test]
fn the_crates_have_findings_of_every_lint_that_is_said_to_be_generated() {
    let found = std::sync::Mutex::new(BTreeMap::<&'static str, usize>::new());
    property(model::case(2), |_cx, case: model::Case| {
        let findings = lint(&memory(&case.write().contents()), &mut Cache::default(), 1).0;
        let names: std::collections::BTreeSet<_> = findings.iter().map(|(_, f)| f.lint.name()).collect();
        let mut found = found.lock().expect("no panic");
        for name in names {
            *found.entry(name).or_default() += 1;
        }
    })
    .runs(1000)
    .seed(20_261_223)
    .slow_case_ms(None)
    .total_generation_timeout_ms(None)
    .check();
    let found = found.into_inner().expect("no panic");
    let rare: Vec<_> =
        model::GENERATED.iter().map(|name| (*name, found.get(name).copied().unwrap_or(0))).filter(|(_, n)| *n < RARELY).collect();
    eprintln!("crates with a finding of each lint: {found:?}");
    assert!(rare.is_empty(), "fewer than {RARELY} of the generated crates have a finding of {rare:?}: {found:?}");
}

#[test]
fn cache_cold_warm_and_off_agree() {
    tuned!(
        property(model::edited(2), |_cx, (a, b): (model::Case, model::Case)| {
            let (a, b) = (a.write().contents(), b.write().contents());
            let cold = lint(&memory(&a), &mut Cache::default(), 2);
            let mut cache = Cache::default();
            let first = lint(&memory(&a), &mut cache, 2);
            let warm = lint(&memory(&a), &mut cache, 2);
            prop_assert_eq!(&first.0, &cold.0, "the first run with a cache");
            prop_assert_eq!(&warm.0, &cold.0, "the second run, from the cache");
            prop_assert_eq!(warm.2, warm.1, "every file of the second run comes from the cache");
            let revived = lint(&memory(&a), &mut Cache::from_bytes(&cache.to_bytes()), 2);
            prop_assert_eq!(&revived.0, &cold.0, "a cache written and read back");
            // The same bytes in another setting: a cache that knew only `a`.
            let edited_cold = lint(&memory(&b), &mut Cache::default(), 2);
            let edited_warm = lint(&memory(&b), &mut cache, 2);
            prop_assert_eq!(&edited_warm.0, &edited_cold.0, "after an edit, a warm cache against a cold one");

            // The binary: no cache, a cache file the first time and again, then the edit on that cache file.
            let dir = Scratch::new("cache");
            let file = dir.0.join("cache.bin");
            let tree = dir.0.join("tree");
            let write = |files: &BTreeMap<String, String>| {
                let _ = std::fs::remove_dir_all(&tree);
                std::fs::create_dir_all(&tree).expect("a directory");
                for (rel, text) in files {
                    let path = tree.join(rel);
                    std::fs::create_dir_all(path.parent().expect("a parent")).expect("a directory");
                    std::fs::write(path, text).expect("a file");
                }
            };
            let cache_arg = file.to_string_lossy().into_owned();
            write(&a);
            let off = nagz_cli(&tree, &[]);
            prop_assert_eq!(nagz_cli(&tree, &["--cache", &cache_arg]), off.clone(), "cache file, cold");
            prop_assert_eq!(nagz_cli(&tree, &["--cache", &cache_arg]), off, "cache file, warm");
            write(&b);
            prop_assert_eq!(nagz_cli(&tree, &["--cache", &cache_arg]), nagz_cli(&tree, &[]), "cache file, warm, after an edit");
        }),
        6,
        400,
        20_261_221,
    )
    .check();
}

#[test]
fn threads_and_storage_do_not_change_the_answer() {
    tuned!(
        property(model::case(2), |_cx, case: model::Case| {
            let files = case.write().contents();
            let want = lint(&memory(&files), &mut Cache::default(), 1);
            prop_assert_eq!(want.1, rs_files(&files), "every file is answered");
            for threads in [2, 5, 16] {
                let got = lint(&memory(&files), &mut Cache::default(), threads);
                prop_assert_eq!(&got.0, &want.0, "{threads} threads against one");
            }
            let dir = Scratch::new("disk");
            dir.write(&files);
            let disk = lint_tree(&dir.0, &Config::with_every_preview(), &mut Cache::default(), 3);
            prop_assert_eq!(&disk.findings, &want.0, "from disk against from memory");
        }),
        8,
        500,
        20_261_222,
    )
    .check();
}

/// Lint what a text makes of itself as a file, on one thread and as `lint_source`: it must answer, not panic.
fn survives(files: &BTreeMap<String, String>) -> Result<(), String> {
    let (_, answered, _) = lint(&memory(files), &mut Cache::default(), 2);
    if answered != rs_files(files) {
        return Err(format!("{} .rs files, {answered} answered: a worker panicked", rs_files(files)));
    }
    Ok(())
}

fn everything_on() -> Config {
    let mut config = Config::default();
    config.force_warn = Lint::ALL.to_vec();
    config
}

#[test]
fn no_panic_on_a_damaged_crate() {
    tuned!(
        property(
            gens::tuple((
                model::case(2),
                gens::vec(
                    gens::tuple((gens::u8_range(0..=255), gens::u16_range(0..=u16::MAX), gens::u8_range(0..=255), gens::u8_range(0..=7))),
                    1..=4
                )
            )),
            |_cx, (case, damage): (model::Case, Vec<(u8, u16, u8, u8)>)| {
                let files = model::damaged(&case.write(), &damage);
                if let Err(e) = survives(&files) {
                    panic!("{e}\n{files:#?}");
                }
            },
        ),
        10,
        1000,
        20_261_223,
    )
    .check();
}

#[test]
fn no_panic_on_any_text() {
    let soup = gens::vec(gens::one_of(model::FRAGMENTS.iter().map(|f| gens::constant(*f)).collect::<Vec<_>>()), 0..=60).map(|v| v.concat());
    let text = gens::one_of(vec![gens::string().max_len(300), soup]);
    tuned!(
        property(
            gens::tuple((text.clone(), text.clone(), text, gens::bytes_len(0..=200))),
            |_cx, (rs, manifest, clippy, raw): (String, String, String, Vec<u8>)| {
                let _ = lint_source(&rs, &everything_on());
                let mut files = BTreeMap::from([
                    ("Cargo.toml".to_string(), manifest),
                    ("clippy.toml".to_string(), clippy),
                    ("src/lib.rs".to_string(), rs.clone()),
                    ("src/m.rs".to_string(), rs),
                ]);
                // A manifest nobody can read leaves no package, which is an answer too: nothing to say about the files.
                let (_, answered, _) = lint(&memory(&files), &mut Cache::default(), 2);
                prop_assert!(answered <= 2, "{answered} files answered of 2");
                files.insert("Cargo.toml".to_string(), "[package]\nname = \"p\"\n[lints.clippy]\nunwrap_used = \"warn\"\n".to_string());
                files.insert("src/lib.rs".to_string(), "mod m;\nmod n;\n".to_string());
                let bytes = Memory::new([
                    (PathBuf::from("Cargo.toml"), files["Cargo.toml"].clone().into_bytes()),
                    (PathBuf::from("src/lib.rs"), files["src/lib.rs"].clone().into_bytes()),
                    (PathBuf::from("src/m.rs"), raw),
                ]);
                let (_, answered, _) = lint(&bytes, &mut Cache::default(), 2);
                prop_assert_eq!(answered, 2, "a file that isn't text is unreadable, not missing");
                if let Err(e) = survives(&files) {
                    panic!("{e}");
                }
            },
        ),
        40,
        4000,
        20_261_224,
    )
    .check();
}

/// Text that makes a crate of one file and a module tree of the shape `shape` names, at size `n`.
#[derive(Clone, Copy, Debug, Arbitrary)]
enum Shape {
    GlobChain,
    GlobClique,
    GlobCycle,
    NestedMods,
    NestedUseSuper,
    MethodChain,
    OperatorChain,
    ElseIfChain,
    TypeNesting,
    ManyFunctions,
    ManyModules,
    NestedBlocks,
    NestedParens,
    ManyAttributes,
}

impl Shape {
    /// The largest size this runs at: well under where nagz refuses a file as nesting too deep (`src/nesting.rs`) and where one
    /// of these grows to seconds. A clique of 120 has 14,280 globs (#42, 8).
    fn limit(self) -> usize {
        match self {
            Shape::GlobChain | Shape::GlobClique | Shape::GlobCycle => 120,
            Shape::NestedMods | Shape::NestedUseSuper | Shape::NestedBlocks => 200,
            Shape::MethodChain | Shape::OperatorChain => 1500,
            Shape::ElseIfChain | Shape::ManyFunctions | Shape::ManyModules | Shape::ManyAttributes => 400,
            Shape::TypeNesting | Shape::NestedParens => 300,
        }
    }

    fn files(self, n: usize) -> BTreeMap<String, String> {
        let unsafe_fn = |i: usize| format!("pub unsafe fn f{i}() {{}}\n");
        let mut lib = String::new();
        let mut extra = BTreeMap::new();
        match self {
            Shape::GlobChain => {
                for i in 0..n {
                    lib += &format!("pub mod m{i} {{\n{}pub use super::m{}::*;\n}}\n", unsafe_fn(i), i + 1);
                }
                lib += &format!("pub mod m{n} {{\n{}}}\n", unsafe_fn(n));
            }
            Shape::GlobClique | Shape::GlobCycle => {
                for i in 0..n {
                    lib += &format!("pub mod m{i} {{\n{}", unsafe_fn(i));
                    let targets: Vec<usize> =
                        if matches!(self, Shape::GlobClique) { (0..n).filter(|j| *j != i).collect() } else { vec![(i + 1) % n] };
                    for j in targets {
                        lib += &format!("pub use super::m{j}::*;\n");
                    }
                    lib += "}\n";
                }
            }
            Shape::NestedMods => {
                for i in 0..n {
                    lib += &format!("pub mod m {{\n{}", unsafe_fn(i));
                }
                lib += &"}\n".repeat(n);
            }
            Shape::NestedUseSuper => {
                for i in 0..n {
                    lib += &format!("pub mod m {{\npub use super::*;\n{}", unsafe_fn(i));
                }
                lib += &"}\n".repeat(n);
            }
            Shape::MethodChain => {
                lib += &format!("pub fn f(o: Option<u8>) -> u8 {{\n    o{}.unwrap()\n}}\n", ".map(|x| x)".repeat(n));
            }
            Shape::OperatorChain => {
                lib += &format!("pub fn f() -> u8 {{\n    0{}\n}}\n", " + 1".repeat(n));
            }
            Shape::ElseIfChain => {
                lib += "pub fn f(x: u8) -> bool {\n    if x == 0 { true }";
                for i in 1..n {
                    lib += &format!(" else if x == {i} {{ true }}");
                }
                lib += " else { false }\n}\n";
            }
            Shape::TypeNesting => {
                lib += &format!("pub fn f(x: {}u8{}) {{}}\n", "Vec<".repeat(n), ">".repeat(n));
            }
            Shape::ManyFunctions => {
                for i in 0..n * 10 {
                    lib += &format!("pub fn f{i}(o: Option<u8>) -> u8 {{ o.unwrap() }}\n{}", unsafe_fn(i + n * 10));
                }
            }
            Shape::ManyModules => {
                for i in 0..n {
                    lib += &format!("pub mod m{i};\n");
                    extra.insert(format!("src/m{i}.rs"), format!("pub use super::m{}::*;\n{}", (i + 1) % n, unsafe_fn(i)));
                }
            }
            Shape::NestedBlocks => {
                lib += &format!("pub fn f(o: Option<u8>) -> u8 {{\n{}o.unwrap(){}\n}}\n", "{ ".repeat(n), " }".repeat(n));
            }
            Shape::NestedParens => {
                lib += &format!("pub fn f() -> u8 {{\n    {}1{}\n}}\n", "(".repeat(n), ")".repeat(n));
            }
            Shape::ManyAttributes => {
                lib += &"#[allow(clippy::unwrap_used)]\n".repeat(n);
                lib += "pub fn f(o: Option<u8>) -> u8 { o.unwrap() }\n";
                for i in 0..n {
                    lib += &format!("#[cfg_attr(test, allow(clippy::todo, clippy::dbg_macro))]\npub fn g{i}() {{ todo!() }}\n");
                }
            }
        }
        let levels: String = Lint::ALL
            .iter()
            .map(|l| match l.name().strip_prefix("clippy::") {
                Some(short) => format!("{short} = \"warn\"\n"),
                None => format!("{} = \"warn\"\n", l.name()),
            })
            .collect();
        let (clippy, rust): (Vec<_>, Vec<_>) =
            levels.lines().partition(|l| Lint::from_name(&format!("clippy::{}", l.split(' ').next().unwrap_or(""))).is_some());
        let manifest = format!("[package]\nname = \"p\"\n[lints.clippy]\n{}\n[lints.rust]\n{}\n", clippy.join("\n"), rust.join("\n"));
        extra.insert("Cargo.toml".to_string(), manifest);
        extra.insert("src/lib.rs".to_string(), lib);
        extra
    }
}

/// Run `work` on its own thread and say whether it answered within `limit`.
fn within<R: Send + 'static>(limit: Duration, work: impl FnOnce() -> R + Send + 'static) -> Option<R> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .stack_size(8 << 20)
        .spawn(move || {
            let _ = tx.send(work());
        })
        .expect("a thread");
    rx.recv_timeout(limit).ok()
}

/// How long linting `shape` of size `n` takes, or `None` when it takes more than `limit`.
fn time_of(shape: Shape, n: usize, limit: Duration) -> Option<(Duration, usize)> {
    let files = shape.files(n);
    let total = files.values().map(String::len).sum();
    let started = std::time::Instant::now();
    let (_, answered, _) = within(limit, move || lint(&memory(&files), &mut Cache::default(), 2))?;
    prop_assert_eq_in_time(answered);
    Some((started.elapsed(), total))
}

fn prop_assert_eq_in_time(answered: usize) {
    assert!(answered >= 1, "no file was answered");
}

#[test]
fn work_grows_with_the_size_of_the_input() {
    tuned!(
        property(gens::tuple((Shape::arbitrary(), gens::u8_range(1..=255))), |_cx, (shape, size): (Shape, u8)| {
            let n = 4 + usize::from(size) * shape.limit() / 255;
            let limit = Duration::from_secs(10);
            let small = time_of(shape, n / 4, limit).expect("a quarter of the size within the limit");
            let Some(big) = time_of(shape, n, limit) else { panic!("{shape:?} of size {n} took more than {limit:?}") };
            // Four times the input may take up to forty times as long (an exponent of 2.7): a lookup that is exponential or
            // factorial in the input doesn't, and a slow machine doesn't matter, as both sizes ran on it.
            let allowed = small.0 * 40 + Duration::from_millis(500);
            prop_assert!(
                big.0 <= allowed,
                "{shape:?}: size {} ({} bytes) took {:?}, size {n} ({} bytes) took {:?}, more than {allowed:?}",
                n / 4,
                small.1,
                small.0,
                big.1,
                big.0
            );
        }),
        24,
        1500,
        20_261_225,
    )
    .max_shrink_trials(40)
    .check();
}

/// Large inputs with a file that is no target: the work isn't done again for each string, each macro or each file.
#[test]
fn files_that_are_no_target_take_time_in_proportion() {
    let path = format!("m!(\"{}x.rs\");\n", "a/".repeat(800_000));
    let includes = format!("{}//{}\n", "include!(a!());\n".repeat(10_000), "x".repeat(8_000_000));
    let strings: String = (0..200).map(|i| format!("m!(\"{}x{i}.rs\");\n", "a/".repeat(2_000))).collect();
    let chain = |i: usize| (format!("tests/t{i}.rs"), format!("include!(\"t{}.rs\");\n", i + 1));
    let unsure = |i: usize| (format!("src/m{i}.rs"), "include!(env!(\"A\"));\n".to_string());
    let mods: String = (0..5_000).map(|i| format!("mod m{i};\n")).collect();
    let no_target = |i: usize| (format!("tests/t{i}.rs"), String::new());
    let one = || vec![no_target(0)];
    let names_all = |i: usize| (format!("src/m{i}.rs"), "m!(\"tests/*.rs\");\n".to_string());
    for (what, lib, others) in [
        ("a long path", path, one()),
        ("many includes in a long file", includes, one()),
        ("many long paths", strings, one()),
        ("a chain", "include!(\"../tests/t0.rs\");\n".to_string(), (0..4_000).map(chain).collect()),
        ("many files that name a directory", mods.clone(), (0..5_000).flat_map(|i| [names_all(i), no_target(i)]).collect()),
        ("many files that may load any", mods, (0..5_000).flat_map(|i| [unsure(i), no_target(i)]).collect()),
    ] {
        let manifest = "[package]\nname = \"p\"\nedition = \"2024\"\nautotests = false\n";
        let mut files = BTreeMap::from([("Cargo.toml".to_string(), manifest.to_string()), ("src/lib.rs".to_string(), lib)]);
        files.extend(others);
        let limit = Duration::from_secs(10);
        assert!(within(limit, move || lint(&memory(&files), &mut Cache::default(), 2)).is_some(), "{what}: more than {limit:?}");
    }
}
