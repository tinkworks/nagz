//! `cfg` predicates, as [`crate::modtree::attr_text`] writes them (no spaces): what a clippy run settles whatever
//! the target, and whether several can hold in one build.

use std::borrow::Cow;
use std::cell::Cell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Predicates with more names than this are too many to try: 2^12 cases.
const MAX_ATOMS: usize = 12;

/// Keys that have one value in a build. `target_family` and `feature` can have several.
const ONE_VALUE: &[&str] = &["target_os", "target_arch", "target_env", "target_vendor", "target_endian", "target_pointer_width", "panic"];

/// A predicate.
#[derive(Debug)]
enum Cfg<'a> {
    All(Vec<Cfg<'a>>),
    Any(Vec<Cfg<'a>>),
    Not(Box<Cfg<'a>>),
    Atom(&'a str),
}

/// `a(x),b="y,z"` as `a(x)` and `b="y,z"`: the commas outside parentheses and strings.
pub(crate) fn split(text: &str) -> Vec<&str> {
    let (mut depth, mut quoted, mut escaped, mut start, mut out) = (0usize, false, false, 0, Vec::new());
    for (i, c) in text.char_indices() {
        if std::mem::take(&mut escaped) {
            continue;
        }
        match c {
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            '(' if !quoted => depth += 1,
            ')' if !quoted => depth = depth.saturating_sub(1),
            ',' if !quoted && depth == 0 => {
                out.push(&text[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&text[start..]);
    out.retain(|part| !part.is_empty());
    out
}

fn parse(text: &str) -> Cfg<'_> {
    // rustc takes a comma after the last one.
    let text = text.strip_suffix(',').unwrap_or(text);
    let inside = |name: &str| text.strip_prefix(name)?.strip_prefix('(')?.strip_suffix(')');
    if let Some(args) = inside("all") {
        Cfg::All(split(args).into_iter().map(parse).collect())
    } else if let Some(args) = inside("any") {
        Cfg::Any(split(args).into_iter().map(parse).collect())
    } else if let Some(arg) = inside("not") {
        Cfg::Not(Box::new(parse(arg)))
    } else {
        // `r#unix` is `unix`, and `r#true` a name.
        Cfg::Atom(text.strip_prefix("r#").filter(|name| !matches!(*name, "true" | "false")).unwrap_or(text))
    }
}

/// What a clippy run says of a name on every target: other tools set the ones that are false.
fn settled(atom: &str) -> Option<bool> {
    match atom {
        "true" | "clippy" => Some(true),
        "false" | "doc" | "docsrs" | "doctest" | "miri" | "kani" | "loom" | "rustfmt" => Some(false),
        _ => None,
    }
}

/// The names that [`settled`] has off and that something in a package may set all the same, as its features say ([`of_cfg`]): `docsrs` where
/// its build script has the name. Of a file that says none of them nothing hangs on these.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct MaybeSet(Vec<String>);

impl MaybeSet {
    /// Those of a package with the features `on`.
    pub(crate) fn of(on: &BTreeSet<String>) -> MaybeSet {
        let names = on.iter().filter_map(|name| name.strip_prefix("cfg:"));
        MaybeSet(names.filter(|name| settled(name) == Some(false)).map(String::from).collect())
    }

    /// Those that `text` has.
    pub(crate) fn named_in(&self, text: &str) -> MaybeSet {
        MaybeSet(self.0.iter().filter(|name| text.contains(name.as_str())).cloned().collect())
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// [`settled`], but for these.
    fn settled(&self, atom: &str) -> Option<bool> {
        settled(atom).filter(|_| !self.0.iter().any(|name| name == atom))
    }

    /// [`known`] where these may be set.
    pub(crate) fn known(&self, text: &str) -> Option<bool> {
        eval(&parse(&read(text)), &|atom| self.settled(atom))
    }
}

impl std::fmt::Display for MaybeSet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0.join(","))
    }
}

/// The feature that clippy once set in every package, and that nothing does now.
pub(crate) const OLD_CLIPPY: &str = "cargo-clippy";

/// In a package's features, says that the package has one named `name`, on or off.
pub(crate) fn declared(name: &str) -> String {
    format!("cfg:declared={name}")
}

/// [`settled`] in a package with the features `on`: the name of another tool isn't, where they say that something here may set it.
/// [`OLD_CLIPPY`] is off in a package that doesn't declare it: no flag of cargo's turns such a feature on.
fn settled_in(atom: &str, on: &BTreeSet<String>) -> Option<bool> {
    if key(atom) == "feature" && value_of(atom) == OLD_CLIPPY {
        let may_be_on = [OLD_CLIPPY.to_string(), declared(OLD_CLIPPY), asked_for(OLD_CLIPPY)].iter().any(|name| on.contains(name));
        return if may_be_on { None } else { Some(false) };
    }
    settled(atom).filter(|&is_on| is_on || !on.contains(&of_cfg(atom)))
}

/// Whether `atom` is a name, or a name and its value, as rustc has them. What this can't read isn't known to be on or off.
pub(crate) fn is_read(atom: &str) -> bool {
    let name = atom.split_once('=').map_or(atom, |(name, _)| name);
    let name = name.strip_prefix("r#").unwrap_or(name);
    !name.is_empty() && name.chars().all(|c| c == '_' || c.is_alphanumeric())
}

/// Three-valued: `None` when a name `value` doesn't know decides it.
fn eval(cfg: &Cfg<'_>, value: &dyn Fn(&str) -> Option<bool>) -> Option<bool> {
    let each = |of: &[Cfg<'_>], decides: bool| {
        let values: Vec<_> = of.iter().map(|c| eval(c, value)).collect();
        if values.contains(&Some(decides)) {
            Some(decides)
        } else if values.contains(&None) {
            None
        } else {
            Some(!decides)
        }
    };
    match cfg {
        Cfg::All(of) => each(of, false),
        Cfg::Any(of) => each(of, true),
        Cfg::Not(of) => eval(of, value).map(|v| !v),
        Cfg::Atom(name) => value(name),
    }
}

/// Whether the predicate holds, where `value` says it of a name and its value, if it has one.
pub(crate) fn with_names(text: &str, value: &dyn Fn(&str, Option<&str>) -> Option<bool>) -> Option<bool> {
    eval(&parse(&read(text)), &|atom| match atom {
        "false" | "true" => Some(atom == "true"),
        _ if !is_read(atom) => None,
        _ => value(key(atom), atom.contains('=').then(|| value_of(atom))),
    })
}

/// Whether the predicate holds in a build with or without `cfg(test)`, when that is the same for every target and
/// feature.
pub(crate) fn holds(text: &str, test: bool) -> Option<bool> {
    eval(&parse(&read(text)), &|atom| if atom == "test" { Some(test) } else { settled(atom) })
}

/// [`holds`] in a package with the features `on`.
pub(crate) fn holds_in(text: &str, test: bool, on: &BTreeSet<String>) -> Option<bool> {
    eval(&parse(&read(text)), &|atom| if atom == "test" { Some(test) } else { settled_in(atom, on) })
}

/// Names that a fuzzer, a tool for coverage, a model checker or an editor sets, and no build of clippy's.
const OF_TOOLS: &[&str] = &["coverage", "coverage_nightly", "fuzzing", "rust_analyzer", "shuttle", "tarpaulin"];

/// The names of other tools that a build script with this text may set itself, such as `docsrs` on a nightly compiler: each that it has on
/// a line that does more than tell cargo which names there are. Those that rustc keeps for itself (`doc`, `miri`) aren't among them.
pub(crate) fn of_tools_in(script: &str) -> impl Iterator<Item = &'static str> {
    let is_name = |c: char| c == '_' || c.is_alphanumeric();
    OF_TOOLS.iter().chain(&["docsrs", "kani", "loom"]).copied().filter(move |name| {
        let mut lines = script.lines().filter(|line| line.contains(name) && !line.contains("check-cfg"));
        lines.any(|line| line.split(|c| !is_name(c)).any(|word| word == *name))
    })
}

/// [`holds`] when the features `on` are the ones that are on. What a target decides is still `None`, and so is a name that
/// something nagz doesn't read may set, as `on` says ([`crate::builds::enabled`]). Any other name is off.
pub(crate) fn holds_with(text: &str, test: bool, on: &BTreeSet<String>) -> Option<bool> {
    with(text, test, on, &|name| on.contains(&of_cfg(name)), on.contains(ANY_NAME))
}

/// In a package's features, stands for every name: its build script may set any. No feature's name has a `:`.
pub(crate) const ANY_NAME: &str = "cfg:*";

/// In a package's features, says that `name` may be set.
pub(crate) fn of_cfg(name: &str) -> String {
    format!("cfg:{name}")
}

/// The targets that clippy commonly runs on, for each of which it is built itself.
const HOSTS: &[&str] =
    &["aarch64-apple-darwin", "aarch64-unknown-linux-gnu", "x86_64-apple-darwin", "x86_64-pc-windows-msvc", "x86_64-unknown-linux-gnu"];

/// Whether every predicate in `texts` holds in a build without `cfg(test)` for each of [`HOSTS`], when the features `on` are the
/// ones that are on (`Some(true)`), or for none (`Some(false)`). `None` when they differ, or a name decides that nagz doesn't know.
pub(crate) fn on_hosts<'a>(texts: impl IntoIterator<Item = &'a str>, on: &BTreeSet<String>) -> Option<bool> {
    let plain: Vec<String> = texts.into_iter().map(plain).collect();
    let all = Cfg::All(plain.iter().map(|t| parse(t)).collect());
    if plain.is_empty() {
        return Some(true);
    }
    let table = table();
    let mut hosts = table.targets.iter().filter(|(name, _)| HOSTS.contains(name)).map(|(_, names)| {
        let value = |atom: &str| match atom.split_once('=') {
            _ if of_the_profile(atom).is_some() => by_profile(atom, on).or(of_the_profile(atom)),
            Some(("feature", name)) => {
                let name = name.trim_matches('"');
                let unsure = || on.contains(&unsure_of("*")) || on.contains(&unsure_of(name));
                if on.contains(name) { Some(true) } else { (!unsure()).then_some(false) }
            }
            _ if table.keys.contains(key(atom)) => Some(names.contains(atom)),
            Some(_) => None,
            None if !is_read(atom) => None,
            None if on.contains(&of_cfg(atom)) => None,
            None if atom == "test" || OF_TOOLS.contains(&atom) => Some(false),
            None => settled(atom).or(if on.contains(ANY_NAME) { None } else { Some(false) }),
        };
        eval(&all, &value)
    });
    let first = hosts.next()??;
    hosts.all(|host| host == Some(first)).then_some(first)
}

/// Whether a target decides the predicate, in a build with `cfg(test)` or one without, when the features `on` are the ones
/// that are on. A name that a build script may set is taken for off here: code under it is looked at like any other.
pub(crate) fn a_target_decides(text: &str, on: &BTreeSet<String>) -> bool {
    [false, true].into_iter().any(|test| with(text, test, on, &|_| false, false).is_none())
}

/// [`holds_with`], where `may_be_set` says which names may be on, and `any` that each one may that no tool sets.
fn with(text: &str, test: bool, on: &BTreeSet<String>, may_be_set: &dyn Fn(&str) -> bool, any: bool) -> Option<bool> {
    eval(&parse(&read(text)), &|atom| value_with(atom, test, on, may_be_set, any))
}

/// What [`with`] says of one name, and its value if it has one.
fn value_with(atom: &str, test: bool, on: &BTreeSet<String>, may_be_set: &dyn Fn(&str) -> bool, any: bool) -> Option<bool> {
    match atom.split_once('=') {
        Some(("feature", name)) => Some(on.contains(name.trim_matches('"'))),
        Some(_) => None,
        None if atom == "test" => Some(test),
        None if matches!(atom, "debug_assertions" | "overflow_checks") => by_profile(atom, on),
        None if matches!(atom, "unix" | "windows") || may_be_set(atom) || !is_read(atom) => None,
        None if OF_TOOLS.contains(&atom) => Some(false),
        None => settled(atom).or(if any { None } else { Some(false) }),
    }
}

/// [`holds_with`], for the target that clippy builds for here ([`holds_here`]). `None` where that isn't known, or where something else
/// decides that nagz doesn't know.
pub(crate) fn built_here(text: &str, test: bool, on: &BTreeSet<String>, target: Option<&str>) -> Option<bool> {
    let (may_be_set, any) = (|name: &str| on.contains(&of_cfg(name)), on.contains(ANY_NAME));
    eval(&parse(&read(text)), &|atom| {
        if OF_THE_TARGET.contains(&key(atom)) {
            return holds_here(atom, test, on, target);
        }
        value_with(atom, test, on, &may_be_set, any)
    })
}

/// In a package's features, says that it isn't known whether the feature `name` is on, or with `*` whether any is.
pub(crate) fn unsure_of(name: &str) -> String {
    format!("cfg:feature={name}")
}

/// In a package's features, says that something that nagz doesn't read may turn the feature `name` on, or with `*` any.
pub(crate) fn asked_for(name: &str) -> String {
    format!("cfg:asked={name}")
}

/// Whether `name` is one of [`asked_for`]'s.
#[cfg(feature = "types")]
pub(crate) fn is_asked_for(name: &str) -> bool {
    name.starts_with("cfg:asked=")
}

/// In a package's features, says that cargo's configuration has clippy build for the target `name`.
pub(crate) fn built_for(name: &str) -> String {
    format!("{TARGET}{name}")
}

const TARGET: &str = "cfg:target=";

/// The keys of [`TARGETS`] that nothing but the target decides: a flag may change `target_feature`, and a profile `panic`.
const OF_THE_TARGET: &[&str] = &[
    "target_abi",
    "target_arch",
    "target_endian",
    "target_env",
    "target_family",
    "target_has_atomic",
    "target_os",
    "target_pointer_width",
    "target_vendor",
    "unix",
    "windows",
];

/// Whether the predicate holds in the build, with `cfg(test)` or not, that `cargo clippy` makes here of a package with the
/// features `on`. `None` when that isn't known: a feature that is on in some builds of the package, a name that something may set,
/// `debug_assertions` where the profile isn't known, or a target that isn't known well enough.
///
/// The target is this machine's. Where a configuration (in `on`) or `target`, the caller's, names one, a build script and a proc
/// macro are still built for this machine, so a predicate is known only when both say the same.
pub(crate) fn holds_here(text: &str, test: bool, on: &BTreeSet<String>, target: Option<&str>) -> Option<bool> {
    if on.contains(EXACT) {
        return Some(exactly(text, test, on, target));
    }
    let any = on.contains(ANY_NAME);
    let value = |atom: &str| match atom.split_once('=') {
        Some(("feature", name)) => {
            let name = name.trim_matches('"');
            let unsure = on.contains(&unsure_of(name)) || on.contains(&unsure_of("*"));
            (!unsure).then(|| on.contains(name))
        }
        _ if atom == "test" => Some(test),
        _ if OF_THE_TARGET.contains(&key(atom)) => {
            // The caller's goes before the configuration's, as `CARGO_BUILD_TARGET` does.
            let configured = on.range(TARGET.to_string()..).map_while(|name| name.strip_prefix(TARGET));
            let named: Vec<&str> = target.map_or_else(|| configured.collect(), |target| vec![target]);
            here(atom, &named)
        }
        // `version(..)` and the like, which only a nightly compiler has, can't be read.
        _ if atom.contains('=') || !is_read(atom) || atom == "ub_checks" => None,
        _ if matches!(atom, "debug_assertions" | "overflow_checks") => by_profile(atom, on),
        _ if on.contains(&of_cfg(atom)) => None,
        _ if OF_TOOLS.contains(&atom) => Some(false),
        _ => settled(atom).or(if any { None } else { Some(false) }),
    };
    eval(&parse(&read(text)), &value)
}

/// Whether the predicate surely holds, or surely doesn't, in that build: what code is known to be off by. `None` is the answer that
/// has nagz check the code.
///
/// Two kinds of name are known. What the target alone decides, and `test`, nothing else can set. Any other name, a feature or a
/// custom one, is off only as long as every place that may set it was read: a build script's output never is, so `on` says of a
/// package with one that any may be on ([`ANY_NAME`]). It says so of a name too that a flag sets, and of a feature that something
/// outside of the tree may ask for ([`crate::builds::enabled`]). What [`holds`] says whatever the build, such as that `loom` is off,
/// is no more than likely.
pub(crate) fn surely_here(text: &str, test: bool, on: &BTreeSet<String>, target: Option<&str>) -> Option<bool> {
    if on.contains(EXACT) {
        return Some(exactly(text, test, on, target));
    }
    let any = on.contains(ANY_NAME);
    let value = |atom: &str| match atom {
        "true" | "clippy" => Some(true),
        "false" => Some(false),
        "test" => Some(test),
        // Nothing turns off one that is on.
        _ if key(atom) == "feature" && !on.contains(value_of(atom)) && [value_of(atom), "*"].iter().any(|n| on.contains(&asked_for(n))) => {
            None
        }
        _ if OF_THE_TARGET.contains(&key(atom)) => holds_here(atom, test, on, target),
        // No build script sets it: rustc refuses that.
        "debug_assertions" => holds_here(atom, test, on, target),
        // rustc has more names for the target, some on a nightly compiler alone.
        _ if any || atom.starts_with("target_") || OF_THE_COMPILER.contains(&atom) => None,
        _ => holds_here(atom, test, on, target),
    };
    eval(&parse(&read(text)), &value)
}

/// In a package's features, says that they are those of a run with flags of cargo's ([`crate::units`]): the target is the one that is
/// given and no other, and a feature that isn't among them is off.
pub(crate) const EXACT: &str = "cfg:exact";

/// In a package's features, says that a predicate which isn't known holds, where [`EXACT`] alone says that it doesn't. What a run
/// finds with one of the two and not with the other hangs on such a predicate.
pub(crate) const UNKNOWN_IS_ON: &str = "cfg:exact=unknown";

/// In a package's features, says that the profile has `debug_assertions`. Where neither this nor [`NO_DEBUG_ASSERTIONS`] is there, or
/// [`of_cfg`] says that something else may set it, it isn't known.
pub(crate) const DEBUG_ASSERTIONS: &str = "cfg:debug-assertions";

/// In a package's features, says that the profile has no `debug_assertions`.
pub(crate) const NO_DEBUG_ASSERTIONS: &str = "cfg:no-debug-assertions";

/// In a package's features, says that a profile may set `panic`. Cargo leaves that out of a test's build; what a flag of rustc's sets, which
/// is [`of_cfg`], it doesn't.
pub(crate) const PANIC_OF_PROFILE: &str = "cfg:profile-panic";

/// How often [`exactly`] was asked for a predicate that isn't known, in this process.
static UNKNOWN: AtomicUsize = AtomicUsize::new(0);

pub(crate) fn unknown_so_far() -> usize {
    UNKNOWN.load(Ordering::Relaxed)
}

/// Whether the predicate holds in a crate that a run with flags of cargo's compiles for `target`, or for this machine, with `cfg(test)`
/// or not and with the features `on`.
fn exactly(text: &str, test: bool, on: &BTreeSet<String>, target: Option<&str>) -> bool {
    let may_be_set = |name: &str| on.contains(&of_cfg(name));
    let value = |atom: &str| match key(atom) {
        "true" | "clippy" => Some(true),
        "false" => Some(false),
        "test" if atom == "test" => Some(test),
        "feature" if atom != "feature" => {
            let name = value_of(atom);
            let asked = [name, "*"].iter().any(|name| on.contains(&asked_for(name)));
            if on.contains(name) { Some(true) } else { (!asked).then_some(false) }
        }
        // rustc's `overflow_checks` are its `debug_assertions` where nothing says otherwise.
        "debug_assertions" | "overflow_checks" if atom == key(atom) => {
            (!may_be_set(atom) && !may_be_set("debug_assertions")).then(|| !on.contains(NO_DEBUG_ASSERTIONS))
        }
        "panic" if !test && on.contains(PANIC_OF_PROFILE) => None,
        name @ ("panic" | "target_feature") if may_be_set(name) => None,
        // This machine runs rustc, which needs a target that unwinds. The table has others that a machine like it may be.
        "panic" if target.is_none() => Some(value_of(atom) == "unwind"),
        name if name == "panic" || name.starts_with("target_") || matches!(name, "unix" | "windows") => of_target(atom, target),
        name if !is_read(atom) || may_be_set(name) || OF_THE_COMPILER.contains(&name) || name == "ub_checks" => None,
        _ if OF_TOOLS.contains(&atom) => Some(false),
        _ => settled(atom).or(if on.contains(ANY_NAME) { None } else { Some(false) }),
    };
    eval(&parse(&read(text)), &value).unwrap_or_else(|| {
        UNKNOWN.fetch_add(1, Ordering::Relaxed);
        on.contains(UNKNOWN_IS_ON)
    })
}

/// What the target `triple` says of `atom`, or this machine.
fn of_target(atom: &str, triple: Option<&str>) -> Option<bool> {
    // A nightly compiler has more names than the table.
    if !table().keys.contains(key(atom)) {
        return None;
    }
    match triple {
        Some(triple) => line_of(triple).map(|line| line.split(' ').skip(1).any(|name| name == atom)),
        None => here(atom, &[]),
    }
}

/// Whether the predicate, that of a table of dependencies, holds for the target `triple` or for this machine.
pub(crate) fn on_target(text: &str, triple: Option<&str>) -> Option<bool> {
    eval(&parse(&read(text)), &|atom| match atom {
        "true" => Some(true),
        "false" => Some(false),
        _ if table().keys.contains(key(atom)) => of_target(atom, triple),
        // Cargo asks rustc for the target's names alone.
        _ => Some(atom == "debug_assertions"),
    })
}

/// Whether rustc has the target `triple` built in.
pub(crate) fn is_a_target(triple: &str) -> bool {
    line_of(triple).is_some()
}

/// Whether this machine may be the target `triple`.
pub(crate) fn may_be_here(triple: &str) -> bool {
    line_of(triple).is_some_and(is_here)
}

/// Whether `name`, one of a package's features, is [`built_for`].
pub(crate) fn names_a_target(name: &str) -> bool {
    name.starts_with(TARGET)
}

/// The targets that `on` says [`built_for`] of.
pub(crate) fn targets_named(on: &BTreeSet<String>) -> Vec<String> {
    on.iter().filter_map(|name| name.strip_prefix(TARGET)).map(String::from).collect()
}

/// Names that a nightly compiler sets by itself.
const OF_THE_COMPILER: &[&str] = &["contract_checks", "emscripten_wasm_eh", "sanitize"];

/// What the targets `named` and each that this machine may be say of `atom`, when they agree.
fn here(atom: &str, named: &[&str]) -> Option<bool> {
    static HERE: OnceLock<Vec<&'static str>> = OnceLock::new();
    let has = |line: &str| line.split(' ').skip(1).any(|name| name == atom);
    let machine = HERE.get_or_init(|| lines().filter(|line| is_here(line)).collect());
    let mut said = machine.iter().map(|line| Some(has(line))).chain(named.iter().map(|name| line_of(name).map(has)));
    let first = said.next()??;
    said.all(|one| one == Some(first)).then_some(first)
}

/// The line of the target `name` in [`TARGETS`].
fn line_of(name: &str) -> Option<&'static str> {
    static BY_NAME: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    BY_NAME.get_or_init(|| lines().filter_map(|line| Some((line.split_once(' ')?.0, line))).collect()).get(name).copied()
}

/// Whether rustc on this machine may build for the target of `line`. nagz was built for this system and processor, though maybe with
/// another C library than the rustc here: a release for Linux has musl.
fn is_here(line: &str) -> bool {
    use std::env::consts::{ARCH, OS};
    let has = |name: &str| line.split(' ').any(|n| n == name);
    let endian = if cfg!(target_endian = "big") { "big" } else { "little" };
    has(&format!("target_os=\"{OS}\""))
        && has(&format!("target_arch=\"{ARCH}\""))
        && has(&format!("target_pointer_width=\"{}\"", usize::BITS))
        && has(&format!("target_endian=\"{endian}\""))
}

/// Is a `not` around a `test` in the predicate, as `contains_not_test` in clippy's `cfg_not_test.rs` has it? A second `not` takes the first away.
pub(crate) fn excludes_tests(text: &str) -> bool {
    // A walk with a list and not a recursion: how deep a predicate is, its text decides.
    let text = read(text);
    let mut left = vec![(parse(&text), false)];
    while let Some((cfg, not)) = left.pop() {
        match cfg {
            Cfg::All(of) | Cfg::Any(of) => left.extend(of.into_iter().map(|c| (c, not))),
            Cfg::Not(of) => left.push((*of, !not)),
            Cfg::Atom("test") if not => return true,
            Cfg::Atom(_) => {}
        }
    }
    false
}

/// Whether the predicate holds under clippy, when that is the same for every target and feature.
pub(crate) fn known(text: &str) -> Option<bool> {
    eval(&parse(&read(text)), &settled)
}

/// [`known`] in a package with the features `on`.
pub(crate) fn known_in(text: &str, on: &BTreeSet<String>) -> Option<bool> {
    eval(&parse(&read(text)), &|atom| settled_in(atom, on))
}

fn atoms<'a>(cfg: &Cfg<'a>, may: &MaybeSet, out: &mut BTreeSet<&'a str>) {
    match cfg {
        Cfg::All(of) | Cfg::Any(of) => of.iter().for_each(|c| atoms(c, may, out)),
        Cfg::Not(of) => atoms(of, may, out),
        Cfg::Atom(name) if may.settled(name).is_none() => {
            out.insert(name);
        }
        Cfg::Atom(_) => {}
    }
}

/// Some `target_os` values whose targets are all Unix, and some whose targets are neither Unix nor Windows, as
/// `rustc --print cfg --target ..` says of each target in `rustc --print target-list` (1.101.0).
const UNIX: &[&str] = &[
    "aix",
    "android",
    "cygwin",
    "dragonfly",
    "emscripten",
    "espidf",
    "freebsd",
    "fuchsia",
    "haiku",
    "hurd",
    "illumos",
    "ios",
    "linux",
    "macos",
    "netbsd",
    "nuttx",
    "openbsd",
    "redox",
    "solaris",
    "tvos",
    "visionos",
    "vxworks",
    "watchos",
];
const NEITHER: &[&str] = &["hermit", "none", "uefi", "unknown", "wasi"];

/// The operating system family an atom says: `unix`, `target_family="unix"` and the `target_os` values of one.
fn family(atom: &str) -> Option<&'static str> {
    let os = atom.strip_prefix("target_os=").map(|v| v.trim_matches('"'));
    match (atom, os) {
        ("unix" | "target_family=\"unix\"", _) => Some("unix"),
        ("windows" | "target_family=\"windows\"", _) | (_, Some("windows")) => Some("windows"),
        (_, Some(os)) if UNIX.contains(&os) => Some("unix"),
        (_, Some(os)) if NEITHER.contains(&os) => Some("neither"),
        _ => None,
    }
}

/// Can a target have all the atoms that `on` says are true, and lack the others?
fn possible(atoms: &[&str], on: impl Fn(usize) -> bool) -> bool {
    let (mut families, mut keys) = (BTreeSet::new(), BTreeSet::new());
    for (_, atom) in atoms.iter().enumerate().filter(|(i, _)| on(*i)) {
        families.extend(family(atom));
        if let Some((key, _)) = atom.split_once('=')
            && ONE_VALUE.contains(&key)
            && !keys.insert(key)
        {
            return false;
        }
    }
    // `unix` is on with every Unix `target_os`, and never with `windows`.
    let family_off = |name: &str| {
        let long = format!("target_family=\"{name}\"");
        atoms.iter().enumerate().any(|(i, a)| !on(i) && (*a == name || *a == long))
    };
    families.len() < 2 && !families.iter().any(|f| family_off(f))
}

/// Takes `cases` from what is left to spend: no when there is too little.
pub(crate) fn spend(fuel: &Cell<usize>, cases: usize) -> bool {
    let left = fuel.get().checked_sub(cases);
    fuel.set(left.unwrap_or(fuel.get()));
    left.is_some()
}

/// Can one build of clippy's have every predicate in `texts`, where the names of `may` may be set? `None` when there are too many names to try, or `fuel`
/// (one for each case tried) has too little left: which answer is then the safe one, the caller knows.
pub(crate) fn together_within<'a>(texts: impl IntoIterator<Item = &'a str>, may: &MaybeSet, fuel: &Cell<usize>) -> Option<bool> {
    let read: Vec<Cow<'_, str>> = texts.into_iter().map(read).collect();
    let all = Cfg::All(read.iter().map(|t| parse(t)).collect());
    let mut names = BTreeSet::new();
    atoms(&all, may, &mut names);
    let names: Vec<&str> = names.into_iter().collect();
    if names.len() > MAX_ATOMS || !spend(fuel, 1 << names.len()) {
        return None;
    }
    Some((0u32..1 << names.len()).any(|case| {
        let on = |i: usize| case >> i & 1 == 1;
        let value = |atom: &str| may.settled(atom).or_else(|| names.iter().position(|n| *n == atom).map(on));
        possible(&names, on) && eval(&all, &value) == Some(true)
    }))
}

/// [`together_within`], with as much as it takes.
pub(crate) fn together<'a>(texts: impl IntoIterator<Item = &'a str>, may: &MaybeSet) -> Option<bool> {
    together_within(texts, may, &Cell::new(usize::MAX))
}

/// Whether every build of clippy's that has all the predicates in `premise` has all of `conclusion`. Only a proof says
/// yes: too many names to try, too little `fuel`, or one build that has the one and lacks the other, say no. A name that
/// isn't known, those of `may` too, is one that a build may or may not have, so it implies only itself.
pub(crate) fn implies(premise: &[&str], conclusion: &[&str], may: &MaybeSet, fuel: &Cell<usize>) -> bool {
    let (premise, conclusion): (Vec<Cow<'_, str>>, Vec<Cow<'_, str>>) =
        (premise.iter().copied().map(read).collect(), conclusion.iter().copied().map(read).collect());
    let (premise, conclusion) =
        (Cfg::All(premise.iter().map(|t| parse(t)).collect()), Cfg::All(conclusion.iter().map(|t| parse(t)).collect()));
    let mut names = BTreeSet::new();
    atoms(&premise, may, &mut names);
    atoms(&conclusion, may, &mut names);
    let names: Vec<&str> = names.into_iter().collect();
    if names.len() > MAX_ATOMS || !spend(fuel, 1 << names.len()) {
        return false;
    }
    (0u32..1 << names.len()).all(|case| {
        let on = |i: usize| case >> i & 1 == 1;
        let value = |atom: &str| may.settled(atom).or_else(|| names.iter().position(|n| *n == atom).map(on));
        !possible(&names, on) || eval(&premise, &value) != Some(true) || eval(&conclusion, &value) == Some(true)
    })
}

/// What `rustc --print cfg --target <t>` 1.101.0 says of every target it knows, made by `scripts/target-cfgs.sh`.
const TARGETS: &str = include_str!("cfg-of-targets.txt");

/// The line of each target in [`TARGETS`].
fn lines() -> impl Iterator<Item = &'static str> {
    TARGETS.lines().filter(|l| !l.starts_with('#') && !l.is_empty())
}

/// [`TARGETS`] read: each target with its names, and every key that one of them has (`target_os` of `target_os="linux"`,
/// `unix` of `unix`).
struct Table {
    targets: Vec<(&'static str, HashSet<&'static str>)>,
    keys: HashSet<&'static str>,
}

/// `x` of `feature="x"`.
fn value_of(atom: &str) -> &str {
    atom.split_once('=').map_or("", |(_, value)| value.trim_matches('"'))
}

fn key(atom: &str) -> &str {
    atom.split_once('=').map_or(atom, |(key, _)| key)
}

fn table() -> &'static Table {
    static TABLE: OnceLock<Table> = OnceLock::new();
    TABLE.get_or_init(|| {
        let targets: Vec<(&str, HashSet<&str>)> = lines()
            .filter_map(|line| {
                let mut words = line.split(' ');
                Some((words.next()?, words.collect()))
            })
            .collect();
        let keys = targets.iter().flat_map(|(_, names)| names.iter().map(|n| key(n))).collect();
        Table { targets, keys }
    })
}

/// What the profile of the build that `cargo clippy` makes here says of `debug_assertions` and `overflow_checks`, when the features `on`
/// have it. Without the first, a profile may still have the second.
fn by_profile(atom: &str, on: &BTreeSet<String>) -> Option<bool> {
    if [atom, "debug_assertions"].iter().any(|name| on.contains(&of_cfg(name))) {
        None
    } else if on.contains(NO_DEBUG_ASSERTIONS) {
        (atom == "debug_assertions").then_some(false)
    } else {
        on.contains(DEBUG_ASSERTIONS).then_some(true)
    }
}

/// What the build being linted says of a name on every target: cargo's dev profile, which `cargo clippy` builds, turns
/// `debug_assertions` and `overflow_checks` on.
fn of_the_profile(atom: &str) -> Option<bool> {
    matches!(atom, "debug_assertions" | "overflow_checks").then_some(true)
}

/// Which of the targets rustc knows have a build with every predicate in `texts`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Targets {
    None,
    /// Some, but not all: how many, and the first of them.
    Some(usize, &'static str),
    All,
}

/// Which targets have a build, of some features and with `cfg(test)` or without, in which every predicate in `texts`
/// holds. A name that [`TARGETS`] doesn't know, and that no clippy run or profile settles, may be either on every
/// target. With more such names than can be tried, every target has one: the answer that fails closed.
pub(crate) fn targets_with<'a>(texts: impl IntoIterator<Item = &'a str>) -> Targets {
    let plain: Vec<String> = texts.into_iter().map(plain).collect();
    let all = Cfg::All(plain.iter().map(|t| parse(t)).collect());
    let mut names = BTreeSet::new();
    atoms(&all, &MaybeSet::default(), &mut names);
    let table = table();
    let free: Vec<&str> = names.into_iter().filter(|n| of_the_profile(n).is_none() && !table.keys.contains(key(n))).collect();
    if free.len() > MAX_ATOMS {
        return Targets::All;
    }
    // Targets that agree on every name of the table here agree on the answer: each such kind is judged once.
    let named: Vec<&str> = names_in(&all).into_iter().filter(|n| table.keys.contains(key(n)) && of_the_profile(n).is_none()).collect();
    if named.is_empty() {
        // Every target is of one kind.
        let any = (0u32..1 << free.len()).any(|case| {
            let value = |atom: &str| {
                let chosen = free.iter().position(|n| *n == atom).map(|i| case >> i & 1 == 1);
                // No name of the table is here.
                settled(atom).or_else(|| of_the_profile(atom)).or(chosen).or(Some(false))
            };
            eval(&all, &value) == Some(true)
        });
        return if any { Targets::All } else { Targets::None };
    }
    let mut judged: HashMap<Vec<bool>, bool> = HashMap::new();
    let mut having = table.targets.iter().filter(|(_, on)| {
        let kind: Vec<bool> = named.iter().map(|n| on.contains(n)).collect();
        *judged.entry(kind).or_insert_with(|| {
            (0u32..1 << free.len()).any(|case| {
                let value = |atom: &str| {
                    let chosen = free.iter().position(|n| *n == atom).map(|i| case >> i & 1 == 1);
                    settled(atom).or_else(|| of_the_profile(atom)).or(chosen).or_else(|| Some(on.contains(atom)))
                };
                eval(&all, &value) == Some(true)
            })
        })
    });
    let Some((first, _)) = having.next() else { return Targets::None };
    match 1 + having.count() {
        n if n == table.targets.len() => Targets::All,
        n => Targets::Some(n, first),
    }
}

/// The names that are not settled in `cfg`.
fn names_in<'a>(cfg: &Cfg<'a>) -> BTreeSet<&'a str> {
    let mut names = BTreeSet::new();
    atoms(cfg, &MaybeSet::default(), &mut names);
    names
}

/// `text` as [`plain`] writes it, without a copy when every string in it is plain already: no escape, no raw string.
fn read(text: &str) -> Cow<'_, str> {
    let simple = !text.contains('\\') && !["=r", "=b", "=c"].iter().any(|p| text.contains(p));
    if simple { Cow::Borrowed(text) } else { Cow::Owned(plain(text)) }
}

/// The value of `text`, a whole string literal, as rustc reads it: `x.rs` of `r"x.rs"`.
pub(crate) fn string(text: &str) -> Option<String> {
    literal(text).filter(|(_, used)| *used == text.len()).map(|(value, _)| value)
}

/// `text` with each string literal written as `"value"`, as rustc reads it: a raw string, or one with escapes, says the
/// same as the plain one. A literal that can't be read so, such as a byte string, becomes a name of its own that no table
/// knows, which may be on anywhere.
pub(crate) fn plain(text: &str) -> String {
    let (mut out, mut rest, mut unreadable) = (String::new(), text, 0);
    while let Some(at) = rest.find('=') {
        out.push_str(&rest[..=at]);
        rest = &rest[at + 1..];
        let end = rest.find([',', ')']).unwrap_or(rest.len());
        if let Some((value, used)) = literal(rest) {
            out.push_str(&format!("{value:?}"));
            rest = &rest[used..];
        } else {
            // The `key=` before it goes too: what is left is a name.
            out.truncate(out.len() - 1);
            let start = out.rfind(['(', ',']).map_or(0, |s| s + 1);
            out.truncate(start);
            out.push_str(&format!("unreadable#{unreadable}"));
            unreadable += 1;
            rest = &rest[end..];
        }
    }
    out.push_str(rest);
    out
}

/// The value of the string literal that `text` starts with, and how many bytes it takes.
pub(crate) fn literal(text: &str) -> Option<(String, usize)> {
    if let Some(raw) = text.strip_prefix('r') {
        let hashes = raw.bytes().take_while(|b| *b == b'#').count();
        let body = raw[hashes..].strip_prefix('"')?;
        let close = format!("\"{}", "#".repeat(hashes));
        let end = body.find(&close)?;
        return Some((body[..end].to_string(), 1 + hashes + 1 + end + close.len()));
    }
    let body = text.strip_prefix('"')?;
    let (mut value, mut chars) = (String::new(), body.char_indices());
    while let Some((i, c)) = chars.next() {
        match c {
            '"' => return Some((value, i + 2)),
            '\\' => match chars.next()?.1 {
                'n' => value.push('\n'),
                't' => value.push('\t'),
                'r' => value.push('\r'),
                '0' => value.push('\0'),
                c @ ('\\' | '"' | '\'') => value.push(c),
                'x' => {
                    let hex: String = [chars.next()?.1, chars.next()?.1].iter().collect();
                    let byte = u8::from_str_radix(&hex, 16).ok().filter(u8::is_ascii)?;
                    value.push(char::from(byte));
                }
                'u' => {
                    let mut hex = String::new();
                    if chars.next()?.1 != '{' {
                        return None;
                    }
                    loop {
                        match chars.next()?.1 {
                            '}' => break,
                            '_' => {}
                            c => hex.push(c),
                        }
                    }
                    value.push(char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?);
                }
                _ => return None,
            },
            c => value.push(c),
        }
    }
    None
}

/// How many targets [`TARGETS`] has.
pub(crate) fn target_count() -> usize {
    table().targets.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_that_may_be_set_is_not_known_and_no_target_decides_it() {
        let on = |more: &[&str]| more.iter().chain(&["a"]).map(ToString::to_string).collect::<BTreeSet<_>>();
        // With nothing that sets a name, with a build script, and with a configuration that sets `has_x` and `fuzzing`.
        let (none, any, some) = (on(&[]), on(&[ANY_NAME]), on(&["cfg:has_x", "cfg:fuzzing"]));
        for (cfg, holds, target) in [
            ("has_x", [Some(false), None, None], false),
            ("not(has_x)", [Some(true), None, None], false),
            ("has_y", [Some(false), None, Some(false)], false),
            ("unix", [None; 3], true),
            ("any(has_x,target_os=\"linux\")", [None; 3], true),
            ("fuzzing", [Some(false), Some(false), None], false),
            ("miri", [Some(false); 3], false),
            ("feature=\"a\"", [Some(true); 3], false),
        ] {
            assert_eq!([&none, &any, &some].map(|on| holds_with(cfg, false, on)), holds, "{cfg}");
            assert_eq!([&none, &any, &some].map(|on| a_target_decides(cfg, on)), [target; 3], "{cfg}");
        }
        for tool in OF_TOOLS {
            assert_eq!(holds_with(tool, false, &any), Some(false), "{tool}");
        }
    }

    #[test]
    fn a_run_here_settles_what_this_machine_and_the_features_do() {
        let on = |more: &[&str]| more.iter().chain(&["a"]).map(ToString::to_string).collect::<BTreeSet<_>>();
        let none = on(&[]);
        let os = format!("target_os=\"{}\"", std::env::consts::OS);
        for (cfg, want) in [
            ("unix", Some(cfg!(unix))),
            ("windows", Some(cfg!(windows))),
            (os.as_str(), Some(true)),
            ("target_os=\"none\"", Some(false)),
            ("target_pointer_width=\"16\"", Some(false)),
            ("feature=\"a\"", Some(true)),
            ("not(feature=\"b\")", Some(true)),
            ("test", Some(false)),
            ("has_x", Some(false)),
            // A profile, a flag or the compiler decides.
            ("debug_assertions", None),
            ("panic=\"unwind\"", None),
            ("target_feature=\"neon\"", None),
            ("version(\"1.80\")", None),
            ("x=\"1\"", None),
        ] {
            assert_eq!(holds_here(cfg, false, &none, None), want, "{cfg}");
        }
        // A profile that is read decides, unless something else may too. A build script may not.
        for (marks, debug, overflow) in [
            (&[DEBUG_ASSERTIONS][..], Some(true), Some(true)),
            (&[NO_DEBUG_ASSERTIONS], Some(false), None),
            (&[DEBUG_ASSERTIONS, "cfg:debug_assertions"], None, None),
            (&[DEBUG_ASSERTIONS, "cfg:overflow_checks"], Some(true), None),
        ] {
            let on = on(marks);
            for (cfg, want) in [("debug_assertions", debug), ("overflow_checks", overflow)] {
                let all = [holds_here(cfg, false, &on, None), built_here(cfg, false, &on, None), holds_with(cfg, false, &on)];
                assert_eq!(all, [want; 3], "{cfg} {marks:?}");
            }
            let with_a_script = on.into_iter().chain([ANY_NAME.to_string()]).collect();
            assert_eq!(surely_here("debug_assertions", false, &with_a_script, None), debug, "{marks:?}");
        }
        // The same of code that is looked at only where it is there: a feature that is on is, whatever else may ask for it.
        let here = format!("all({os},feature=\"a\")");
        for (cfg, want, with_a_script) in [
            (here.as_str(), Some(true), Some(true)),
            ("all(target_os=\"none\",has_x)", Some(false), Some(false)),
            ("not(target_os=\"none\")", Some(true), Some(true)),
            ("has_x", Some(false), None),
            ("debug_assertions", None, None),
            ("target_feature=\"neon\"", None, None),
        ] {
            assert_eq!(built_here(cfg, false, &none, None), want, "{cfg}");
            assert_eq!(built_here(cfg, false, &on(&[ANY_NAME, &unsure_of("a")]), None), with_a_script, "{cfg}");
        }
        assert_eq!(built_here(&here, false, &none, Some("wasm32-unknown-unknown")), None);
        for (mark, cfg) in [(unsure_of("a"), "feature=\"a\""), (unsure_of("*"), "feature=\"b\""), (ANY_NAME.into(), "has_x")] {
            assert_eq!(holds_here(cfg, false, &on(&[&mark]), None), None, "{cfg}");
        }
        // A build script is still for this machine, so only what both targets say is known.
        let (wasm, unknown) = ("wasm32-unknown-unknown", "my-target.json");
        for target in [wasm, unknown] {
            for (on, named) in [(&none, Some(target)), (&on(&[&built_for(target)]), None)] {
                assert_eq!(holds_here(&os, false, on, named), None, "{target}");
            }
        }
        assert_eq!(holds_here("target_os=\"none\"", false, &none, Some(wasm)), Some(false));
        assert_eq!(holds_here("target_os=\"none\"", false, &none, Some(unknown)), None);
        assert_eq!(holds_here(&os, false, &on(&[&built_for(unknown)]), Some(line_here())), Some(true), "the caller's goes first");
    }

    /// The name of a target that this machine may be.
    fn line_here() -> &'static str {
        lines().find(|line| is_here(line)).and_then(|line| line.split_once(' ')).expect("a target of this machine").0
    }

    #[test]
    fn every_reading_of_a_predicate_reads_its_strings_as_rustc_does() {
        let on = BTreeSet::from(["x".to_string()]);
        for value in [r#""x""#, r#"r"x""#, r##"r#"x"#"##, r#""\x78""#] {
            let text = format!("feature={value}");
            assert_eq!(holds_with(&text, false, &on), Some(true), "{text}");
            assert_eq!(holds_with(&format!("any(not(test),{text})"), true, &on), Some(true), "{text}");
            assert_eq!(together([text.as_str(), r#"feature="x""#], &MaybeSet::default()), Some(true), "{text}");
            assert!(implies(&[text.as_str()], &[r#"feature="x""#], &MaybeSet::default(), &Cell::new(usize::MAX)), "{text}");
        }
        assert_eq!(known(r#"not(any(docsrs,feature=r"x"))"#), None);
        assert_eq!(string(r#"r"u.rs""#).as_deref(), Some("u.rs"));
        assert_eq!(string(r#""u.rs"x"#), None);
    }

    #[test]
    fn a_string_says_what_rustc_reads_in_it() {
        for (text, want) in [
            (r#"target_os="linux""#, r#"target_os="linux""#),
            (r#"any(target_os=r"linux",unix)"#, r#"any(target_os="linux",unix)"#),
            (r##"target_os=r#"li"nux"#"##, r#"target_os="li\"nux""#),
            (r#"all(target_os="\x6cinux",target_arch="\u{61}arch64")"#, r#"all(target_os="linux",target_arch="aarch64")"#),
            (r#"any(target_os=b"linux",unix)"#, "any(unreadable#0,unix)"),
            (r#"all(target_os="\q",feature="x")"#, r#"all(unreadable#0,feature="x")"#),
        ] {
            assert_eq!(plain(text), want, "{text}");
        }
    }

    #[test]
    fn the_targets_of_a_build_are_those_of_rustc_s_table() {
        let some = |texts: &[&str]| matches!(targets_with(texts.iter().copied()), Targets::Some(..));
        assert_eq!(target_count(), 336);
        for texts in [
            &[][..],
            &["feature=\"x\""],
            &["test", "not(feature=\"x\")"],
            &["debug_assertions"],
            &["not(not(overflow_checks))"],
            &["any(unix,not(unix))"],
            &["any(windows,feature=\"x\")"],
            &["any(target_pointer_width=\"16\",target_pointer_width=\"32\",target_pointer_width=\"64\")"],
            &["any(target_endian=\"little\",target_endian=\"big\")"],
            &["foo"],
            &["target_foo=\"x\""],
            &["not(docsrs)"],
        ] {
            assert_eq!(targets_with(texts.iter().copied()), Targets::All, "{texts:?}");
        }
        for texts in [
            &["not(unix)", "not(windows)"][..],
            &["windows"],
            &["all(unix,feature=\"x\")"],
            &["any(panic=\"unwind\",panic=\"abort\")", "target_os=\"linux\""],
        ] {
            assert!(some(texts), "{texts:?}");
        }
        assert!(matches!(targets_with(["windows"]), Targets::Some(_, "aarch64-pc-windows-gnullvm")));
        for texts in [&["not(debug_assertions)"][..], &["any()"], &["docsrs"], &["all(unix,windows)"], &["target_os=\"nothing\""]] {
            assert_eq!(targets_with(texts.iter().copied()), Targets::None, "{texts:?}");
        }
    }

    #[test]
    fn a_clippy_run_settles_what_other_tools_set() {
        assert_eq!(known("docsrs"), Some(false));
        assert_eq!(known("not(any(docsrs,miri))"), Some(true));
        assert_eq!(known("all(unix,doc)"), Some(false));
        assert_eq!(known("any()"), Some(false));
        assert_eq!(known("all(unix,clippy)"), None);
        assert_eq!(known("feature=\"a,b(\""), None);
    }

    /// Clippy 1.100.1 sets no feature: `cargo-clippy` is one like any other, and off for good in a package that has none of the name.
    #[test]
    fn the_feature_that_clippy_once_set_is_off_where_no_package_declares_it() {
        let none = BTreeSet::new();
        for (text, want) in [
            ("feature=\"cargo-clippy\"", Some(false)),
            ("feature=r\"cargo-clippy\"", Some(false)),
            ("not(feature=\"cargo-clippy\")", Some(true)),
            ("any(clippy,feature=\"cargo-clippy\")", Some(true)),
            ("feature=\"cargo-clippy-x\"", None),
            ("foo=\"cargo-clippy\"", None),
        ] {
            assert_eq!((holds_in(text, false, &none), known_in(text, &none)), (want, want), "{text}");
        }
        for name in [OLD_CLIPPY.to_string(), declared(OLD_CLIPPY), asked_for(OLD_CLIPPY)] {
            assert_eq!(known_in("feature=\"cargo-clippy\"", &BTreeSet::from([name])), None);
        }
    }

    #[test]
    fn too_many_names_to_try_are_no_answer() {
        let any = |n: usize| format!("any({})", (0..n).map(|i| format!("feature=\"{i}\"")).collect::<Vec<_>>().join(","));
        assert_eq!(super::together([any(12).as_str()], &MaybeSet::default()), Some(true));
        assert_eq!(super::together([any(13).as_str()], &MaybeSet::default()), None);
        assert_eq!(super::together([any(12).as_str(), "unix"], &MaybeSet::default()), None);
    }

    #[test]
    fn predicates_of_one_build_hold_together() {
        let together = |texts: &[&str]| super::together(texts.iter().copied(), &MaybeSet::default()) == Some(true);
        assert!(together(&[]));
        assert!(together(&["unix", "target_os=\"linux\"", "test"]));
        assert!(together(&["feature=\"a\"", "feature=\"b\""]));
        assert!(together(&["any(windows,unix)", "not(windows)"]));
        assert!(!together(&["unix", "not(unix)"]));
        assert!(!together(&["unix", "windows"]));
        assert!(!together(&["not(unix)", "target_os=\"linux\""]));
        assert!(!together(&["target_os=\"linux\"", "target_os=\"macos\""]));
        assert!(!together(&["target_arch=\"x86_64\"", "all(test,target_arch=\"aarch64\")"]));
        assert!(!together(&["docsrs"]));
        assert!(!together(&["windows", "target_os=\"redox\""]));
        assert!(!together(&["unix", "target_os=\"wasi\""]));
        assert!(together(&["not(unix)", "target_os=\"wasi\""]));
        assert!(together(&["unix", "target_os=\"horizon\""]));
    }

    #[test]
    fn a_predicate_implies_what_every_build_that_has_it_has() {
        let fuel = Cell::new(usize::MAX);
        let implies = |one: &[&str], other: &[&str]| super::implies(one, other, &MaybeSet::default(), &fuel);
        assert!(implies(&["unix"], &["unix"]));
        assert!(implies(&["unix"], &[]));
        assert!(implies(&["target_os=\"linux\""], &["unix"]));
        assert!(implies(&["target_os=\"linux\""], &["not(target_os=\"macos\")", "not(windows)"]));
        assert!(implies(&["feature=\"a\""], &["any(feature=\"a\",feature=\"b\")"]));
        assert!(implies(&["all(feature=\"a\",unix)", "test"], &["feature=\"a\"", "any(test,windows)"]));
        // Names that no build is known to have with another one, or not to: only the same name is implied.
        assert!(implies(&["linux_kernel"], &["linux_kernel"]));
        assert!(!implies(&["linux_kernel"], &["freebsdlike"]));
        assert!(!implies(&["not(linux_kernel)"], &["freebsdlike"]));
        assert!(!implies(&["feature=\"a\""], &["feature=\"b\""]));
        // Nor are targets that this code doesn't know to be apart.
        assert!(!implies(&["target_vendor=\"apple\""], &["not(windows)"]));
        assert!(!implies(&["unix"], &["not(target_env=\"msvc\")"]));
        assert!(!implies(&["target_os=\"macos\""], &["not(target_family=\"wasm\")"]));
        assert!(!implies(&["target_arch=\"x86_64\""], &["target_feature=\"avx2\""]));
        assert!(!implies(&["windows"], &["target_vendor=\"apple\""]));
    }

    #[test]
    fn nothing_is_implied_when_there_is_too_much_to_try() {
        let any = |n: usize| format!("any({})", (0..n).map(|i| format!("feature=\"{i}\"")).collect::<Vec<_>>().join(","));
        let (some, more) = (any(12), any(13));
        let fuel = Cell::new(usize::MAX);
        assert!(super::implies(&[some.as_str()], &[some.as_str()], &MaybeSet::default(), &fuel));
        assert!(!super::implies(&[more.as_str()], &[more.as_str()], &MaybeSet::default(), &fuel));
        // Nor with too little to spend.
        let little = Cell::new(100);
        assert!(!super::implies(&["feature=\"a\""], &["feature=\"a\""], &MaybeSet::default(), &Cell::new(1)));
        assert!(super::implies(&["feature=\"a\""], &["feature=\"a\""], &MaybeSet::default(), &little));
        assert_eq!(little.get(), 98);
        assert_eq!(together_within(["feature=\"a\""], &MaybeSet::default(), &Cell::new(1)), None);
    }
}

/// Generated predicates, judged again from the table by a second reading of it: what [`targets_with`] says is what the
/// targets' own names say.
#[cfg(test)]
mod props {
    use super::*;
    use tear_pbt::prelude::*;

    /// Names a predicate is made of, with what decides each: the table, the profile, every clippy run, or nothing.
    #[derive(Clone, Copy)]
    enum Kind {
        Table,
        Fixed(bool),
        Free,
    }

    const NAMES: &[(&str, Kind)] = &[
        ("unix", Kind::Table),
        ("windows", Kind::Table),
        ("target_os=\"linux\"", Kind::Table),
        ("target_os=\"none\"", Kind::Table),
        ("target_family=\"wasm\"", Kind::Table),
        ("target_arch=\"x86_64\"", Kind::Table),
        ("target_pointer_width=\"16\"", Kind::Table),
        ("target_pointer_width=\"32\"", Kind::Table),
        ("target_pointer_width=\"64\"", Kind::Table),
        ("target_endian=\"big\"", Kind::Table),
        ("panic=\"abort\"", Kind::Table),
        ("target_has_atomic=\"64\"", Kind::Table),
        ("target_feature=\"sse2\"", Kind::Table),
        ("debug_assertions", Kind::Fixed(true)),
        ("overflow_checks", Kind::Fixed(true)),
        ("clippy", Kind::Fixed(true)),
        ("miri", Kind::Fixed(false)),
        ("test", Kind::Free),
        ("feature=\"x\"", Kind::Free),
        ("foo", Kind::Free),
        ("target_foo=\"z\"", Kind::Free),
    ];

    #[derive(Clone, Debug)]
    enum P {
        Name(usize),
        Not(Box<P>),
        All(Vec<P>),
        Any(Vec<P>),
    }

    impl P {
        fn text(&self) -> String {
            let list = |of: &[P]| of.iter().map(P::text).collect::<Vec<_>>().join(",");
            match self {
                P::Name(i) => NAMES[*i].0.to_string(),
                P::Not(of) => format!("not({})", of.text()),
                P::All(of) => format!("all({})", list(of)),
                P::Any(of) => format!("any({})", list(of)),
            }
        }

        fn holds(&self, value: &dyn Fn(usize) -> bool) -> bool {
            match self {
                P::Name(i) => value(*i),
                P::Not(of) => !of.holds(value),
                P::All(of) => of.iter().all(|p| p.holds(value)),
                P::Any(of) => of.iter().any(|p| p.holds(value)),
            }
        }

        fn names(&self, out: &mut BTreeSet<usize>) {
            match self {
                P::Name(i) => {
                    out.insert(*i);
                }
                P::Not(of) => of.names(out),
                P::All(of) | P::Any(of) => {
                    for p in of {
                        p.names(out);
                    }
                }
            }
        }
    }

    fn predicate() -> Gen<P> {
        let last = u8::try_from(NAMES.len() - 1).unwrap_or(0);
        let name = gens::u8_range(0..=last).map(|i| P::Name(usize::from(i)));
        gens::recursive_with_depth(name, 3, |inner| {
            gens::one_of([
                inner.clone().map(|p| P::Not(Box::new(p))),
                gens::vec(inner.clone(), 0..=3).map(P::All),
                gens::vec(inner, 0..=3).map(P::Any),
            ])
        })
    }

    /// The answer from the table itself: each target's line, every choice of the free names.
    fn by_the_table(all: &[P]) -> Targets {
        let mut free = BTreeSet::new();
        for p in all {
            p.names(&mut free);
        }
        let free: Vec<usize> = free.into_iter().filter(|i| matches!(NAMES[*i].1, Kind::Free)).collect();
        let lines = TARGETS.lines().filter(|l| !l.starts_with('#'));
        let having: Vec<&str> = lines
            .filter(|line| {
                let words: Vec<&str> = line.split(' ').collect();
                (0u32..1 << free.len()).any(|case| {
                    let value = |i: usize| match NAMES[i].1 {
                        Kind::Table => words[1..].contains(&NAMES[i].0),
                        Kind::Fixed(on) => on,
                        Kind::Free => free.iter().position(|f| *f == i).is_some_and(|at| case >> at & 1 == 1),
                    };
                    all.iter().all(|p| p.holds(&value))
                })
            })
            .map(|line| line.split(' ').next().unwrap_or(""))
            .collect();
        match having.len() {
            0 => Targets::None,
            n if n == TARGETS.lines().filter(|l| !l.starts_with('#')).count() => Targets::All,
            n => Targets::Some(n, having[0]),
        }
    }

    #[test]
    fn the_targets_of_a_build_are_what_the_table_says() {
        property(gens::vec(predicate(), 1..=3), |_cx, all: Vec<P>| {
            let texts: Vec<String> = all.iter().map(P::text).collect();
            prop_assert_eq!(targets_with(texts.iter().map(String::as_str)), by_the_table(&all), "{texts:?}");
        })
        .runs(300)
        .seed(20_261_220)
        .failure_dir(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/tear-failures").to_string_lossy().into_owned())
        .check();
    }

    #[test]
    fn a_name_that_may_be_set_is_neither_on_nor_off_and_the_others_stay_off() {
        let on = [ANY_NAME, "docsrs", "cfg:feature=x", "cfg:has_x", "cfg:docsrs"].map(String::from).into_iter().collect();
        let (may, none) = (MaybeSet::of(&on), MaybeSet::default());
        assert_eq!((may.to_string(), may.is_empty(), none.is_empty()), ("docsrs".to_string(), false, true));
        assert!(may.named_in("#[cfg(loom)]").is_empty() && may.named_in("#[cfg(docsrs)]") == may);
        // Without them, what `known` has.
        for (text, with) in [
            ("docsrs", None),
            ("not(docsrs)", None),
            ("loom", Some(false)),
            ("all(docsrs,loom)", Some(false)),
            ("any(docsrs,not(loom))", Some(true)),
            ("clippy", Some(true)),
        ] {
            assert_eq!((may.known(text), none.known(text)), (with, super::known(text)), "{text}");
        }
        assert_eq!((super::together(["docsrs"], &may), super::together(["docsrs"], &none)), (Some(true), Some(false)));
        assert_eq!(super::together(["docsrs", "not(docsrs)"], &may), Some(false));
        let implies = |may: &MaybeSet| super::implies(&["unix"], &["not(docsrs)"], may, &Cell::new(usize::MAX));
        assert_eq!((implies(&may), implies(&none)), (false, true));
    }
}
