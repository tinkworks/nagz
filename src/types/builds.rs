//! The two builds of a crate that `cargo clippy --all-targets` looks at: the one with `cfg(test)`, which rust-analyzer has loaded, and
//! the one without. Most crates have nothing in the second that the first hasn't, so it is read only where the text may tell them apart.

use super::bodies::files_of;
use crate::cfg::{NO_DEBUG_ASSERTIONS, UNKNOWN_IS_ON, asked_for, of_cfg};
use crate::units::Built;
use ra_ap_cfg::{CfgAtom, CfgDiff, CfgExpr, CfgOptions};
use ra_ap_hir::Symbol;
use ra_ap_hir_def::nameres::crate_def_map;
use ra_ap_ide_db::RootDatabase;
use ra_ap_ide_db::base_db::salsa::Setter;
use ra_ap_ide_db::base_db::{Crate, SourceDatabase, TargetKind, all_crates};
use ra_ap_rustc_lexer::{FrontmatterAllowed, TokenKind, tokenize};
use std::collections::{HashMap, HashSet};

/// How a run with flags of cargo's has the crates of a database that it compiles. Without such flags there is none.
pub(super) type Run = Option<HashMap<Crate, Built>>;

/// Whether cargo has a build of `krate` without `cfg(test)`, beside the one that is read first.
fn has_one_without_test(db: &RootDatabase, krate: Crate, run: &Run) -> bool {
    match run {
        None => !matches!(krate.data(db).target_kind, TargetKind::Test | TargetKind::Bench),
        Some(run) => run.get(&krate).is_some_and(|built| built.tests && built.plain),
    }
}

/// Gives `krate` the `cfg`s of the run that has it as `built` says: its features, and what the profile decides. The rest, which the target
/// and the build script do, cargo and rustc have told rust-analyzer.
///
/// What nagz can't tell is off, and on where [`UNKNOWN_IS_ON`] is there: what is found in one of the two alone is an error then.
pub(super) fn build_as(db: &mut RootDatabase, krate: Crate, built: &Built) {
    let mut options = krate.cfg_options(db).clone();
    let has = |name: &str| built.on.contains(name);
    let unknown_is_on = has(UNKNOWN_IS_ON);
    let (mut on, mut off) = (Vec::new(), Vec::new());
    for feature in options.get_cfg_values("feature").map(Symbol::as_str) {
        let may_be_on = has(&asked_for("*")) || has(&asked_for(feature));
        if !(has(feature) || (may_be_on && unknown_is_on)) {
            off.push(key("feature", feature));
        }
    }
    on.extend(built.on.iter().filter(|name| !name.contains(':')).map(|name| key("feature", name)));
    let debug = if has(&of_cfg("debug_assertions")) { unknown_is_on } else { !has(NO_DEBUG_ASSERTIONS) };
    if debug { &mut on } else { &mut off }.push(super::flag("debug_assertions"));
    if built.tests { &mut on } else { &mut off }.push(super::flag("test"));
    options.apply_diff(CfgDiff::new(on, off));
    // Where it has a build with `cfg(test)`, that one is read first.
    if unknown_is_on && (has(&of_cfg("panic")) || (built.panic_of_profile() && !built.tests)) {
        options.apply_diff(aborts());
    }
    krate.set_cfg_options(db).to(options);
}

fn key(key: &str, value: &str) -> CfgAtom {
    CfgAtom::KeyValue { key: Symbol::intern(key), value: Symbol::intern(value) }
}

/// What `panic = "abort"` changes.
fn aborts() -> CfgDiff {
    CfgDiff::new(vec![key("panic", "abort")], vec![key("panic", "unwind")])
}

/// Whether only the build of `krate` without `cfg(test)` has the `panic` that a profile may set, and has it here.
fn aborts_without_test(krate: Crate, run: &Run) -> bool {
    let built = run.as_ref().and_then(|run| run.get(&krate));
    built.is_some_and(|built| built.panic_of_profile() && built.on.contains(UNKNOWN_IS_ON))
}

/// Those of `crates` that have, or depend on a crate of the workspace that has, something that only a build without `cfg(test)` has.
pub(super) fn told_apart(db: &RootDatabase, crates: &[Crate], run: &Run) -> Vec<Crate> {
    let is_told = |k: &Crate| {
        let files = || files_of(db, crate_def_map(db, *k));
        k.data(db).origin.is_local()
            && has_one_without_test(db, *k, run)
            && files().iter().any(|f| {
                let text = db.file_text(f.file_id(db)).text(db);
                tells_test_apart(text) || (aborts_without_test(*k, run) && asks_for_panic(text))
            })
    };
    let told: HashSet<Crate> = all_crates(db).iter().copied().filter(is_told).collect();
    let is_of_one = |k: &Crate| told.contains(k) || k.transitive_deps(db).iter().any(|of| told.contains(of));
    crates.iter().copied().filter(is_of_one).collect()
}

/// Takes `cfg(test)` from all crates but the tests themselves. For a database that has answered nothing yet: rust-analyzer's solver may keep
/// an answer over an edit that changes it (`spike/hir/README.md`, "rust-analyzer loses a dependency").
pub(super) fn take_test(db: &mut RootDatabase, run: &Run) {
    let ours: Vec<Crate> =
        all_crates(db).iter().copied().filter(|k| k.data(db).origin.is_local() && has_one_without_test(db, *k, run)).collect();
    for krate in ours {
        let options = without_test(krate.cfg_options(db), aborts_without_test(krate, run));
        krate.set_cfg_options(db).to(options);
    }
}

/// Takes `cfg(test)` from the crates of this machine's files that `run` doesn't have, such as a dependency by a path that is no member:
/// rust-analyzer gives it to them too, and cargo never does.
pub(super) fn take_test_from_others(db: &mut RootDatabase, run: &HashMap<Crate, Built>) {
    let others: Vec<Crate> = all_crates(db).iter().copied().filter(|k| k.data(db).origin.is_local() && !run.contains_key(k)).collect();
    for krate in others {
        let options = without_test(krate.cfg_options(db), false);
        krate.set_cfg_options(db).to(options);
    }
}

fn without_test(options: &CfgOptions, aborts_then: bool) -> CfgOptions {
    let mut options = options.clone();
    options.apply_diff(CfgDiff::new(Vec::new(), vec![super::flag("test")]));
    if aborts_then {
        options.apply_diff(aborts());
    }
    options
}

/// Which build has some code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum With {
    Test,
    NoTest,
}

/// The `cfg`s of a crate, which outlive the database.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Options {
    options: CfgOptions,
    /// Those of its build without `cfg(test)`, if cargo has one.
    without_test: Option<CfgOptions>,
}

impl Options {
    pub(super) fn of(db: &RootDatabase, krate: Crate, run: &Run) -> Options {
        let options = krate.cfg_options(db).clone();
        let aborts_then = aborts_without_test(krate, run);
        Options { without_test: has_one_without_test(db, krate, run).then(|| without_test(&options, aborts_then)), options }
    }

    /// The build that has what is under all of `cfgs`: the one with `cfg(test)` if it does.
    pub(super) fn may_have(&self, cfgs: &[CfgExpr]) -> Option<With> {
        let has = |options: &CfgOptions| cfgs.iter().all(|cfg| options.check(cfg) != Some(false));
        if has(&self.options) {
            return Some(With::Test);
        }
        self.without_test.as_ref().is_some_and(has).then_some(With::NoTest)
    }
}

/// Whether `text` may have code that a build with `cfg(test)` leaves out: a `not(test)`, the other arm of a `cfg_if!` or a `cfg_select!`,
/// a macro that one with `cfg(test)` takes the place of, or a module that `cfg(test)` gives another file.
fn tells_test_apart(text: &str) -> bool {
    // Most texts have none of these.
    if !text.contains("test") || !["not", "cfg_if", "cfg_select", "cfg_attr", "macro_rules"].iter().any(|word| text.contains(word)) {
        return false;
    }
    let text = &code_of(text);
    let names_test = |within: &str| words(within).any(|word| word == "test");
    let mut nots = groups(text, "not");
    let mut cfgs = groups(text, "cfg");
    let mut attrs = groups(text, "cfg_attr");
    let is_a_macro = |rest: &str| {
        let rest = rest.trim_start_matches(|c: char| c == ']' || c.is_whitespace());
        // Other attributes may be between them.
        rest.lines().map(str::trim_start).find(|line| !line.starts_with("#[")).is_some_and(|line| line.starts_with("macro_rules"))
    };
    nots.any(|(within, _)| names_test(within))
        || ["cfg_if", "cfg_select"].iter().any(|name| words(text).any(|word| word == *name))
        || attrs.any(|(within, _)| names_test(within) && words(within).any(|word| word == "path"))
        || cfgs.any(|(within, rest)| names_test(within) && is_a_macro(rest))
}

/// Whether `text` may have a predicate on `panic`.
fn asks_for_panic(text: &str) -> bool {
    if !text.contains("panic") {
        return false;
    }
    let text = &code_of(text);
    text.match_indices("panic").any(|(at, name)| {
        let is_compared = text[at + name.len()..].trim_start().strip_prefix('=').is_some_and(|rest| !rest.starts_with(['=', '>']));
        is_compared && !text[..at].ends_with(is_part_of_a_word)
    })
}

/// `text` with a space for each string and comment: a test may have a crate's text in one.
fn code_of(text: &str) -> String {
    let mut at = 0;
    let parts = tokenize(text, FrontmatterAllowed::Yes).map(|token| {
        let start = at;
        at += token.len as usize;
        match token.kind {
            TokenKind::Literal { .. } | TokenKind::LineComment { .. } | TokenKind::BlockComment { .. } => " ",
            _ => &text[start..at],
        }
    });
    parts.collect()
}

fn is_part_of_a_word(c: char) -> bool {
    c == '_' || c.is_alphanumeric()
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c| !is_part_of_a_word(c))
}

/// What is in the parentheses after each word `name` in `text`, and what is after them.
fn groups<'a>(text: &'a str, name: &str) -> impl Iterator<Item = (&'a str, &'a str)> {
    text.match_indices(name).filter_map(move |(at, name)| {
        let within = text[at + name.len()..].trim_start().strip_prefix('(')?;
        if text[..at].ends_with(is_part_of_a_word) {
            return None;
        }
        let mut depth = 1usize;
        let end = within.find(|c| {
            match c {
                '(' => depth += 1,
                ')' => depth -= 1,
                _ => {}
            }
            depth == 0
        })?;
        Some((&within[..end], &within[end + 1..]))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_tells_the_builds_apart_only_by_what_the_other_has() {
        for text in [
            "#[cfg(not(test))]\nfn f() {}",
            "#[cfg(all(unix, not(any(test, feature = \"a\"))))] fn f() {}",
            "#[cfg(not( test ))]",
            "#![cfg_attr(not(test), no_std)]",
            "cfg_if! { if #[cfg(test)] { a!() } else { b!() } }",
            "cfg_select! { test => {} _ => { a!() } }",
            "#[cfg_attr(test, path = \"fake.rs\")]\nmod real;",
            "#[cfg(test)]\n#[macro_use]\nmacro_rules! m { () => {} }",
            "#[cfg(test)] macro_rules! m { () => {} }",
        ] {
            assert!(tells_test_apart(text), "{text}");
        }
        for text in [
            "",
            "#[cfg(test)]\nmod tests { #[test]\nfn f() {} }",
            "#[cfg(not(unix))]\nfn f() {}\n#[cfg(test)]\nmod tests;",
            "#[cfg_attr(test, allow(unused))]\nfn f() {}",
            "fn f() { cannot(test); not(attest) }",
            "#[cfg(not(test",
            "/// Not `#[cfg(not(test))]`.\nfn f() { g(\"#[cfg(not(test))]\", r#\"cfg_if! { test }\"#) } // cfg_if!",
        ] {
            assert!(!tells_test_apart(text), "{text}");
        }
    }

    #[test]
    fn a_text_asks_for_panic_only_where_it_compares_it() {
        for text in ["#[cfg(panic = \"abort\")]\nfn f() {}", "cfg_select! { panic=\"unwind\" => {} _ => {} }"] {
            assert!(asks_for_panic(text), "{text}");
        }
        for text in ["", "panic!(\"panic = 1\")", "// panic = \"abort\"", "let no_panic = 1;", "a.panic == 1", "match x { panic => 1 }"] {
            assert!(!asks_for_panic(text), "{text}");
        }
    }
}
