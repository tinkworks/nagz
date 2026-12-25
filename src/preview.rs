//! Which of the ported lints a run checks (#136): those that are proven at least as correct as clippy's, and those that
//! the codebase asks for.
//!
//! A lint starts in `preview` by being in no list: [`PROVEN`](crate::proven::PROVEN) names the others, each with its
//! evidence. A lint in preview reports nothing, whatever a manifest, an attribute or `-W` says of its level: those are
//! written for clippy. The root's `Cargo.toml` turns it on, in a table that cargo leaves alone:
//!
//! ```toml
//! [workspace.metadata.nagz]
//! preview = ["clippy::todo"]      # or ["all"]
//! off = ["clippy::unwrap_used"]   # not for nagz, whatever its level
//! check-cfg-off = true            # also what is in code that a `cfg` leaves out of clippy's build here
//! skip = ["bench"]                # not the files in there that no crate loads
//! ```
//!
//! So does `--preview`, which comes after the table as `-W` comes after `[lints]`, and `--check-cfg-off` does what `check-cfg-off` does.
//! `--skip` adds to `skip`.

use crate::cargo_lints::CLIPPY_GROUPS;
use crate::manifest::Lints;
use crate::old_names::current;
use crate::proven::PROVEN;
use crate::{Config, Level, Lint, Rustflags, Skip};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use toml::{Table, Value};

/// How far nagz's port of a lint is trusted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// Checked only where a codebase or `--preview` asks for it.
    Preview,
    /// Checked wherever its level isn't allow: its answers are shown to be at least as correct as clippy's.
    Proven,
}

impl Lint {
    #[must_use]
    pub fn state(self) -> State {
        if PROVEN.contains(&self) { State::Proven } else { State::Preview }
    }
}

const WORDS: usize = Lint::ALL.len().div_ceil(64);

/// A set of lints, small enough for the key of each file in the cache.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LintSet([u64; WORDS]);

impl LintSet {
    pub(crate) const fn of(lints: &[Lint]) -> LintSet {
        let mut words = [0; WORDS];
        let mut i = 0;
        while i < lints.len() {
            let at = lints[i] as usize;
            words[at / 64] |= 1 << (at % 64);
            i += 1;
        }
        LintSet(words)
    }

    pub(crate) const EVERY: LintSet = LintSet::of(Lint::ALL);

    pub(crate) fn has(&self, lint: Lint) -> bool {
        self.meets(&LintSet::of(&[lint]))
    }

    /// Whether a lint is in both.
    pub(crate) fn meets(&self, other: &LintSet) -> bool {
        self.0.iter().zip(&other.0).any(|(a, b)| a & b != 0)
    }

    /// The lints of this that are in `other` too, and those that aren't.
    pub(crate) fn split(&self, other: &LintSet) -> (LintSet, LintSet) {
        let with = |keep: fn(u64, u64) -> u64| LintSet(std::array::from_fn(|i| keep(self.0[i], other.0[i])));
        (with(|a, b| a & b), with(|a, b| a & !b))
    }

    pub(crate) fn len(&self) -> usize {
        self.0.iter().map(|w| w.count_ones() as usize).sum()
    }
}

/// The lints that `name` stands for in `preview` and `--preview`: a ported lint, or `all` of them.
pub(crate) fn asked(name: &str) -> Result<Vec<Lint>, String> {
    if name == "all" {
        return Ok(Lint::ALL.to_vec());
    }
    Lint::from_name(name).map(|lint| vec![lint]).ok_or_else(|| {
        if is_group(name) { format!("`{name}` is a group: name each lint, or `all`") } else { format!("`{name}` is not a lint nagz ports") }
    })
}

/// Whether `name` is no lint's but that of `warnings`, a group of clippy's or a group with a ported lint.
fn is_group(name: &str) -> bool {
    let clippy_s = name.strip_prefix("clippy::").is_some_and(|n| CLIPPY_GROUPS.contains(&n));
    clippy_s || (Lint::from_name(name).is_none() && Config::knows(name))
}

/// The table `[workspace.metadata.nagz]` of the root's manifest, or `[package.metadata.nagz]` there.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Switches {
    preview: BTreeSet<Lint>,
    /// By its current name: a lint of clippy's that nagz doesn't port may be here, to say that nagz needn't check it.
    off: BTreeSet<String>,
    /// Whether code that clippy's build here leaves out is checked too.
    pub(crate) check_cfg_off: bool,
    /// Paths from the root, as in [`Config::skip`].
    pub(crate) skip: Vec<PathBuf>,
}

impl Switches {
    /// What the root's manifest `doc` says, or what is wrong with it. A name that nagz doesn't know is an error: the lint
    /// would stay unchecked in silence.
    pub(crate) fn read(doc: &Table) -> Result<Switches, String> {
        let of = |table: &str| doc.get(table).and_then(|t| t.get("metadata")).and_then(|m| m.get("nagz"));
        let (place, found) = match (of("workspace"), of("package")) {
            (Some(_), Some(_)) => return Err("nagz's table is there twice: `workspace.metadata.nagz` and `package.metadata.nagz`".into()),
            (Some(found), None) => ("workspace.metadata.nagz", found),
            (None, Some(found)) => ("package.metadata.nagz", found),
            (None, None) => return Ok(Switches::default()),
        };
        let table = found.as_table().ok_or_else(|| format!("`{place}` is no table"))?;
        if let Some(key) = table.keys().find(|key| !matches!(key.as_str(), "preview" | "off" | "check-cfg-off" | "skip")) {
            return Err(format!("`{place}` has no key `{key}`: only `preview`, `off`, `check-cfg-off` and `skip`"));
        }
        let list = |key: &str| -> Result<Vec<&str>, String> {
            let names = table.get(key).map(|v| v.as_array().and_then(|l| l.iter().map(Value::as_str).collect::<Option<Vec<_>>>()));
            names.unwrap_or_else(|| Some(Vec::new())).ok_or_else(|| format!("`{place}.{key}` is no list of names"))
        };
        let check_cfg_off = match table.get("check-cfg-off") {
            Some(value) => value.as_bool().ok_or_else(|| format!("`{place}.check-cfg-off` is neither `true` nor `false`"))?,
            None => false,
        };
        let mut out = Switches { check_cfg_off, ..Switches::default() };
        for name in list("preview")? {
            out.preview.extend(asked(name).map_err(|why| format!("`{place}.preview`: {why}"))?);
        }
        for name in list("off")? {
            let bare = name.strip_prefix("clippy::").unwrap_or_default();
            let of_clippy = !bare.is_empty() && bare.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
            if is_group(name) || !(of_clippy || Lint::from_name(name).is_some()) {
                return Err(format!("`{place}.off`: `{name}` is no lint of clippy's and none that nagz ports"));
            }
            out.off.insert(current(name).to_string());
        }
        for path in list("skip")? {
            out.skip.push(Skip::path_from(path).map_err(|why| format!("`{place}.skip`: `{path}` {why}"))?);
        }
        Ok(out)
    }

    /// The lints that are checked, with those that the caller asks for (`--preview`), which `off` doesn't take back.
    pub(crate) fn on(&self, by_caller: &BTreeSet<Lint>) -> LintSet {
        let table = PROVEN.iter().chain(&self.preview).filter(|lint| !self.off.contains(lint.name()));
        LintSet::of(&table.chain(by_caller).copied().collect::<Vec<_>>())
    }
}

/// A lint that the codebase or the command line names above allow, and that nagz didn't check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotChecked {
    pub lint: String,
    /// nagz ports it, and it is in preview or needs types. Otherwise nagz doesn't have it.
    pub ported: bool,
    /// It is turned on, and only `--types` answers it.
    pub needs_types: bool,
    /// The highest level that it has in a package.
    pub level: Level,
}

/// The lints of a run: how many it checked, and which it was asked for and didn't.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Checked {
    /// How many lints were on, whatever their levels.
    pub on: usize,
    /// Those named one by one in a manifest that a package takes its lints from, by its path from the root, or on the command
    /// line, by "". Not those that an attribute in the code names, nor rustc's that nagz doesn't port.
    pub named: BTreeMap<String, Vec<NotChecked>>,
    /// Ported lints that a group or clippy's own default has above allow, and that are in preview.
    pub by_group: BTreeSet<Lint>,
    /// Those that are turned on and need the types that this run doesn't have.
    pub untyped: BTreeSet<Lint>,
}

/// What [`Checked::at_deny`] says of lints: by it `scripts/scoreboard.py` tells them from a file that wasn't read.
const AT_DENY: &str = "it has these lints at deny, and nagz didn't check them";

impl Checked {
    /// What keeps the run from being a clean answer, by where it is said: a lint at deny that wasn't checked, or no lint at all.
    pub(crate) fn at_deny(&self) -> Vec<(String, String)> {
        let mut out = Vec::new();
        if self.on == 0 {
            let why = "no lint is on, so nothing was checked: `preview` in `[workspace.metadata.nagz]`, or --preview, turns lints on";
            out.push(("Cargo.toml".to_string(), why.to_string()));
        }
        for (path, lints) in &self.named {
            let lints: Vec<&NotChecked> = lints.iter().filter(|l| l.level >= Level::Deny).collect();
            if !lints.is_empty() {
                let path = if path.is_empty() { "the command line" } else { path };
                let how = "in `[workspace.metadata.nagz]`, `preview` turns on one that is in preview, and `off` leaves any to clippy; `--types` checks one that needs it";
                out.push((path.to_string(), format!("{AT_DENY}: {}; {how}", listed(&lints))));
            }
        }
        out
    }

    /// The lines that say what wasn't checked, for stderr.
    #[must_use]
    pub fn notes(&self) -> Vec<String> {
        let named: BTreeMap<&str, &NotChecked> = self.named.values().flatten().map(|l| (l.lint.as_str(), l)).collect();
        let mut out = Vec::new();
        if !named.is_empty() {
            let lints: Vec<&NotChecked> = named.into_values().collect();
            out.push(format!("{} of the lints that this run names weren't checked: {}", lints.len(), listed(&lints)));
        }
        if !self.by_group.is_empty() {
            let n = self.by_group.len();
            out.push(format!("{n} more lints that are on for clippy, by a group or by default, are in preview and weren't checked"));
        }
        if !self.untyped.is_empty() {
            let names: Vec<String> = self.untyped.iter().map(|l| format!("`{}`", l.name())).collect();
            out.push(format!("only a run with --types checks {}, so this one didn't", names.join(" and ")));
        }
        out
    }
}

fn listed(lints: &[&NotChecked]) -> String {
    let why = |l: &NotChecked| match (l.ported, l.needs_types) {
        (false, _) => "not ported",
        (true, false) => "preview",
        (true, true) => "needs --types",
    };
    let one = |l: &&NotChecked| format!("`{}` ({})", l.lint, why(l));
    lints.iter().map(one).collect::<Vec<_>>().join(", ")
}

/// What the packages of a run ask for, gathered one by one.
#[derive(Debug, Default)]
pub(crate) struct Asked {
    named: BTreeMap<(PathBuf, String), NotChecked>,
    by_group: BTreeSet<Lint>,
    untyped: BTreeSet<Lint>,
}

impl Asked {
    /// Note what a package asks for that isn't checked: `lints` are those of the manifest at `path` that it takes its lints
    /// from, `config` its own.
    pub(crate) fn package(&mut self, path: &Path, lints: &Lints, config: &Config, switches: &Switches) {
        let levels = lints.levels.iter().map(|(name, level)| (current(name), level));
        for (name, level) in levels.filter(|(name, _)| !switches.off.contains(*name) && !is_group(name)) {
            let lint = Lint::from_name(name);
            let level = match lint {
                Some(lint) if config.on.has(lint) => continue,
                Some(lint) => config.level_if_on(lint, false, &[], std::iter::empty()),
                // rustc says what its own lints find wherever the code is compiled.
                None if !name.starts_with("clippy::") => continue,
                None => config.with_warnings(*level),
            };
            self.name(path, name, lint, config, level);
        }
        for &lint in Lint::ALL.iter().filter(|l| !config.on.has(**l) && !switches.off.contains(l.name())) {
            if config.level_if_on(lint, false, &[], std::iter::empty()) > Level::Allow {
                if config.untyped.has(lint) {
                    self.untyped.insert(lint)
                } else {
                    self.by_group.insert(lint)
                };
            }
        }
    }

    /// Note what the command line that `config` has names and isn't checked. `rustflags` are the flags it has from the environment.
    pub(crate) fn command_line(&mut self, config: &Config, rustflags: &Rustflags) {
        // One that only a group forces is no lint that the run names.
        let forced = config.force_warn.iter().filter(|lint| !rustflags.forces_by_group(**lint)).map(|lint| lint.name());
        for name in config.command_line_names().chain(forced) {
            if let Some(lint) = Lint::from_name(name).filter(|l| !config.on.has(*l)) {
                self.name(Path::new(""), lint.name(), Some(lint), config, config.level_if_on(lint, false, &[], std::iter::empty()));
            }
        }
    }

    fn name(&mut self, path: &Path, name: &str, lint: Option<Lint>, config: &Config, level: Level) {
        if level > Level::Allow {
            let known = self.named.entry((path.to_path_buf(), name.to_string()));
            let needs_types = lint.is_some_and(|lint| config.untyped.has(lint));
            let known = known.or_insert_with(|| NotChecked { lint: name.to_string(), ported: lint.is_some(), needs_types, level });
            known.level = known.level.max(level);
        }
    }

    /// All of it, with `on` lints checked and each path as `shown` gives it.
    pub(crate) fn checked(&self, on: &LintSet, shown: impl Fn(&Path) -> String) -> Checked {
        let mut out = Checked { on: on.len(), ..Checked::default() };
        for ((path, _), lint) in &self.named {
            out.named.entry(shown(path)).or_default().push(lint.clone());
        }
        let named: BTreeSet<&str> = out.named.values().flatten().map(|l| l.lint.as_str()).collect();
        let unnamed = |lints: &BTreeSet<Lint>| lints.iter().copied().filter(|l| !named.contains(l.name())).collect();
        (out.by_group, out.untyped) = (unnamed(&self.by_group), unnamed(&self.untyped));
        out
    }
}
