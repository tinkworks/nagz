//! What each lint costs, in work and not in time, so that a busy machine can't change the answer (README, "Speed").
//!
//! The work is the allocations in a lint, and apart from them its calls. rowan allocates each node and token that a walk
//! visits, so a lint that looks at more of the tree counts more. A call that returns at once allocates nothing; the calls
//! show a lint that is called on more nodes than before. It is counted on one worker, over the files of
//! `tests/speed/corpus`, which no change edits.

use allocation_counter::{measure, opt_out};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;

/// What isn't in a [`metered`]: reading, parsing, the module tree, the walk and the levels.
const REST: &str = "rest";

/// What a meter counted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Work {
    pub(crate) allocations: u64,
    pub(crate) calls: u64,
}

thread_local! {
    static COUNTS: RefCell<BTreeMap<&'static str, Work>> = const { RefCell::new(BTreeMap::new()) };
    /// The allocations in the meters that the one that is open has in it.
    static INNER: Cell<u64> = const { Cell::new(0) };
    static ON: Cell<bool> = const { Cell::new(false) };
}

/// [`crate::work::metered`]: the work of `check` counts for `name`, without that of the meters in it.
pub(crate) fn metered<R>(name: &'static str, check: impl FnOnce() -> R) -> R {
    if !ON.get() {
        return check();
    }
    let around = INNER.replace(0);
    let mut out = None;
    let all = measure(|| out = Some(check())).count_total;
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

/// [`crate::work::counting`]: whether this thread counts.
pub(crate) fn counting() -> bool {
    ON.get()
}

/// [`crate::work::carry`]: on a worker of a thread that counts, the work of `run` there, rest included.
pub(crate) fn carry<R>(counting: bool, run: impl FnOnce() -> R) -> (R, BTreeMap<&'static str, Work>) {
    if !counting {
        return (run(), BTreeMap::new());
    }
    let mut out = None;
    let mut counted = counts(|| out = Some(run()));
    // The worker's rest is the rest of the call that started it.
    if let Some(rest) = counted.get_mut(REST) {
        rest.calls = rest.calls.saturating_sub(1);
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
            }
        });
    });
}

/// The work of `run` on this thread and on the workers it starts, by meter.
fn counts(run: impl FnOnce()) -> BTreeMap<&'static str, Work> {
    COUNTS.take();
    ON.set(true);
    metered(REST, run);
    ON.set(false);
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
        /// How many lints the meter has.
        lints: u64,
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

    /// The work of a run on `files`, after one run that sets up what a process sets up once.
    fn cost(files: &dyn Files) -> Counted {
        let mut config = Config::with_every_preview();
        // At allow, these look at nothing.
        for lint in crate::syntax::scan::ON_DEMAND {
            config.set_on_command_line(lint.name(), crate::Level::Warn);
        }
        let run = || drop(lint_files(files, &config, &mut Cache::default(), 1));
        run();
        counts(run)
    }

    fn most(n: u64) -> u64 {
        n + n * SLACK_PERCENT / 100
    }

    /// What is wrong with `counted`, by `record`.
    fn judge(counted: &Counted, record: &Record) -> Vec<String> {
        let mut out = Vec::new();
        for (name, work) in counted {
            let Some(entry) = record.meters.get(*name) else {
                out.push(format!("{name} has no line: {work:?}"));
                continue;
            };
            for (what, now, then) in [("allocations", work.allocations, entry.allocations), ("calls", work.calls, entry.calls)] {
                if now > most(then) {
                    out.push(format!("{name} has {now} {what}, more than its {then} and {SLACK_PERCENT}%"));
                }
            }
            if entry.lints > 0 && entry.allocations > record.budget * entry.lints && entry.why.as_ref().is_none_or(String::is_empty) {
                let (n, lints, budget) = (entry.allocations, entry.lints, record.budget);
                out.push(format!("{name} may have {n} allocations for {lints} lints: more than {budget} each needs a `why`"));
            }
        }
        let gone = record.meters.keys().filter(|name| !counted.contains_key(name.as_str()));
        out.extend(
            gone.map(|name| format!("{name} has a line and counts nothing: the corpus has none of what it looks at, or it is gone")),
        );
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
            let lints = entry.map_or(0, |e| e.lints);
            let each = w.allocations.checked_div(lints).map_or(String::new(), |n| n.to_string());
            let recorded = entry.map_or("none".into(), |e| e.allocations.to_string());
            let (n, calls) = (w.allocations, w.calls);
            writeln!(out, "| {name} | {lints} | {n} | {each} | {:.2}% | {recorded} | {calls} |", share(n)).unwrap();
        }
        let linting = |name: &&str| record.meters.get(*name).is_some_and(|e| e.lints > 0);
        let of_lints: u64 = counted.iter().filter(|(name, _)| linting(name)).map(|(_, w)| w.allocations).sum();
        let lints: u64 = record.meters.values().map(|e| e.lints).sum();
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

    /// `text` with the numbers of `counted`: a new meter gets a line with no lint, for its author to say how many it has.
    fn updated(text: &str, record: &Record, counted: &Counted) -> String {
        let head = &text[..text.find("[meters]").expect("the record has `[meters]`")];
        let mut out = format!("{head}[meters]\n");
        for (name, w) in counted {
            let old = record.meters.get(*name);
            let why =
                old.and_then(|e| e.why.as_ref()).map_or(String::new(), |why| format!(", why = {}", serde_json::Value::from(why.as_str())));
            let (n, calls, lints) = (w.allocations, w.calls, old.map_or(0, |e| e.lints));
            writeln!(out, "{name} = {{ allocations = {n}, calls = {calls}, lints = {lints}{why} }}").unwrap();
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
        let mut wrong = judge(&counted, &record);
        let lints: u64 = record.meters.values().map(|e| e.lints).sum();
        // Those that need types have no part in the walk over the syntax.
        let here = Lint::ALL.iter().filter(|lint| !lint.needs_types()).count();
        if lints != here as u64 {
            wrong.push(format!("the meters have {lints} lints and nagz has {here}"));
        }
        let help = "Make it look at less. If it must cost that, `NAGZ_SPEED_UPDATE=1 cargo t no_meter_counts` writes the numbers to \
                    tests/speed/record.toml, and a `why` there says why (README, \"Speed\")";
        assert!(wrong.is_empty(), "{}\n{help}", wrong.join("\n"));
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
        let work = |allocations, calls| Work { allocations, calls };
        assert_eq!(counted, BTreeMap::from([("rest", work(3, 1)), ("outer", work(7, 1)), ("inner", work(8, 2))]));
    }

    #[test]
    fn a_rise_a_new_meter_and_a_costly_lint_need_a_line() {
        let entry = |allocations, lints, why: Option<&str>| Entry { allocations, calls: 10, lints, why: why.map(String::from) };
        let record = |entries: &[(&str, Entry)]| Record {
            budget: 100,
            meters: entries.iter().map(|(name, e)| ((*name).to_string(), e.clone())).collect(),
        };
        let work = |allocations, calls| Work { allocations, calls };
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
