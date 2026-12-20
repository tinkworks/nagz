//! `cfg` predicates, as [`crate::modtree::attr_text`] writes them (no spaces): what a clippy run settles whatever
//! the target, and whether several can hold in one build.

use std::cell::Cell;
use std::collections::BTreeSet;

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
    let inside = |name: &str| text.strip_prefix(name)?.strip_prefix('(')?.strip_suffix(')');
    if let Some(args) = inside("all") {
        Cfg::All(split(args).into_iter().map(parse).collect())
    } else if let Some(args) = inside("any") {
        Cfg::Any(split(args).into_iter().map(parse).collect())
    } else if let Some(arg) = inside("not") {
        Cfg::Not(Box::new(parse(arg.trim_end_matches(','))))
    } else {
        Cfg::Atom(text)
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

/// Whether the predicate holds in a build with or without `cfg(test)`, when that is the same for every target and
/// feature.
pub(crate) fn holds(text: &str, test: bool) -> Option<bool> {
    eval(&parse(text), &|atom| if atom == "test" { Some(test) } else { settled(atom) })
}

/// [`holds`] when the features `on` are the ones that are on, and no tool or build script sets a name of its own. What a
/// target decides is still `None`.
pub(crate) fn holds_with(text: &str, test: bool, on: &BTreeSet<String>) -> Option<bool> {
    let value = |atom: &str| match atom.split_once('=') {
        Some(("feature", name)) => Some(on.contains(name.trim_matches('"'))),
        Some(_) => None,
        None if atom == "test" => Some(test),
        None if matches!(atom, "unix" | "windows" | "debug_assertions") => None,
        None => Some(settled(atom) == Some(true)),
    };
    eval(&parse(text), &value)
}

/// Whether the predicate holds under clippy, when that is the same for every target and feature.
pub(crate) fn known(text: &str) -> Option<bool> {
    eval(&parse(text), &settled)
}

fn atoms<'a>(cfg: &Cfg<'a>, out: &mut BTreeSet<&'a str>) {
    match cfg {
        Cfg::All(of) | Cfg::Any(of) => of.iter().for_each(|c| atoms(c, out)),
        Cfg::Not(of) => atoms(of, out),
        Cfg::Atom(name) if settled(name).is_none() => {
            out.insert(name);
        }
        Cfg::Atom(_) => {}
    }
}

/// Some `target_os` values whose targets are all Unix, and some whose targets are neither Unix nor Windows, as
/// `rustc --print cfg --target ..` says of each target in `rustc --print target-list` (1.100.1).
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

/// Can one build of clippy's have every predicate in `texts`? `None` when there are too many names to try, or `fuel`
/// (one for each case tried) has too little left: which answer is then the safe one, the caller knows.
pub(crate) fn together_within<'a>(texts: impl IntoIterator<Item = &'a str>, fuel: &Cell<usize>) -> Option<bool> {
    let all = Cfg::All(texts.into_iter().map(parse).collect());
    let mut names = BTreeSet::new();
    atoms(&all, &mut names);
    let names: Vec<&str> = names.into_iter().collect();
    if names.len() > MAX_ATOMS || !spend(fuel, 1 << names.len()) {
        return None;
    }
    Some((0u32..1 << names.len()).any(|case| {
        let on = |i: usize| case >> i & 1 == 1;
        let value = |atom: &str| settled(atom).or_else(|| names.iter().position(|n| *n == atom).map(on));
        possible(&names, on) && eval(&all, &value) == Some(true)
    }))
}

/// [`together_within`], with as much as it takes.
pub(crate) fn together<'a>(texts: impl IntoIterator<Item = &'a str>) -> Option<bool> {
    together_within(texts, &Cell::new(usize::MAX))
}

/// Whether every build of clippy's that has all the predicates in `premise` has all of `conclusion`. Only a proof says
/// yes: too many names to try, too little `fuel`, or one build that has the one and lacks the other, say no. A name that
/// isn't known is one that a build may or may not have, so it implies only itself.
pub(crate) fn implies(premise: &[&str], conclusion: &[&str], fuel: &Cell<usize>) -> bool {
    let (premise, conclusion) =
        (Cfg::All(premise.iter().copied().map(parse).collect()), Cfg::All(conclusion.iter().copied().map(parse).collect()));
    let mut names = BTreeSet::new();
    atoms(&premise, &mut names);
    atoms(&conclusion, &mut names);
    let names: Vec<&str> = names.into_iter().collect();
    if names.len() > MAX_ATOMS || !spend(fuel, 1 << names.len()) {
        return false;
    }
    (0u32..1 << names.len()).all(|case| {
        let on = |i: usize| case >> i & 1 == 1;
        let value = |atom: &str| settled(atom).or_else(|| names.iter().position(|n| *n == atom).map(on));
        !possible(&names, on) || eval(&premise, &value) != Some(true) || eval(&conclusion, &value) == Some(true)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clippy_run_settles_what_other_tools_set() {
        assert_eq!(known("docsrs"), Some(false));
        assert_eq!(known("not(any(docsrs,miri))"), Some(true));
        assert_eq!(known("all(unix,doc)"), Some(false));
        assert_eq!(known("any()"), Some(false));
        assert_eq!(known("all(unix,clippy)"), None);
        assert_eq!(known("feature=\"a,b(\""), None);
    }

    #[test]
    fn too_many_names_to_try_are_no_answer() {
        let any = |n: usize| format!("any({})", (0..n).map(|i| format!("feature=\"{i}\"")).collect::<Vec<_>>().join(","));
        assert_eq!(super::together([any(12).as_str()]), Some(true));
        assert_eq!(super::together([any(13).as_str()]), None);
        assert_eq!(super::together([any(12).as_str(), "unix"]), None);
    }

    #[test]
    fn predicates_of_one_build_hold_together() {
        let together = |texts: &[&str]| super::together(texts.iter().copied()) == Some(true);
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
        let implies = |one: &[&str], other: &[&str]| super::implies(one, other, &fuel);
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
        assert!(super::implies(&[some.as_str()], &[some.as_str()], &fuel));
        assert!(!super::implies(&[more.as_str()], &[more.as_str()], &fuel));
        // Nor with too little to spend.
        let little = Cell::new(100);
        assert!(!super::implies(&["feature=\"a\""], &["feature=\"a\""], &Cell::new(1)));
        assert!(super::implies(&["feature=\"a\""], &["feature=\"a\""], &little));
        assert_eq!(little.get(), 98);
        assert_eq!(together_within(["feature=\"a\""], &Cell::new(1)), None);
    }
}
