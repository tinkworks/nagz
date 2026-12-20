//! `cfg` predicates, as [`crate::modtree::attr_text`] writes them (no spaces): what a clippy run settles whatever
//! the target, and whether several can hold in one build.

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

/// Can one build of clippy's have every predicate in `texts`? No when there are too many names to try.
pub(crate) fn together<'a>(texts: impl IntoIterator<Item = &'a str>) -> bool {
    let all = Cfg::All(texts.into_iter().map(parse).collect());
    let mut names = BTreeSet::new();
    atoms(&all, &mut names);
    let names: Vec<&str> = names.into_iter().collect();
    names.len() <= MAX_ATOMS
        && (0u32..1 << names.len()).any(|case| {
            let on = |i: usize| case >> i & 1 == 1;
            let value = |atom: &str| settled(atom).or_else(|| names.iter().position(|n| *n == atom).map(on));
            possible(&names, on) && eval(&all, &value) == Some(true)
        })
}

/// Whether a name says what a target, or a profile, is: those differ between builds that no flag of cargo's picks.
fn of_a_target(atom: &str) -> bool {
    let key = atom.split_once('=').map_or(atom, |(key, _)| key);
    family(atom).is_some()
        || key.starts_with("target_")
        || matches!(key, "unix" | "windows" | "debug_assertions" | "panic" | "overflow_checks")
}

/// Whether every target, with some features and with `cfg(test)` or without, has a build with every predicate in
/// `texts`. `None` when there are too many names to try.
pub(crate) fn on_every_target<'a>(texts: impl IntoIterator<Item = &'a str>) -> Option<bool> {
    let all = Cfg::All(texts.into_iter().map(parse).collect());
    let mut names = BTreeSet::new();
    atoms(&all, &mut names);
    if names.len() > MAX_ATOMS {
        return None;
    }
    let (targets, others): (Vec<&str>, Vec<&str>) = names.into_iter().partition(|n| of_a_target(n));
    let every = (0u32..1 << targets.len()).all(|case| {
        let target = |i: usize| case >> i & 1 == 1;
        !possible(&targets, target)
            || (0u32..1 << others.len()).any(|more| {
                let value = |atom: &str| {
                    let at = |list: &[&str]| list.iter().position(|n| *n == atom);
                    settled(atom).or_else(|| at(&targets).map(target)).or_else(|| at(&others).map(|i| more >> i & 1 == 1))
                };
                eval(&all, &value) == Some(true)
            })
    });
    Some(every)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_build_on_every_target_needs_no_name_of_a_target() {
        for (texts, want) in [
            (&[][..], Some(true)),
            (&["feature=\"x\""][..], Some(true)),
            (&["test", "not(feature=\"x\")"][..], Some(true)),
            (&["not(unix)", "not(windows)"][..], Some(false)),
            (&["windows"][..], Some(false)),
            (&["any(unix,not(unix))"][..], Some(true)),
            (&["any(windows,feature=\"x\")"][..], Some(true)),
            (&["all(unix,feature=\"x\")"][..], Some(false)),
        ] {
            assert_eq!(on_every_target(texts.iter().copied()), want, "{texts:?}");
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

    #[test]
    fn predicates_of_one_build_hold_together() {
        assert!(together([]));
        assert!(together(["unix", "target_os=\"linux\"", "test"]));
        assert!(together(["feature=\"a\"", "feature=\"b\""]));
        assert!(together(["any(windows,unix)", "not(windows)"]));
        assert!(!together(["unix", "not(unix)"]));
        assert!(!together(["unix", "windows"]));
        assert!(!together(["not(unix)", "target_os=\"linux\""]));
        assert!(!together(["target_os=\"linux\"", "target_os=\"macos\""]));
        assert!(!together(["target_arch=\"x86_64\"", "all(test,target_arch=\"aarch64\")"]));
        assert!(!together(["docsrs"]));
        assert!(!together(["windows", "target_os=\"redox\""]));
        assert!(!together(["unix", "target_os=\"wasi\""]));
        assert!(together(["not(unix)", "target_os=\"wasi\""]));
        assert!(together(["unix", "target_os=\"horizon\""]));
    }
}
