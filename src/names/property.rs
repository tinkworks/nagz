//! The rule at the top of [`super`], measured: crates that a generator writes, with modules that `pub use` each other's
//! names and globs, aliases and `cfg`s, are read as main read them ([`super::main_rule`]) and as this code reads them,
//! and each item that main exports and this code doesn't is looked up in rustc, in each build of the crate that has it:
//! it must be one that rustc doesn't export (`unreachable_pub` says so) in every one. A silent miss is a crate that fails.
//!
//! The builds are the eight that three names make: a feature, and two names that a build script may set. Others
//! (`unix`, `target_os`) can't be set by a flag, so `cfg::implies` has its own tests.

use super::{Names, main_rule};
use crate::Memory;
use crate::krate::Crate;
use crate::outline::{Attrs, Item, outline};
use std::collections::{BTreeSet, HashMap};
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::PathBuf;
use std::process::{Command, Stdio};

/// The names a `cfg` has, in the order of the bits of a build.
const ATOMS: [&str; 3] = ["feature = \"a\"", "w", "x"];
/// The flags that turn them on.
const FLAGS: [&str; 3] = ["feature=\"a\"", "w", "x"];
const BUILDS: u8 = 1 << ATOMS.len();

#[derive(Clone, Debug)]
enum Pred {
    Atom(usize),
    Not(Box<Pred>),
    All(Vec<Pred>),
    Any(Vec<Pred>),
}

impl Pred {
    fn text(&self) -> String {
        let join = |of: &[Pred]| of.iter().map(Pred::text).collect::<Vec<_>>().join(", ");
        match self {
            Pred::Atom(i) => ATOMS[*i].to_string(),
            Pred::Not(of) => format!("not({})", of.text()),
            Pred::All(of) => format!("all({})", join(of)),
            Pred::Any(of) => format!("any({})", join(of)),
        }
    }

    fn holds(&self, build: u8) -> bool {
        match self {
            Pred::Atom(i) => build >> i & 1 == 1,
            Pred::Not(of) => !of.holds(build),
            Pred::All(of) => of.iter().all(|p| p.holds(build)),
            Pred::Any(of) => of.iter().any(|p| p.holds(build)),
        }
    }
}

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as usize % n
    }

    /// One time in `n`.
    fn one_in(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }

    fn atom(&mut self) -> Pred {
        Pred::Atom(self.below(ATOMS.len()))
    }

    fn pred(&mut self) -> Pred {
        match self.below(7) {
            0..=2 => self.atom(),
            3 | 4 => Pred::Not(Box::new(self.atom())),
            5 => Pred::All(vec![self.atom(), self.atom()]),
            _ => Pred::Any(vec![self.atom(), self.atom()]),
        }
    }

    fn maybe_pred(&mut self, one_in: usize) -> Option<Pred> {
        self.one_in(one_in).then(|| self.pred())
    }
}

enum Entry {
    Fn {
        name: &'static str,
        cfg: Option<Pred>,
    },
    /// `use path;`, `use path::*;`, and `use path as name;`.
    Use {
        text: String,
        public: bool,
        cfg: Option<Pred>,
    },
    Mod(usize),
}

struct Module {
    name: String,
    parent: Option<usize>,
    public: bool,
    cfg: Option<Pred>,
    entries: Vec<Entry>,
}

/// A crate that a seed gives.
struct Case {
    modules: Vec<Module>,
    rng: Rng,
}

/// An item that the lint is about: a function, by its module and its place among the functions there.
struct Function {
    at: (usize, usize),
    line: usize,
    cfgs: Vec<Pred>,
}

const NAMES: [&str; 3] = ["f", "g", "h"];

impl Case {
    fn generate(seed: u64) -> Case {
        let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        for _ in 0..4 {
            rng.below(2);
        }
        let mut case = Case { modules: Vec::new(), rng: Rng(1) };
        case.module(&mut rng, None, 0);
        case.rng = rng;
        case.fill();
        case
    }

    /// A module, then the modules in it (so that the modules are where the outline puts them), and each is an entry of its
    /// parent.
    fn module(&mut self, rng: &mut Rng, parent: Option<usize>, depth: usize) -> usize {
        let me = self.modules.len();
        let name = if parent.is_none() { String::new() } else { format!("m{me}") };
        // The root has no `cfg` of its own.
        let (public, cfg) = (rng.one_in(3), if parent.is_some() { rng.maybe_pred(4) } else { None });
        self.modules.push(Module { name, parent, public, cfg, entries: Vec::new() });
        if let Some(parent) = parent {
            self.modules[parent].entries.push(Entry::Mod(me));
        }
        let children = if depth >= 2 {
            0
        } else if depth == 0 {
            2 + rng.below(3)
        } else {
            rng.below(2)
        };
        for _ in 0..children {
            self.module(rng, Some(me), depth + 1);
        }
        me
    }

    /// Whether the module `inner` is the module `outer` or in it.
    fn inside(&self, inner: usize, outer: usize) -> bool {
        std::iter::successors(Some(inner), |&m| self.modules[m].parent).any(|m| m == outer)
    }

    /// The modules that a path in `from` can name: private modules are seen from the module that has them, and in it.
    fn visible(&self, from: usize) -> Vec<usize> {
        (0..self.modules.len()).filter(|&to| self.modules[to].parent.is_none_or(|parent| self.inside(from, parent))).collect()
    }

    /// The `cfg`s of the modules that `to` is in, and its own.
    fn chain(&self, to: usize) -> Vec<Pred> {
        let mut chain: Vec<Pred> =
            std::iter::successors(Some(to), |&m| self.modules[m].parent).filter_map(|m| self.modules[m].cfg.clone()).collect();
        chain.reverse();
        chain
    }

    /// A path from the module `from` to the module `to`, as it can be written in a `use`.
    fn path(&self, rng: &mut Rng, from: usize, to: usize) -> String {
        let mut chain = vec![];
        let mut at = to;
        while let Some(parent) = self.modules[at].parent {
            chain.push(self.modules[at].name.as_str());
            at = parent;
        }
        chain.reverse();
        let absolute = std::iter::once("crate").chain(chain.iter().copied()).collect::<Vec<_>>().join("::");
        let parent = |m: usize| self.modules[m].parent;
        let mut options = vec![absolute.clone(), absolute];
        if to == from {
            options.push("self".to_string());
        } else if parent(to) == Some(from) {
            options.push(self.modules[to].name.clone());
            options.push(format!("self::{}", self.modules[to].name));
        } else if parent(to) == parent(from) && parent(from).is_some() {
            options.push(format!("super::{}", self.modules[to].name));
        } else if Some(to) == parent(from) {
            options.push("super".to_string());
        }
        options.swap_remove(rng.below(options.len()))
    }

    /// The functions that the modules have themselves, with the `cfg`s that each is under.
    fn direct(&self, of: &[usize]) -> Vec<(usize, &'static str, Vec<Pred>)> {
        let mut out = Vec::new();
        for &m in of {
            for entry in &self.modules[m].entries {
                if let Entry::Fn { name, cfg } = entry {
                    out.push((m, *name, self.chain(m).into_iter().chain(cfg.clone()).collect()));
                }
            }
        }
        out
    }

    /// `cfgs` as one `cfg`, when most of the time what is imported is there when the `use` is.
    fn when(rng: &mut Rng, cfgs: Vec<Pred>) -> Option<Pred> {
        if cfgs.is_empty() || rng.one_in(4) { rng.maybe_pred(3) } else { Some(Pred::All(cfgs)) }
    }

    /// The functions of each module, then what imports them.
    fn fill(&mut self) {
        let mut rng = std::mem::replace(&mut self.rng, Rng(1));
        let count = self.modules.len();
        for module in &mut self.modules {
            let mut names = NAMES.to_vec();
            for _ in 0..=rng.below(3) {
                if names.is_empty() {
                    break;
                }
                let name = names.swap_remove(rng.below(names.len()));
                let cfg = rng.maybe_pred(3);
                module.entries.push(Entry::Fn { name, cfg });
            }
        }
        for m in 0..count {
            let visible = self.visible(m);
            let mut taken: Vec<&str> = self.direct(&[m]).iter().map(|(_, name, _)| *name).collect();
            let mut aliases = 0;
            for _ in 0..=rng.below(4) {
                let to = visible[rng.below(visible.len())];
                let path = self.path(&mut rng, m, to);
                let public = !rng.one_in(4);
                let entries = match rng.below(20) {
                    0..=7 if to != m => {
                        let cfg = Self::when(&mut rng, self.chain(to));
                        let glob = |public, cfg| Entry::Use { text: format!("{path}::*"), public, cfg };
                        // Once more, at times: for others or not, and in the same builds, in the other ones or in some.
                        let again = rng.one_in(3).then(|| {
                            let public = rng.one_in(2);
                            let cfg = match (rng.below(3), &cfg) {
                                (0, _) => cfg.clone(),
                                (1, Some(cfg)) => Some(Pred::Not(Box::new(cfg.clone()))),
                                _ => rng.maybe_pred(2),
                            };
                            glob(public, cfg)
                        });
                        std::iter::once(glob(public, cfg)).chain(again).collect()
                    }
                    8..=15 => {
                        // A function of the module, most of the time, so that the import resolves in each build that has it.
                        let direct = self.direct(&[to]);
                        let (name, cfgs) = if direct.is_empty() || rng.one_in(5) {
                            (NAMES[rng.below(NAMES.len())], Vec::new())
                        } else {
                            let (_, name, cfgs) = &direct[rng.below(direct.len())];
                            (*name, cfgs.clone())
                        };
                        let renamed = NAMES[rng.below(NAMES.len())];
                        let (name_here, text) = if rng.one_in(4) {
                            (renamed, format!("{path}::{name} as {renamed}"))
                        } else {
                            (name, format!("{path}::{name}"))
                        };
                        if taken.contains(&name_here) {
                            continue;
                        }
                        taken.push(name_here);
                        vec![Entry::Use { text, public, cfg: Self::when(&mut rng, cfgs) }]
                    }
                    _ => {
                        // An alias of a module, under a `cfg`, and a glob of the alias.
                        let alias = format!("al{aliases}");
                        aliases += 1;
                        let cfg = rng.maybe_pred(2);
                        let glob_cfg = if rng.one_in(3) { rng.maybe_pred(2) } else { cfg.clone() };
                        vec![
                            Entry::Use { text: format!("{path} as {alias}"), public: false, cfg },
                            Entry::Use { text: format!("{alias}::*"), public, cfg: glob_cfg },
                        ]
                    }
                };
                for entry in entries {
                    // Anywhere: the modules keep their order.
                    let own = &mut self.modules[m].entries;
                    own.insert(rng.below(own.len() + 1), entry);
                }
            }
        }
    }

    /// The source, and the functions in it.
    fn render(&self) -> (String, Vec<Function>) {
        let (mut out, mut functions) = (String::new(), Vec::new());
        self.write(0, &mut out, &mut functions, &mut Vec::new());
        (out, functions)
    }

    fn write(&self, m: usize, out: &mut String, functions: &mut Vec<Function>, above: &mut Vec<Pred>) {
        let module = &self.modules[m];
        let mark = above.len();
        above.extend(module.cfg.clone());
        let mut own_functions = 0;
        for entry in &module.entries {
            let cfg = |cfg: &Option<Pred>| cfg.as_ref().map_or(String::new(), |c| format!("#[cfg({})] ", c.text()));
            let public = |public: bool| if public { "pub " } else { "" };
            match entry {
                Entry::Fn { name, cfg: own } => {
                    let line = out.lines().count() + 1;
                    functions.push(Function { at: (m, own_functions), line, cfgs: above.iter().cloned().chain(own.clone()).collect() });
                    own_functions += 1;
                    let _ = writeln!(out, "{}pub unsafe fn {name}() {{}}", cfg(own));
                }
                Entry::Use { text, public: p, cfg: own } => {
                    let _ = writeln!(out, "{}{}use {text};", cfg(own), public(*p));
                }
                Entry::Mod(child) => {
                    let inner = &self.modules[*child];
                    let _ = writeln!(out, "{}{}mod {} {{", cfg(&inner.cfg), public(inner.public), inner.name);
                    self.write(*child, out, functions, above);
                    let _ = writeln!(out, "}}");
                }
            }
        }
        above.truncate(mark);
    }
}

/// The lines of `text` that rustc finds an unreachable `pub` item on, in `build`, and whether it finds a name that globs
/// give ambiguous; none when it doesn't compile there.
fn hidden(text: &str, build: u8, edition: u16) -> Option<(BTreeSet<usize>, bool)> {
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
    let mut command = Command::new(rustc);
    // With `-o -` rustc still makes a file for the metadata where it runs: in the target directory's `tmp`, as the tests
    // that have `CARGO_TARGET_TMPDIR` write there (a unit test has no such variable, but its binary is in `target/debug/deps`).
    let tmp = std::env::current_exe().ok().and_then(|exe| Some(exe.ancestors().nth(3)?.join("tmp")));
    if let Some(tmp) = tmp.filter(|tmp| std::fs::create_dir_all(tmp).is_ok()) {
        command.current_dir(tmp);
    }
    command.args(["--edition", &edition.to_string(), "--crate-type", "lib", "--crate-name", "generated", "--emit=metadata", "-o", "-"]);
    command.args(["-W", "unreachable_pub", "-A", "unused", "--error-format=short"]);
    for flag in FLAGS.iter().enumerate().filter(|(i, _)| build >> i & 1 == 1).map(|(_, flag)| flag) {
        command.args(["--cfg", flag]);
    }
    command.arg("-");
    let mut child = command.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().expect("rustc runs");
    let mut stdin = child.stdin.take().expect("stdin");
    let bytes = text.as_bytes().to_vec();
    let writer = std::thread::spawn(move || stdin.write_all(&bytes));
    let out = child.wait_with_output().expect("rustc finishes");
    let _ = writer.join();
    if !out.status.success() {
        return None;
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    let lines = stderr.lines().filter(|l| l.contains("unreachable `pub` item"));
    let lines: BTreeSet<usize> = lines.filter_map(|l| l.strip_prefix("<anon>:")?.split(':').next()?.parse().ok()).collect();
    Some((lines, stderr.contains("ambiguous glob re-exports")))
}

/// The crate of `text`, as this code reads it, as it reads it when a name hides whatever its `cfg`, and as main read it: whether each function (or type) of
/// each module is exported. By the functions alone, as the outline has items of its own beside those that are written.
fn exported(text: &str, edition: u16) -> [Vec<Vec<bool>>; 3] {
    let root = PathBuf::new();
    let outlines = HashMap::from([(root.clone(), outline(text, 2024))]);
    let mut krate = Crate::walk(&root, &Attrs::default(), &outlines, &Memory::default(), &crate::krate::Cut::default());
    krate.edition_2015 = edition == 2015;
    let (this, plain, main) = (Names::new(&krate), Names::reading(&krate, false), main_rule::Names::new(&krate));
    let by = |at: &dyn Fn(usize, usize) -> bool| -> Vec<Vec<bool>> {
        let is_one = |item: &Item| matches!(item, Item::Fn { .. } | Item::Type { .. });
        let functions = |m: usize| krate.modules[m].items.iter().enumerate().filter(move |(_, item)| is_one(item));
        (0..krate.modules.len()).map(|m| functions(m).map(|(i, _)| at(m, i)).collect()).collect()
    };
    [by(&|m, i| this.exported(m, i)), by(&|m, i| plain.exported(m, i)), by(&|m, i| main.exported(m, i))]
}

/// What a seed found: the items that this code leaves out, of those that main reports, and the ones that rustc has.
#[derive(Default)]
struct Outcome {
    /// Crates that compile in some build.
    compiled: usize,
    /// Items that main exports, that exist in some build that compiles.
    items: usize,
    /// Of those, the ones that this code doesn't export.
    lost: usize,
    /// Of those, the ones that some build has exported: a silent miss.
    missed: Vec<String>,
    /// Items that this reads out and main doesn't, that no build that has them exports, in builds where no name is
    /// ambiguous (a finding too many there is accepted): a false finding.
    false_findings: Vec<String>,
}

fn run(seed: u64) -> Outcome {
    let case = Case::generate(seed);
    let (text, functions) = case.render();
    let [this, plain, main] = exported(&text, 2021);
    let mut out = Outcome::default();
    let builds: Vec<(u8, (BTreeSet<usize>, bool))> = (0..BUILDS).filter_map(|build| Some((build, hidden(&text, build, 2021)?))).collect();
    out.compiled = usize::from(!builds.is_empty());
    for function in functions.iter().filter(|f| !plain[f.at.0][f.at.1] && this[f.at.0][f.at.1]) {
        let exists: Vec<_> = builds.iter().filter(|(build, _)| function.cfgs.iter().all(|c| c.holds(*build))).collect();
        // A build that doesn't compile may be the one that has the item exported: judge only crates that compile in all.
        if builds.len() == usize::from(BUILDS)
            && !exists.is_empty()
            && exists.iter().all(|(_, (hidden, ambiguous))| !ambiguous && hidden.contains(&function.line))
        {
            out.false_findings.push(format!("seed {seed}: line {} is exported in no build that has it:\n{text}", function.line));
        }
    }
    for function in functions.iter().filter(|f| main[f.at.0][f.at.1]) {
        let exists: Vec<_> = builds.iter().filter(|(build, _)| function.cfgs.iter().all(|c| c.holds(*build))).collect();
        if exists.is_empty() {
            continue;
        }
        out.items += 1;
        if this[function.at.0][function.at.1] {
            continue;
        }
        out.lost += 1;
        // Hidden in every build that has it, or a build where rustc exports it, which is a miss.
        if let Some((build, _)) = exists.iter().find(|(_, (hidden, _))| !hidden.contains(&function.line)) {
            out.missed.push(format!("seed {seed}: line {} is exported in build {build:#05b}:\n{text}", function.line));
        }
    }
    out
}

/// Seeds to try: more with `NAGZ_PROPERTY_SEEDS`.
fn seeds() -> u64 {
    std::env::var("NAGZ_PROPERTY_SEEDS").ok().and_then(|n| n.parse().ok()).unwrap_or(60)
}

#[test]
fn an_item_that_main_exports_and_this_does_not_is_hidden_in_every_build_that_has_it() {
    let threads = std::thread::available_parallelism().map_or(1, std::num::NonZero::get).min(4) as u64;
    let seeds = seeds();
    let outcomes: Vec<Outcome> = std::thread::scope(|scope| {
        let workers: Vec<_> =
            (0..threads).map(|t| scope.spawn(move || (t..seeds).step_by(threads as usize).map(run).collect::<Vec<_>>())).collect();
        workers.into_iter().flat_map(|w| w.join().expect("a seed")).collect()
    });
    let (compiled, items, lost) = outcomes.iter().fold((0, 0, 0), |(c, i, l), o| (c + o.compiled, i + o.items, l + o.lost));
    let missed: Vec<&String> = outcomes.iter().flat_map(|o| &o.missed).collect();
    eprintln!("{seeds} crates, {compiled} compile in some build, {items} items of main's, {lost} lost, {} missed", missed.len());
    if std::env::var("NAGZ_PROPERTY_ALL").is_ok() {
        for one in &missed {
            eprintln!("{one}");
        }
    }
    let false_findings: Vec<&String> = outcomes.iter().flat_map(|o| &o.false_findings).collect();
    eprintln!("{} false findings where main is silent", false_findings.len());
    if std::env::var("NAGZ_PROPERTY_ALL").is_ok() {
        for one in &false_findings {
            eprintln!("{one}");
        }
    }
    assert!(false_findings.is_empty(), "{} false findings, the first of them:\n{}", false_findings.len(), false_findings[0]);
    assert!(missed.is_empty(), "{} silent misses, the first of them:\n{}", missed.len(), missed[0]);
    // The generator reaches what the rule is about: enough that compile, and enough items that are lost.
    assert!(compiled as u64 * 4 > seeds, "{compiled} of {seeds} crates compile");
}

/// #42: only the order of globs decides here, so the answer is rustc's both ways: up to five globs of three modules that have a
/// type of one name, each for others or not, under a `cfg` or none, and by the module's name or an alias of it, in each of the
/// eight builds, in edition 2015 too, where a path may start at the crate's root. Of two globs of aliases nagz doesn't know which is
/// first, nor when a type with a derive is there: with those it may export too much, and never too little.
#[test]
fn what_globs_hide_of_each_others_names_is_what_rustc_hides() {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let (mut shown, mut lost) = (0, 0);
    for edition in [2021, 2015, 2021, 2015, 2021, 2015] {
        let (mut text, mut functions) = (String::new(), Vec::new());
        for n in 0..80 {
            // By module, the `cfg` of its function and the globs that name it.
            let own = [(); 3].map(|()| rng.maybe_pred(4));
            // A type with a derive is there after what the globs give before macros are expanded.
            let derived = [(); 3].map(|()| rng.one_in(8));
            let globs: Vec<_> = (0..2 + rng.below(4)).map(|_| (rng.below(3), rng.one_in(2), rng.maybe_pred(2), rng.one_in(4))).collect();
            // Whether the order is known in each build.
            let known = globs.iter().filter(|(.., aliased)| *aliased).count() < 2 && !derived.contains(&true);
            let when = |cfg: &Option<Pred>| cfg.as_ref().map_or(String::new(), |cfg| format!("#[cfg({})] ", cfg.text()));
            let _ = writeln!(text, "pub mod m{n} {{");
            let (mut lines, mut aliases) = (Vec::new(), Vec::new());
            for (i, (of, public, cfg, aliased)) in globs.iter().enumerate() {
                let (module, shown) = (["a", "b", "c"][*of], if *public { "pub " } else { "" });
                let path = if *aliased { format!("al{i}") } else { module.to_string() };
                let mut from = || {
                    if edition == 2015 {
                        [format!("m{n}"), format!("::m{n}"), "self".to_string()][rng.below(3)].clone()
                    } else {
                        "self".to_string()
                    }
                };
                lines.push(format!("{}{shown}use {}::{path}::*;", when(cfg), from()));
                if *aliased {
                    aliases.push(format!("{}use {}::{module} as al{i};", when(cfg), from()));
                }
            }
            for alias in aliases {
                lines.insert(rng.below(lines.len() + 1), alias);
            }
            text += &(lines.join("\n") + "\n");
            for ((name, cfg), derived) in ["a", "b", "c"].iter().zip(own).zip(derived) {
                let _ =
                    writeln!(text, "mod {name} {{\n{}{}pub struct F {{}}\n}}", when(&cfg), if derived { "#[derive(Clone)] " } else { "" });
                functions.push((text.lines().count() - 1, cfg, known));
            }
            text += "}\n";
        }
        let [this, ..] = exported(&text, edition);
        // The root's items are the modules `m`, and each has its three after it: a function is the only item of its module.
        let answers: Vec<bool> = this[1..].chunks(4).flat_map(|of| of[1..].iter().map(|items| items[0])).collect();
        assert_eq!(answers.len(), functions.len());
        let builds: Vec<_> = (0..BUILDS).map(|build| (build, hidden(&text, build, edition).expect("it compiles").0)).collect();
        for ((line, cfg, known), ours) in functions.iter().zip(answers) {
            let has_it = |build: u8| cfg.as_ref().is_none_or(|cfg| cfg.holds(build));
            let theirs = builds.iter().any(|(build, hidden)| has_it(*build) && !hidden.contains(line));
            assert!(ours == theirs || !known && ours, "exported here and in rustc, line {line}, edition {edition}, of:\n{text}");
            shown += usize::from(theirs);
            lost += usize::from(!theirs);
        }
    }
    assert!(shown > 300 && lost > 300, "{shown} exported, {lost} not");
}
