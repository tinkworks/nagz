//! What each lint costs, in work and not in time, so that a busy machine can't change the answer (README, "Speed").
//!
//! The work is the allocations in a lint, and apart from them its calls. rowan allocates each node and token that a walk
//! visits, so a lint that looks at more of the tree counts more. A call that returns at once allocates nothing; the calls
//! show a lint that is called on more nodes than before. It is counted on one worker, over the files of
//! `tests/speed/corpus`, which no change edits.

use allocation_counter::{measure, opt_out};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};

/// What isn't in a [`metered`]: reading, parsing, the module tree, the walk and the levels.
const REST: &str = "rest";

/// What a meter counted.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Work {
    pub(crate) allocations: u64,
    pub(crate) calls: u64,
    /// The lints that found something while it was the innermost.
    pub(crate) found: BTreeSet<&'static str>,
}

thread_local! {
    static COUNTS: RefCell<BTreeMap<&'static str, Work>> = const { RefCell::new(BTreeMap::new()) };
    /// The allocations in the meters that the one that is open has in it.
    static INNER: Cell<u64> = const { Cell::new(0) };
    /// The innermost meter that is open; none on a thread that doesn't count.
    static OPEN: Cell<Option<&'static str>> = const { Cell::new(None) };
}

/// [`crate::work::metered`]: the work of `check` counts for `name`, without that of the meters in it.
pub(crate) fn metered<R>(name: &'static str, check: impl FnOnce() -> R) -> R {
    let Some(outer) = OPEN.get() else { return check() };
    OPEN.set(Some(name));
    let around = INNER.replace(0);
    let mut out = None;
    let all = measure(|| out = Some(check())).count_total;
    OPEN.set(Some(outer));
    let own = all - INNER.replace(around + all);
    opt_out(|| {
        COUNTS.with_borrow_mut(|counts| {
            let work = counts.entry(name).or_default();
            work.allocations += own;
            work.calls += 1;
        });
    });
    out.expect("it ran")
}

/// [`crate::work::found`]: `lint` found something, in the meter that is open.
pub(crate) fn found(lint: crate::Lint) {
    if let Some(name) = OPEN.get() {
        opt_out(|| {
            COUNTS.with_borrow_mut(|counts| {
                counts.entry(name).or_default().found.insert(lint.name());
            });
        });
    }
}

/// [`crate::work::counting`]: the meter that is open, on a thread that counts.
pub(crate) fn counting() -> Option<&'static str> {
    OPEN.get()
}

/// [`crate::work::carry`]: on a worker of a thread that counts, the work of `run` there. What no meter there has is of the one
/// that was open where the worker was started.
pub(crate) fn carry<R>(counting: Option<&'static str>, run: impl FnOnce() -> R) -> (R, BTreeMap<&'static str, Work>) {
    let Some(open) = counting else { return (run(), BTreeMap::new()) };
    let mut out = None;
    let mut counted = counts_in(open, || out = Some(run()));
    // It is no call of its own, but a part of the one that started it.
    if let Some(work) = counted.get_mut(open) {
        work.calls = work.calls.saturating_sub(1);
    }
    (out.expect("it ran"), counted)
}

/// [`crate::work::carried`]: add what a worker counted to this thread's counts.
pub(crate) fn carried(counted: BTreeMap<&'static str, Work>) {
    opt_out(|| {
        COUNTS.with_borrow_mut(|counts| {
            for (name, more) in counted {
                let work = counts.entry(name).or_default();
                work.allocations += more.allocations;
                work.calls += more.calls;
                work.found.extend(more.found);
            }
        });
    });
}

/// The work of `run` on this thread and on the workers it starts, by meter.
fn counts(run: impl FnOnce()) -> BTreeMap<&'static str, Work> {
    counts_in(REST, run)
}

/// [`counts`], with `open` as the meter of what isn't in another.
fn counts_in(open: &'static str, run: impl FnOnce()) -> BTreeMap<&'static str, Work> {
    COUNTS.take();
    OPEN.set(Some(open));
    metered(open, run);
    OPEN.set(None);
    INNER.set(0);
    COUNTS.take()
}

#[cfg(test)]
mod tests {
    use super::{Work, counts};
    use crate::{Cache, Config, Files, Lint, Memory, lint_files};
    use serde::Deserialize;
    use std::collections::{BTreeMap, BTreeSet};
    use std::fmt::Write as _;
    use std::path::{Path, PathBuf};

    /// How much more than its numbers a meter may count: what the standard library does differently on another system.
    const SLACK_PERCENT: u64 = 2;

    /// The ported lints that no fixture has a finding of: `macro_use_imports` needs the macros of another crate, and nagz says
    /// nothing without them. `self_named_module_files` is about files that a module loads by its name, and here a fixture is the root of
    /// its crate, which finds the files beside it by a `#[path]` alone.
    /// `large_include_file` is about the size of another file, which isn't there.
    const NEVER_FOUND: &[Lint] = &[Lint::LargeIncludeFile, Lint::MacroUseImports, Lint::SelfNamedModuleFiles];

    /// The lints that read a crate's files again, and only where something turns them on.
    const OF_THE_FILES: [Lint; 2] = [Lint::DisallowedScriptIdents, Lint::LargeIncludeFile];

    #[derive(Debug, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Record {
        /// The allocations that a lint may have and need no reason.
        budget: u64,
        meters: BTreeMap<String, Entry>,
    }

    #[derive(Clone, Debug, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Entry {
        allocations: u64,
        calls: u64,
        /// The lints whose work it is. Each lint is in one line.
        lints: Vec<String>,
        /// Lints of other lines that have a part here, or whose findings pass through.
        #[serde(default)]
        also: Vec<String>,
        why: Option<String>,
    }

    type Counted = BTreeMap<&'static str, Work>;

    fn at(path: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join(path)
    }

    /// The corpus as one package: `x.rs.txt` is its module `x`.
    fn corpus() -> Memory {
        let mut files = vec![(PathBuf::from("Cargo.toml"), b"[package]\nname = \"corpus\"\nedition = \"2024\"\n".to_vec())];
        for entry in std::fs::read_dir(at("tests/speed/corpus")).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_str().unwrap().strip_suffix(".rs.txt").expect("a corpus file is `x.rs.txt`");
            files.push((format!("src/{name}.rs").into(), std::fs::read(&path).unwrap()));
        }
        files[1..].sort();
        let mut root = String::new();
        for (path, _) in &files[1..] {
            writeln!(root, "mod {};", path.file_stem().unwrap().to_str().unwrap()).unwrap();
        }
        files.push(("src/lib.rs".into(), root.into_bytes()));
        Memory::new(files)
    }

    /// Every lint on.
    fn every_lint() -> Config {
        let mut config = Config::with_every_preview();
        // At allow, these look at nothing.
        for lint in crate::syntax::scan::ON_DEMAND.iter().chain(&crate::cargo_metadata::LINTS).chain(&OF_THE_FILES) {
            config.set_on_command_line(lint.name(), crate::Level::Warn);
        }
        config
    }

    /// The work of a run on `files`, after one run that sets up what a process sets up once.
    fn cost(files: &dyn Files) -> Counted {
        let config = every_lint();
        let run = || drop(lint_files(files, &config, &mut Cache::default(), 1));
        run();
        counts(run)
    }

    /// The most that a meter with a line of `n` may count.
    fn most(n: u64) -> u64 {
        n + n * SLACK_PERCENT / 100
    }

    /// The most allocations that the meter of `entry` may count. One with no lint has less slack than a new lint's budget, however
    /// much it counts: the work of a lint that no meter is around would hide there.
    fn most_allocations(entry: &Entry, budget: u64) -> u64 {
        let most = most(entry.allocations);
        if entry.lints.is_empty() { most.min(entry.allocations + budget / 2) } else { most }
    }

    /// What is wrong with `counted`, by `record`.
    fn judge(counted: &Counted, record: &Record) -> Vec<String> {
        let mut out = Vec::new();
        for (name, work) in counted {
            let Some(entry) = record.meters.get(*name) else {
                out.push(format!("{name} has no line: {work:?}"));
                continue;
            };
            let allocations = (work.allocations, entry.allocations, most_allocations(entry, record.budget));
            for (what, (now, then, most)) in [("allocations", allocations), ("calls", (work.calls, entry.calls, most(entry.calls)))] {
                if now > most {
                    out.push(format!("{name} has {now} {what}, more than its {then} and the slack, {most}"));
                }
            }
            let lints = entry.lints.len() as u64;
            if lints > 0 && entry.allocations > record.budget * lints && entry.why.as_ref().is_none_or(String::is_empty) {
                let (n, budget) = (entry.allocations, record.budget);
                out.push(format!("{name} may have {n} allocations for {lints} lints: more than {budget} each needs a `why`"));
            }
        }
        let gone = record.meters.keys().filter(|name| !counted.contains_key(name.as_str()));
        out.extend(
            gone.map(|name| format!("{name} has a line and counts nothing: the corpus has none of what it looks at, or it is gone")),
        );
        out
    }

    /// What is wrong with the lints of the lines, each of `all` in one, and with where they `found` something: in the meter of
    /// their line, or in one that says `also`.
    fn misplaced(found: &Counted, record: &Record, all: &BTreeSet<&str>) -> Vec<String> {
        let mut out = Vec::new();
        let mut of: BTreeMap<&str, &str> = BTreeMap::new();
        for (meter, entry) in &record.meters {
            for lint in &entry.lints {
                if let Some(other) = of.insert(lint, meter) {
                    out.push(format!("{lint} is in the line of {other} and in that of {meter}: a lint has one meter"));
                }
            }
        }
        out.extend(all.iter().filter(|lint| !of.contains_key(*lint)).map(|lint| format!("{lint} is in no line")));
        out.extend(of.keys().filter(|lint| !all.contains(*lint)).map(|lint| format!("{lint} has a line and is no lint of the syntax")));
        for (meter, work) in found {
            let entry = record.meters.get(*meter);
            let has = |lint: &str| entry.is_some_and(|e| e.lints.iter().chain(&e.also).any(|l| l == lint));
            out.extend(work.found.iter().filter(|lint| !has(lint)).map(|lint| {
                let own = of.get(lint).unwrap_or(&"a line of its own");
                format!("{lint} found something in the meter {meter}, which doesn't have it: call it through `metered`, in {own}")
            }));
        }
        for (meter, entry) in &record.meters {
            let finds = |lint: &&String| found.get(meter.as_str()).is_some_and(|w| w.found.contains(lint.as_str()));
            let silent = |lint: &&String| !finds(lint) && !NEVER_FOUND.iter().any(|l| l.name() == lint.as_str());
            out.extend(entry.lints.iter().chain(&entry.also).filter(silent).map(|lint| {
                format!("{lint} is in the line of {meter} and finds nothing there in the fixtures: it is another's, or has no fixture")
            }));
        }
        out
    }

    /// Each meter's work, for a pull request to show.
    fn table(counted: &Counted, record: &Record) -> String {
        let all: u64 = counted.values().map(|w| w.allocations).sum();
        let share = |n: u64| n as f64 * 100.0 / all as f64;
        let mut out =
            String::from("| meter | lints | allocations | for each lint | of all | recorded | calls |\n|---|--:|--:|--:|--:|--:|--:|\n");
        let mut rows: Vec<_> = counted.iter().collect();
        rows.sort_by_key(|(name, w)| (std::cmp::Reverse(w.allocations), **name));
        for (name, w) in rows {
            let entry = record.meters.get(*name);
            let lints = entry.map_or(0, |e| e.lints.len() as u64);
            let each = w.allocations.checked_div(lints).map_or(String::new(), |n| n.to_string());
            let recorded = entry.map_or("none".into(), |e| e.allocations.to_string());
            let (n, calls) = (w.allocations, w.calls);
            writeln!(out, "| {name} | {lints} | {n} | {each} | {:.2}% | {recorded} | {calls} |", share(n)).unwrap();
        }
        let linting = |name: &&str| record.meters.get(*name).is_some_and(|e| !e.lints.is_empty());
        let of_lints: u64 = counted.iter().filter(|(name, _)| linting(name)).map(|(_, w)| w.allocations).sum();
        let lints = record.meters.values().map(|e| e.lints.len() as u64).sum::<u64>();
        let each = of_lints / lints.max(1);
        let budget = record.budget;
        writeln!(
            out,
            "\nAll: {all} allocations. The {lints} lints: {of_lints}, {each} each ({:.2}%). A new lint may have {budget}.",
            share(each)
        )
        .unwrap();
        out
    }

    /// `text` with the numbers of `counted`: a new meter gets a line with no lint, for its author to say which it has.
    fn updated(text: &str, record: &Record, counted: &Counted) -> String {
        let head = &text[..text.find("[meters]").expect("the record has `[meters]`")];
        let mut out = format!("{head}[meters]\n");
        for (name, w) in counted {
            let old = record.meters.get(*name);
            let why =
                old.and_then(|e| e.why.as_ref()).map_or(String::new(), |why| format!(", why = {}", serde_json::Value::from(why.as_str())));
            let names = |names: &[String]| format!("[{}]", names.iter().map(|n| format!("\"{n}\"")).collect::<Vec<_>>().join(", "));
            let lints = names(old.map_or(&[], |e| &e.lints));
            let also = old.filter(|e| !e.also.is_empty()).map_or(String::new(), |e| format!(", also = {}", names(&e.also)));
            let (n, calls) = (w.allocations, w.calls);
            writeln!(out, "{name} = {{ allocations = {n}, calls = {calls}, lints = {lints}{also}{why} }}").unwrap();
        }
        out
    }

    #[test]
    fn no_meter_counts_more_than_its_record() {
        let path = at("tests/speed/record.toml");
        let text = std::fs::read_to_string(&path).unwrap();
        let record: Record = toml::from_str(&text).unwrap();
        // For whoever ports a lint: what each costs on a real workspace. It judges nothing.
        if let Some(root) = std::env::var_os("NAGZ_SPEED_ON") {
            println!("{}", table(&cost(&crate::Dir::new(Path::new(&root))), &record));
            return;
        }
        let counted = cost(&corpus());
        if std::env::var_os("NAGZ_SPEED_UPDATE").is_some() {
            std::fs::write(&path, updated(&text, &record, &counted)).unwrap();
            return;
        }
        println!("{}", table(&counted, &record));
        let wrong = judge(&counted, &record);
        let help = "Make it look at less. If it must cost that, `NAGZ_SPEED_UPDATE=1 cargo t no_meter_counts` writes the numbers to \
                    tests/speed/record.toml, and a `why` there says why (README, \"Speed\")";
        assert!(wrong.is_empty(), "{}\n{help}", wrong.join("\n"));
    }

    /// The paths of the files under `dir`, in it and below it.
    fn files_below(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() { files_below(&path, out) } else { out.push(path) }
        }
    }

    /// The crates of the fixtures as the scoreboard makes them: one of each `x.rs.txt`, with the options in `x.clippy.toml` and the
    /// files in `x/`, and one of each `x.toml.txt`, a manifest.
    fn fixtures() -> Vec<Memory> {
        let mut all = Vec::new();
        files_below(&at("fixtures"), &mut all);
        all.sort();
        let read = |path: &Path| std::fs::read(path).unwrap();
        let mut out = Vec::new();
        for path in &all {
            let name = path.file_name().unwrap().to_str().unwrap();
            if name.ends_with(".toml.txt") {
                out.push(Memory::new([(PathBuf::from("Cargo.toml"), read(path)), (PathBuf::from("src/lib.rs"), Vec::new())]));
                continue;
            }
            let Some(name) = name.strip_suffix(".rs.txt") else { continue };
            let text = read(path);
            let directory = path.parent().and_then(Path::file_name).and_then(|n| n.to_str());
            let edition = directory.and_then(|n| n.strip_prefix("edition-")).unwrap_or("2024");
            let root = if text.starts_with(b"// bin: ") { "src/main.rs" } else { "src/lib.rs" };
            let manifest = format!("[package]\nname = \"fixture\"\nedition = \"{edition}\"\n");
            let mut files = vec![(PathBuf::from("Cargo.toml"), manifest.into_bytes()), (root.into(), text)];
            let options = path.with_file_name(format!("{name}.clippy.toml"));
            if options.is_file() {
                files.push(("clippy.toml".into(), read(&options)));
            }
            let beside = path.with_file_name(name);
            for loaded in all.iter().filter(|p| p.starts_with(&beside)) {
                let to = loaded.strip_prefix(path.parent().unwrap()).unwrap().to_str().unwrap();
                files.push((Path::new("src").join(to.strip_suffix(".txt").unwrap_or(to)), read(loaded)));
            }
            out.push(Memory::new(files));
        }
        out
    }

    /// A lint that is called without `metered`, or in the meter of others that don't name it, has its findings there.
    #[test]
    fn every_lint_finds_in_its_own_meter() {
        let record: Record = toml::from_str(&std::fs::read_to_string(at("tests/speed/record.toml")).unwrap()).unwrap();
        let config = every_lint();
        let crates = fixtures();
        let next = std::sync::atomic::AtomicUsize::new(0);
        let work = || {
            let mut found = Counted::new();
            while let Some(files) = crates.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
                for (name, work) in counts(|| drop(lint_files(files, &config, &mut Cache::default(), 1))) {
                    found.entry(name).or_default().found.extend(work.found);
                }
            }
            found
        };
        let threads = std::thread::available_parallelism().map_or(1, usize::from);
        let mut found = Counted::new();
        std::thread::scope(|scope| {
            let workers: Vec<_> = (0..threads).map(|_| scope.spawn(work)).collect();
            for (name, work) in workers.into_iter().flat_map(|w| w.join().unwrap()) {
                found.entry(name).or_default().found.extend(work.found);
            }
        });
        // Those that need types have no part in the walk over the syntax.
        let all: BTreeSet<&str> = Lint::ALL.iter().filter(|lint| !lint.needs_types()).map(|lint| lint.name()).collect();
        let wrong = misplaced(&found, &record, &all);
        assert!(wrong.is_empty(), "{}\nThe lines are in tests/speed/record.toml (README, \"Speed\")", wrong.join("\n"));
    }

    #[test]
    fn a_lint_has_one_meter_and_finds_in_it() {
        let names = |names: &[&str]| names.iter().map(ToString::to_string).collect::<Vec<_>>();
        let line = |lints: &[&str], also: &[&str]| Entry { allocations: 1, calls: 1, lints: names(lints), also: names(also), why: None };
        let wrong = |lines: &[(&str, Entry)], found: &[(&'static str, &[&'static str])]| {
            let record = Record { budget: 100, meters: lines.iter().map(|(name, e)| ((*name).to_string(), e.clone())).collect() };
            let found = found.iter().map(|(name, lints)| (*name, Work { found: lints.iter().copied().collect(), ..Work::default() }));
            misplaced(&found.collect(), &record, &BTreeSet::from(["a", "b"])).len()
        };
        let right = [("one", line(&["a"], &[])), ("two", line(&["b"], &["a"])), ("rest", line(&[], &[]))];
        assert_eq!(wrong(&right, &[("one", &["a"]), ("two", &["a", "b"])]), 0);
        assert_eq!(wrong(&right, &[("one", &["a"]), ("two", &["a", "b"]), ("rest", &["a"])]), 1, "without a meter");
        assert_eq!(wrong(&right, &[("one", &["a", "b"]), ("two", &["a", "b"])]), 1, "in another's meter");
        assert_eq!(wrong(&right, &[("one", &["a"]), ("two", &["b"])]), 1, "an `also` that isn't so");
        assert_eq!(wrong(&right[..1], &[("one", &["a"])]), 1, "a lint without a line");
        let twice = [("one", line(&["a"], &[])), ("two", line(&["a", "b"], &[]))];
        assert_eq!(wrong(&twice, &[("one", &["a"]), ("two", &["a", "b"])]), 1, "a lint with two");
    }

    #[test]
    fn the_same_work_counts_the_same() {
        let files = corpus();
        let first = cost(&files);
        assert!(first.values().map(|w| w.allocations).sum::<u64>() > 100_000, "{first:?}");
        for _ in 0..5 {
            let again = cost(&files);
            assert_eq!(again.keys().collect::<Vec<_>>(), first.keys().collect::<Vec<_>>());
            for (name, w) in &again {
                assert_eq!(w.calls, first[name].calls, "{name}");
                // A set's order is new in each run, and a search in one may stop sooner or later.
                let (before, now) = (first[name].allocations, w.allocations);
                assert!(now.abs_diff(before) <= 2 + before / 1000, "{name}: {before} then {now}");
            }
        }
    }

    /// `main_recursion` on one function with many calls of `main`: twice the calls are about twice the work.
    #[test]
    fn main_recursion_grows_linearly_with_the_calls_in_a_function() {
        let work = |calls: usize| {
            let body = "    main();\n".repeat(calls);
            let text = format!("fn main() {{\n    f();\n}}\nfn f() {{\n    let _x = 1;\n{body}}}\n");
            let files = Memory::new([
                (PathBuf::from("Cargo.toml"), b"[package]\nname = \"x\"\nedition = \"2024\"\n".to_vec()),
                (PathBuf::from("src/main.rs"), text.into_bytes()),
            ]);
            let counted = cost(&files);
            counted.values().map(|w| w.allocations).sum::<u64>()
        };
        let (small, big) = (work(200), work(800));
        // Linear is 4 times; quadratic is 16.
        assert!(big < small * 6, "200 calls: {small} allocations, 800 calls: {big}");
    }

    /// A family none of whose lints is on is not run: what a lint in preview costs is nothing. A family with no list in
    /// `FAMILIES` is run all the same, and so are the lints outside of that table.
    #[test]
    fn a_family_with_no_lint_on_costs_nothing() {
        let text = std::fs::read_to_string(at("tests/speed/corpus/git.rs.txt")).unwrap();
        let work = |config: &Config| counts(|| drop(crate::lint_source(&text, config)));
        let listed = crate::syntax::listed_meters();
        let run = |counted: &Counted| counted.keys().filter(|name| listed.contains(*name)).count();
        let every = work(&Config::default());
        assert!(run(&every) > 15, "{every:?}");
        let mut off = Config::default();
        off.on = crate::preview::LintSet::of(&[]);
        let none = work(&off);
        assert_eq!(run(&none), 0, "{none:?}");
        let all = |counted: &Counted| counted.values().map(|w| w.allocations).sum::<u64>();
        assert!(all(&none) * 10 < all(&every) * 9, "{} of {}", all(&none), all(&every));
    }

    #[test]
    fn work_counts_for_the_innermost_meter() {
        let boxes = |n: u64| (0..n).for_each(|i| drop(std::hint::black_box(Box::new(i))));
        let counted = counts(|| {
            boxes(3);
            super::metered("outer", || {
                boxes(5);
                super::metered("inner", || boxes(7));
                super::metered("inner", || boxes(1));
                boxes(2);
            });
        });
        let work = |allocations, calls| Work { allocations, calls, ..Work::default() };
        assert_eq!(counted, BTreeMap::from([("rest", work(3, 1)), ("outer", work(7, 1)), ("inner", work(8, 2))]));
    }

    #[test]
    fn a_rise_a_new_meter_and_a_costly_lint_need_a_line() {
        let entry = |allocations, lints: usize, why: Option<&str>| Entry {
            allocations,
            calls: 10,
            lints: (0..lints).map(|i| i.to_string()).collect(),
            also: Vec::new(),
            why: why.map(String::from),
        };
        let record = |entries: &[(&str, Entry)]| Record {
            budget: 100,
            meters: entries.iter().map(|(name, e)| ((*name).to_string(), e.clone())).collect(),
        };
        let work = |allocations, calls| Work { allocations, calls, ..Work::default() };
        let one = |w: Work, e: Entry| judge(&BTreeMap::from([("a", w)]), &record(&[("a", e)])).len();
        assert_eq!(one(work(102, 10), entry(100, 1, None)), 0, "the slack");
        assert_eq!(one(work(103, 10), entry(100, 1, None)), 1, "a rise");
        assert_eq!(one(work(100, 11), entry(100, 1, None)), 1, "more calls");
        assert_eq!(one(work(10, 1), entry(100, 1, None)), 0, "a fall");
        assert_eq!(one(work(150, 10), entry(150, 1, None)), 1, "over the budget");
        assert_eq!(one(work(150, 10), entry(150, 1, Some(""))), 1, "an empty reason");
        assert_eq!(one(work(150, 10), entry(150, 1, Some("it parses"))), 0, "with a reason");
        assert_eq!(one(work(150, 10), entry(150, 2, None)), 0, "two lints");
        assert_eq!(one(work(150, 10), entry(150, 0, None)), 0, "no lint");
        // 2% of these is more than the budget of a new lint, which could hide there without a meter.
        assert_eq!(one(work(10_050, 10), entry(10_000, 0, None)), 0, "the slack of what no lint has");
        assert_eq!(one(work(10_051, 10), entry(10_000, 0, None)), 1, "a new lint's work in what no lint has");
        assert_eq!(judge(&BTreeMap::from([("a", work(1, 1))]), &record(&[])).len(), 1, "a new meter");
        assert_eq!(judge(&BTreeMap::new(), &record(&[("a", entry(1, 1, None))])).len(), 1, "a meter that is gone");
    }

    /// The type engine is most of a rust-analyzer: only a build with the `types` feature has it.
    #[test]
    fn the_default_build_has_no_type_engine() {
        let manifest = at("Cargo.toml");
        let tree = std::process::Command::new(env!("CARGO"))
            .args(["tree", "--locked", "--offline", "--edges", "normal", "--prefix", "none", "--format", "{p}", "--manifest-path"])
            .arg(&manifest)
            .output()
            .unwrap();
        assert!(tree.status.success(), "{}", String::from_utf8_lossy(&tree.stderr));
        let built: BTreeSet<String> =
            String::from_utf8(tree.stdout).unwrap().lines().filter_map(|l| l.split(' ').next()).map(String::from).collect();
        let rust_analyzer: Vec<&str> = built
            .iter()
            .map(String::as_str)
            .filter(|n| n.starts_with("ra_ap_") || n.starts_with("ra-ap-") || n.starts_with("salsa"))
            .collect();
        assert_eq!(rust_analyzer, ["ra-ap-rustc_lexer", "ra_ap_edition", "ra_ap_parser", "ra_ap_stdx", "ra_ap_syntax"], "{built:?}");
    }
}
