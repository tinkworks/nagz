//! `nagz --types`: the lints of the syntax tier that types decide, answered with types, in a build with the `types` feature
//! (README, "Types").
//!
//! The rest of nagz runs first, as it does without the flag, and gives each file its levels, its `clippy.toml` and what its
//! crates hand down. Then rust-analyzer gives the type of what each call is on, and its answer takes the place of the syntax
//! tier's for the lints in [`TYPED`], at the same levels. Without one of them on, no workspace is loaded.
//!
//! - `load`: the workspace in rust-analyzer's database;
//! - `bodies`: which calls, comparisons and remainders there are, and what the types say of each; and the walk over the bodies;
//! - `builds`: what only a build without `cfg(test)` has;
//! - `consts`: the value of a divisor, as clippy computes it;
//! - `disallowed`: what the paths of clippy.toml's `disallowed-methods` name, and what calls it;
//! - `included`: where the files that a build script wrote are loaded;
//! - `listed_types`: what names a type or a trait of its `disallowed-types`;
//! - `listed_macros`: what calls a macro of its `disallowed-macros`;
//! - `made`: the lints on what macros make;
//! - `calls`: those of these that look at calls, as `print!` in a macro's arguments;
//! - `awaits`, `bounds`, `comparisons`, `constants`, `manual_map`, `results` and `struct_pattern`: the lints that nothing but types answers ([`Lint::needs_types`]), which the syntax tier has none of;
//! - `map_unwrap_or`: that lint, whose receiver the text may not tell;
//! - `memory`: the most of it that a run may take;
//! - `same`: whether two expressions are the same to clippy;
//! - `shapes`: where code looks like a finding of theirs;
//! - `spans`: where rustc says that what a macro makes is;
//! - `stores`: the code of an item that is in its types, beside its body.
//!
//! What rust-analyzer can't answer is no clean answer: it is in [`Report::untyped`], and nagz exits with 4.

mod awaits;
pub(crate) mod bodies;
mod bounds;
mod builds;
mod calls;
mod comparisons;
mod constants;
mod consts;
pub(crate) mod disallowed;
pub(crate) mod included;
mod listed_macros;
mod listed_types;
pub(crate) mod load;
pub(crate) mod made;
mod manual_map;
pub(crate) mod map_unwrap_or;
mod memory;
mod results;
mod same;
pub(crate) mod shapes;
pub(crate) mod spans;
mod stores;
mod struct_pattern;

use crate::builds::NEVER;
use crate::files::Files;
use crate::modtree::View;
use crate::needed::Whole;
use crate::source::{Crates, LineIndex, Sites, lint_syntax, lint_typed, predicate};
use crate::suggest::{Suggestion, Told, typed};
use crate::syntax::arguments::StdNames;
use crate::tree::{InCrates, Open, Spot, lint_builds_then, lint_files, on_threads, place_of, with_crates};
use crate::units::{Built, Part, Units};
use crate::{Build, Cache, Config, Configuration, Dir, Finding, Level, Lint, Report, cfg, nesting};
use bodies::Answers;
use builds::{Options, Run, With};
use disallowed::Wanted;
use made::ADDED;
use memory::Limit;
pub use memory::Resources;
use ra_ap_cfg::{CfgAtom, CfgDiff, CfgExpr};
use ra_ap_hir as hir;
use ra_ap_ide_db::RootDatabase;
use ra_ap_ide_db::base_db::salsa::Setter;
use ra_ap_ide_db::base_db::{Crate, SourceDatabase, all_crates};
use ra_ap_syntax::{AstNode, SourceFile, SyntaxKind, SyntaxNode, SyntaxToken, TextRange, TextSize, ast};
use ra_ap_vfs::{FileId, Vfs};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The lints that types answer.
pub const TYPED: &[Lint] = &[
    Lint::AbsurdExtremeComparisons,
    Lint::AwaitHoldingLock,
    Lint::AwaitHoldingRefcellRef,
    Lint::BadBitMask,
    Lint::CharsLastCmp,
    Lint::CharsNextCmp,
    Lint::DisallowedMacros,
    Lint::DisallowedMethods,
    Lint::DisallowedTypes,
    Lint::ErasingOp,
    Lint::ExpectUsed,
    Lint::IdentityOp,
    Lint::ImpossibleComparisons,
    Lint::IneffectiveBitMask,
    Lint::IsDigitAsciiRadix,
    Lint::IterNthZero,
    Lint::IterSkipZero,
    Lint::IteratorStepByZero,
    Lint::ManualMap,
    Lint::ManualRangeContains,
    Lint::MapUnwrapOr,
    Lint::MinMax,
    Lint::ModuloOne,
    Lint::OutOfBoundsIndexing,
    Lint::RedundantComparisons,
    Lint::RepeatOnce,
    Lint::ReversedEmptyRanges,
    Lint::SuspiciousSplitn,
    Lint::UnneededStructPattern,
    Lint::UnwrapUsed,
    Lint::ZeroDividedByZero,
];

/// Why nothing was checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// The directory isn't one that can be loaded.
    Argument(String),
    /// The workspace, or something it needs, can't be loaded.
    Load(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (Error::Argument(why) | Error::Load(why)) = self;
        f.write_str(why)
    }
}

impl std::error::Error for Error {}

/// What cargo refuses, or nagz can't follow, of the flags that it is given.
impl From<String> for Error {
    fn from(why: String) -> Error {
        Error::Argument(why)
    }
}

/// What the types cost.
#[derive(Clone, Copy, Debug, Default)]
pub struct Work {
    /// Cargo and the build scripts, and rust-analyzer's reading of the workspace.
    pub load: Duration,
    /// Names, macros and types.
    pub infer: Duration,
    pub crates: usize,
    pub bodies: usize,
    /// Those whose types were inferred for a call in them, with what these need.
    pub inferred: usize,
}

/// The most bytes of memory that this process had resident so far, where the system says (Linux).
#[must_use]
pub fn peak_memory() -> Option<u64> {
    memory::peak()
}

/// [`lint_tree`](crate::lint_tree) with the answers of types for the lints in [`TYPED`], and what those cost: nothing when
/// none of them is on.
///
/// # Errors
/// The workspace can't be loaded.
pub fn lint_tree_typed(root: &Path, base: &Config, cache: &mut Cache, with: &Resources) -> Result<(Report, Option<Work>), Error> {
    let threads = with.threads;
    let source = Dir::new(root);
    let mut base = base.clone();
    base.types = true;
    let base = &base;
    let mut report = lint_files(&source, base, cache, threads);
    let whole = Whole::of_run(&source, base);
    let work = with_crates(&whole, base, threads, |files| {
        let lints = wanted(files);
        if lints.is_empty() {
            return Ok(None);
        }
        if !root.join("Cargo.toml").is_file() {
            // Cargo would go on to a workspace further up, and the answer would be about other code than what was asked for.
            return Err(Error::Argument(format!("{}: no Cargo.toml in it, which --types needs", root.display())));
        }
        refuse_too_deep(&report)?;
        let (tier, work) = Tier::read(root, files, &lints, with)?;
        tier.answer(files, &lints, threads, &mut report);
        Ok(Some(work))
    })?;
    Ok((report, work))
}

/// A report and, for each of its findings, the places of the configurations that have it.
pub type InConfigurations = (Report, Vec<Vec<usize>>);

/// [`lint_builds`](crate::lint_builds) with the answers of types, as [`lint_tree_typed`] is [`lint_tree`](crate::lint_tree) with them: each
/// configuration is asked with the features, the target and the crates that it has.
///
/// # Errors
/// Cargo would refuse the flags of one, or the workspace can't be loaded with them.
pub fn lint_builds_typed(
    root: &Path,
    base: &Config,
    configurations: &[Configuration],
    cache: &mut Cache,
    with: &Resources,
) -> Result<(InConfigurations, Option<Work>), Error> {
    let mut base = base.clone();
    base.types = true;
    let threads = with.threads;
    let mut tiers = Tiers { root: canonical(root)?, with: *with, workspaces: Vec::new(), last: None, work: None };
    let found = lint_builds_then(&Dir::new(root), &base, configurations, cache, threads, &mut |whole, base, build, report| {
        with_crates(whole, base, threads, |files| tiers.answer(whole, build, files, report))
    })?;
    Ok((found, tiers.work))
}

/// What rust-analyzer leaves out of the text of a file: a byte order mark, and the `\r` of each `\r\n`.
struct Normal {
    mark: u32,
    /// Where in the text without them each `\r` was, in order.
    returns: Vec<u32>,
}

impl Normal {
    fn of(text: &str) -> Normal {
        let rest = text.strip_prefix('\u{feff}').unwrap_or(text);
        let size = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
        let returns = rest.match_indices("\r\n").enumerate().map(|(before, (at, _))| size(at - before)).collect();
        Normal { mark: size(text.len() - rest.len()), returns }
    }

    /// Where in the file the place `at` of the text without them is: before the `\r` of the line's end that is there.
    fn in_file(&self, at: u32) -> u32 {
        let before = self.returns.partition_point(|&r| r < at);
        at + self.mark + u32::try_from(before).unwrap_or(u32::MAX)
    }

    /// Make the edits of `suggestion`, which are to the text without them, edits to the file. What they write ends its lines as the file does.
    fn put_back(&self, suggestion: &mut Suggestion) {
        for edit in &mut suggestion.edits {
            (edit.start, edit.end) = (self.in_file(edit.start), self.in_file(edit.end));
            if !self.returns.is_empty() {
                edit.text = edit.text.replace('\n', "\r\n");
            }
        }
        suggestion.or.iter_mut().for_each(|other| self.put_back(other));
    }
}

/// rust-analyzer has no limit of its own for nesting: it takes minutes, or the stack.
fn refuse_too_deep(report: &Report) -> Result<(), Error> {
    let first = report.too_deep.first();
    first.map_or(Ok(()), |first| Err(Error::Load(format!("{first} nests too deep for rust-analyzer"))))
}

fn canonical(root: &Path) -> Result<PathBuf, Error> {
    std::fs::canonicalize(root).map_err(|e| Error::Load(format!("{}: {e}", root.display())))
}

/// What the types say of the builds of a run with flags of cargo's, one after the other.
struct Tiers {
    root: PathBuf,
    with: Resources,
    /// Cargo and the build scripts ran once for each of these.
    workspaces: Vec<(load::Flags, load::Workspace)>,
    /// The last answers, with what was asked, in the same order: a build that hangs on what nagz can't tell is linted twice, and the second time
    /// asks for what the first did and more.
    last: Option<(Asked, Vec<Vec<Tier>>)>,
    work: Option<Work>,
}

/// The parts of a build, each with cargo's flags for it, and what is looked for there.
struct Asked {
    /// Each in the ways that it may be.
    parts: Vec<Vec<(load::Flags, Part)>>,
    lints: Wanted,
}

impl Tiers {
    /// Puts the answers for the build `build` of the tree `whole`, whose crates are its units, in `report`. A finding that is there in one way
    /// that a part may be and not in the other isn't in the report: what decides may be a `cfg` in another crate, far from the finding.
    fn answer(&mut self, whole: &Whole<'_>, build: &Build, files: &[InCrates<'_>], report: &mut Report) -> Result<Open, Error> {
        let lints = wanted(files);
        let Some(units) = whole.units.as_ref().filter(|_| !lints.is_empty()) else { return Ok(Open::default()) };
        refuse_too_deep(report)?;
        let asked = Asked { parts: self.parts(units, build, whole.root()), lints };
        let tiers = self.read(&asked)?;
        let before = std::mem::take(&mut report.findings);
        let (mut sure, mut open): (BTreeMap<Spot, Finding>, BTreeMap<Spot, Finding>) = Default::default();
        let mut untyped = BTreeSet::new();
        for ways in &tiers {
            let mut found: Vec<BTreeMap<Spot, Finding>> = Vec::new();
            for tier in ways {
                report.findings.clone_from(&before);
                tier.answer(files, &asked.lints, self.with.threads, report);
                found.push(std::mem::take(&mut report.findings).into_iter().map(|found| (place_of(&found), found.1)).collect());
                untyped.extend(std::mem::take(&mut report.untyped));
            }
            let spots: Vec<BTreeSet<Spot>> = found.iter().map(|found| found.keys().cloned().collect()).collect();
            for (spot, finding) in found.into_iter().flatten() {
                let in_each = spots.iter().all(|spots| spots.contains(&spot));
                if in_each { &mut sure } else { &mut open }.insert(spot, finding);
            }
        }
        // Another part's crate may have it for sure.
        open.retain(|spot, _| !sure.contains_key(spot));
        let shown =
            |found: BTreeMap<Spot, Finding>| found.into_iter().map(|((path, ..), f)| (path.to_string_lossy().into_owned(), f)).collect();
        report.findings = shown(sure);
        report.untyped = untyped.into_iter().collect();
        let is_unsure = asked.parts.iter().flatten().any(|(_, part)| part.is_unsure());
        self.last = Some((asked, tiers));
        Ok(Open { is_unsure, findings: shown(open) })
    }

    /// The parts of `units`, with the paths that rust-analyzer has for those below `from`.
    fn parts(&self, units: &Units, build: &Build, from: &Path) -> Vec<Vec<(load::Flags, Part)>> {
        let here = |path: &Path| self.root.join(path.strip_prefix(from).unwrap_or(path));
        let moved = |crates: BTreeMap<(PathBuf, PathBuf), Built>| {
            crates.into_iter().map(|((dir, root), built)| ((here(&dir), here(&root)), built)).collect::<BTreeMap<_, _>>()
        };
        let with_flags = |part: Part| {
            let part = Part { read: moved(part.read), others: moved(part.others), ..part };
            let flags = load::Flags {
                // Cargo's configuration may name another.
                target: part.target.clone().unwrap_or_else(|| "host-tuple".to_owned()),
                features: build.features.clone(),
                all_features: build.all_features,
                no_default_features: build.no_default_features,
                profile: build.profile.clone(),
                locked: build.locked,
                offline: build.offline,
                debug_assertions: !part.read.values().any(|built| built.on.contains(cfg::NO_DEBUG_ASSERTIONS)),
            };
            (flags, part)
        };
        units.parts().into_iter().map(|ways| ways.into_iter().map(with_flags).collect()).collect()
    }

    /// The answers for each part of `asked`, in each way: the last ones where they are of the same.
    fn read(&mut self, asked: &Asked) -> Result<Vec<Vec<Tier>>, Error> {
        let last = self.last.take().filter(|(last, _)| last.lints.is_as(&asked.lints));
        let mut last: Vec<_> =
            last.into_iter().flat_map(|(last, tiers)| last.parts.into_iter().flatten().zip(tiers.into_iter().flatten())).collect();
        let mut tiers = Vec::new();
        for of in asked.parts.iter().flatten() {
            if let Some(at) = last.iter().position(|(before, _)| before == of) {
                tiers.push(last.swap_remove(at).1);
                continue;
            }
            let (flags, part) = of;
            let start = Instant::now();
            let at = if let Some(at) = self.workspaces.iter().position(|(of, _)| of == flags) {
                at
            } else {
                let build = load::Build { without: &[], tests: true, threads: self.with.threads, flags: Some(flags.clone()) };
                self.workspaces.push((flags.clone(), load::workspace(&self.root, &build).map_err(Error::Load)?));
                self.workspaces.len() - 1
            };
            let load = start.elapsed();
            let (tier, more) = Tier::of(&self.workspaces[at].1, &self.root, &Selected::Part(part), &asked.lints, &self.with)?;
            let work = self.work.get_or_insert_default();
            work.load += load + more.load;
            work.infer += more.infer;
            work.crates += more.crates;
            work.bodies += more.bodies;
            work.inferred += more.inferred;
            tiers.push(tier);
        }
        // Code that one part doesn't have may be another's.
        let owned: Vec<HashSet<PathBuf>> = tiers.iter().map(Tier::owned).collect();
        let packages: Vec<_> = tiers.iter().flat_map(|tier| tier.packages.iter().cloned()).collect();
        for (at, tier) in tiers.iter_mut().enumerate() {
            tier.elsewhere = owned.iter().enumerate().filter(|(i, _)| *i != at).flat_map(|(_, files)| files).cloned().collect();
            tier.packages.clone_from(&packages);
        }
        let mut tiers = tiers.into_iter();
        Ok(asked.parts.iter().map(|ways| tiers.by_ref().take(ways.len()).collect()).collect())
    }
}

/// The lints of [`TYPED`] and [`ADDED`] that a file may have a finding of. One that is only named in an `allow` may be among them.
fn wanted(files: &[InCrates<'_>]) -> Wanted {
    let may = |lint: Lint, file: &InCrates<'_>| {
        file.crates.iter().any(|of| {
            let above = of.views.iter().flat_map(|v| &v.above.attrs);
            let lists = crate::source::list_of(of.config, lint).is_none_or(|(_, list)| !list.is_empty());
            lists && (of.config.may_report(lint, above) || (of.config.on.has(lint) && names(file.text, lint)))
        })
    };
    let lints = TYPED.iter().chain(ADDED).copied().filter(|&lint| files.iter().any(|file| may(lint, file))).collect();
    let mut out = Wanted::new(lints, files.iter().flat_map(|file| &file.crates).map(|of| of.config));
    for file in files {
        out.add_renamed(file.text);
    }
    out
}

/// Whether `text` has the name of `lint`, one that it had before, or that of a group of it.
fn names(text: &str, lint: Lint) -> bool {
    let now = std::iter::once(lint.name()).chain(lint.groups().iter().copied());
    now.chain(crate::old_names::old_names(lint.name())).any(|name| text.contains(name))
}

/// The path of a `use` of one item: clippy says nothing of a `{ .. }` or a `*`.
pub(crate) fn one_item(of: &ast::Use) -> Option<ast::Path> {
    let tree = of.use_tree()?;
    let has_more = tree.use_tree_list().is_some() || tree.star_token().is_some();
    tree.path().filter(|_| !has_more)
}

/// Findings by their file, their start and end, their lint, their level and what they say, with what the types say of them.
type ByPlace = BTreeSet<(FileId, TextSize, TextSize, Lint, Level, Cow<'static, str>, Told)>;

/// What was suggested for each of those, without what the types say.
type Suggested = BTreeMap<(FileId, TextSize, TextSize, Lint, Level, Cow<'static, str>), Vec<Option<Suggestion>>>;

/// What the types of a workspace say, without its databases: those hold most of the memory.
struct Tier {
    answers: Answers,
    /// The files in the root, by their paths from it.
    files: HashMap<PathBuf, FileId>,
    /// Those outside of it that aren't std's, by their whole paths: a macro may be defined in one.
    outside: HashMap<FileId, PathBuf>,
    /// What is in the files of the root, in those that have a finding and in what is included.
    texts: HashMap<FileId, Arc<str>>,
    root: PathBuf,
    /// The crates in the root, by the directories of their packages.
    packages: Vec<(PathBuf, Arc<Options>)>,
    /// The files that crates of another part of the run have ([`Part`]).
    elsewhere: HashSet<PathBuf>,
}

/// The crates of a workspace that a run compiles.
enum Selected<'a> {
    /// All but those with these roots, by their paths from the workspace's: a run without flags of cargo's.
    AllBut(BTreeSet<&'a Path>),
    Part(&'a Part),
}

/// One build of a workspace, of which nothing was asked yet.
struct Loaded {
    db: RootDatabase,
    vfs: Vfs,
    /// See [`Tier::files`].
    files: HashMap<PathBuf, FileId>,
    crates: Vec<Crate>,
    run: Run,
}

impl Loaded {
    fn of(workspace: &load::Workspace, build: With, root: &Path, selected: &Selected<'_>) -> Result<Loaded, Error> {
        let (mut db, vfs) = workspace.database().map_err(Error::Load)?;
        let files = files_in(&vfs, root);
        let (crates, run) = match selected {
            Selected::AllBut(unbuilt) => {
                let ours = files.iter().filter(|(path, _)| !unbuilt.contains(path.as_path())).map(|(_, id)| *id);
                let ours: BTreeSet<FileId> = ours.collect();
                let is_ours = |k: &Crate| k.data(&db).origin.is_local() && ours.contains(&k.data(&db).root_file_id);
                (all_crates(&db).iter().copied().filter(is_ours).collect(), None)
            }
            Selected::Part(part) => {
                let (crates, run) = crates_of(&db, &vfs, part)?;
                for (krate, built) in &run {
                    builds::build_as(&mut db, *krate, built);
                }
                builds::take_test_from_others(&mut db, &run);
                (crates, Some(run))
            }
        };
        if build == With::NoTest {
            builds::take_test(&mut db, &run);
        }
        for &krate in &crates {
            as_clippy_builds(&mut db, krate);
        }
        Ok(Loaded { db, vfs, files, crates, run })
    }

    /// The crates that a build without `cfg(test)` may have more of.
    fn told_apart(&self) -> Vec<Crate> {
        hir::attach_db(&self.db, || builds::told_apart(&self.db, &self.crates, &self.run))
    }

    fn read(&self, crates: &[Crate], lints: &Wanted, threads: usize, limit: &Limit) -> Result<Answers, Error> {
        hir::attach_db(&self.db, || bodies::read(&self.db, crates, &self.run, lints, threads, limit)).map_err(Error::Load)
    }

    /// What is in the files of the root, in those that `answers` has a finding in and in what is included.
    fn texts(&self, answers: &Answers) -> HashMap<FileId, Arc<str>> {
        let made = answers.made.values().flatten().filter_map(|made| Some(made.at?.0));
        let all: HashSet<FileId> = self.files.values().copied().chain(made).chain(answers.included.keys().copied()).collect();
        all.into_iter().map(|file| (file, Arc::from(&**self.db.file_text(file).text(&self.db)))).collect()
    }
}

/// The crates to read of `part`, and how the run has each that it compiles.
fn crates_of(db: &RootDatabase, vfs: &Vfs, part: &Part) -> Result<(Vec<Crate>, HashMap<Crate, Built>), Error> {
    let (mut crates, mut run) = (Vec::new(), HashMap::new());
    let mut missing: BTreeSet<&(PathBuf, PathBuf)> = part.read.keys().collect();
    for krate in all_crates(db).iter().copied().filter(|k| k.data(db).origin.is_local()) {
        let root: Option<&Path> = vfs.file_path(krate.data(db).root_file_id).as_path().map(AsRef::as_ref);
        let Some((dir, root)) = dir_of(db, krate).zip(root) else { continue };
        let key = (dir, root.to_path_buf());
        let read = part.read.get(&key);
        if read.is_some() {
            crates.push(krate);
            missing.remove(&key);
        }
        if let Some(built) = read.or_else(|| part.others.get(&key)) {
            run.insert(krate, built.clone());
        }
    }
    match missing.first() {
        Some((_, root)) => Err(Error::Load(format!("cargo compiles {}, and rust-analyzer has no such crate", root.display()))),
        None => Ok((crates, run)),
    }
}

/// The directory of the package of `krate`.
fn dir_of(db: &RootDatabase, krate: Crate) -> Option<PathBuf> {
    krate.env(db).get("CARGO_MANIFEST_DIR").map(PathBuf::from)
}

impl Tier {
    fn read(root: &Path, linted: &[InCrates<'_>], lints: &Wanted, with: &Resources) -> Result<(Tier, Work), Error> {
        let start = Instant::now();
        let root = canonical(root)?;
        let workspace =
            load::workspace(&root, &load::Build { without: &[], tests: true, threads: with.threads, flags: None }).map_err(Error::Load)?;
        let load = start.elapsed();
        // Cargo doesn't build a target whose `required-features` are off.
        let unbuilt = linted.iter().filter(|f| !f.crates.is_empty() && f.crates.iter().flat_map(|c| &c.views).all(is_unbuilt));
        let unbuilt: BTreeSet<&Path> = unbuilt.map(|f| f.path).collect();
        let (tier, work) = Tier::of(&workspace, &root, &Selected::AllBut(unbuilt), lints, with)?;
        Ok((tier, Work { load: work.load + load, ..work }))
    }

    fn of(
        workspace: &load::Workspace,
        root: &Path,
        selected: &Selected<'_>,
        lints: &Wanted,
        with: &Resources,
    ) -> Result<(Tier, Work), Error> {
        let limit = Limit::new(with.max_memory);
        let start = Instant::now();
        let one = Loaded::of(workspace, With::Test, root, selected)?;
        if one.crates.is_empty() {
            return Err(Error::Load("the workspace has no crate in this directory".into()));
        }
        let mut load = start.elapsed();
        let start = Instant::now();
        let answers = one.read(&one.crates, lints, with.threads, &limit)?;
        let is_told_apart = !one.told_apart().is_empty();
        let (texts, outside) = (one.texts(&answers), files_outside(&one.db, &one.vfs, root));
        let options = |k: &Crate| Arc::new(Options::of(&one.db, *k, &one.run));
        let packages = one.crates.iter().filter_map(|k| Some((dir_of(&one.db, *k)?, options(k)))).collect();
        let Loaded { db, vfs, files, crates, .. } = one;
        // Before the other is made: two at a time take twice the memory.
        drop(db);
        let elsewhere = HashSet::new();
        let mut tier = Tier { answers, files, outside, texts, root: root.to_path_buf(), packages, elsewhere };
        let mut infer = start.elapsed();
        if is_told_apart {
            let start = Instant::now();
            let other = Loaded::of(workspace, With::NoTest, root, selected)?;
            load += start.elapsed();
            let start = Instant::now();
            let answers = other.read(&other.told_apart(), lints, with.threads, &limit)?;
            let texts = other.texts(&answers);
            tier.add(answers, texts, |file| vfs.file_id(other.vfs.file_path(file)).map(|(file, _)| file))?;
            infer += start.elapsed();
        }
        let work = Work { load, infer, crates: crates.len(), bodies: tier.answers.bodies, inferred: tier.answers.inferred };
        Ok((tier, work))
    }

    /// The files that a crate that was read has.
    fn owned(&self) -> HashSet<PathBuf> {
        self.files.iter().filter(|(_, id)| self.answers.owners.contains_key(id)).map(|(path, _)| path.clone()).collect()
    }

    /// Puts the `answers` of another database with these, and the `texts` of its files, for which `to` has the ones here.
    fn add(&mut self, answers: Answers, texts: HashMap<FileId, Arc<str>>, to: impl Fn(FileId) -> Option<FileId>) -> Result<(), Error> {
        let changed = || Error::Load("the files changed while they were checked".into());
        for (file, text) in texts {
            let file = to(file).ok_or_else(changed)?;
            if self.texts.insert(file, Arc::clone(&text)).is_some_and(|before| before != text) {
                return Err(changed());
            }
        }
        self.answers.add(answers.moved(to).ok_or_else(changed)?);
        Ok(())
    }

    /// The files that build scripts wrote and crates load, by an `include!` in one of `files` or in another of them, or by a `mod` there; each as
    /// crates have it. They are linted here alone: nothing else knows of them.
    fn written_by_scripts<'a>(&'a self, files: &[InCrates<'a>]) -> BTreeMap<&'a Path, (FileId, InCrates<'a>)> {
        let ids: HashMap<FileId, &Path> = self.files.iter().map(|(path, id)| (*id, path.as_path())).collect();
        let linted: HashMap<&Path, &InCrates<'a>> = files.iter().map(|file| (file.path, file)).collect();
        let path_of = |id: FileId| ids.get(&id).copied().or_else(|| self.outside.get(&id).map(PathBuf::as_path));
        let written = self.answers.included.keys().filter_map(|&id| {
            let path = path_of(id).filter(|path| !linted.contains_key(path))?;
            let crates = self.crates_that_load(id, &path_of, &linted, &mut Vec::new());
            let text = self.texts.get(&id).filter(|_| !crates.is_empty())?;
            Some((path, (id, InCrates { path, text, crates, under: Vec::new() })))
        });
        written.collect()
    }

    /// How crates have the file `id` that a build script wrote: none for another file, and for one that no file of the run loads.
    /// `within` are the files that this one is asked for.
    fn crates_that_load<'a>(
        &self,
        id: FileId,
        path_of: &impl Fn(FileId) -> Option<&'a Path>,
        linted: &HashMap<&Path, &InCrates<'a>>,
        within: &mut Vec<FileId>,
    ) -> Vec<Crates<'a>> {
        let Some(path) = path_of(id).filter(|_| !within.contains(&id)).map(|path| self.root.join(path)) else { return Vec::new() };
        within.push(id);
        let mut out = Vec::new();
        for (place, _) in self.answers.included.get(&id).into_iter().flatten() {
            if !place.out_dir.as_ref().is_some_and(|dir| path.starts_with(dir)) {
                continue;
            }
            let of_written;
            let crates = if let Some(by) = path_of(place.by).and_then(|by| linted.get(by)) {
                &by.crates
            } else {
                of_written = self.crates_that_load(place.by, path_of, linted, within);
                &of_written
            };
            out.extend(crates.iter().map(|of| {
                let views = of.views.iter().map(|view| view.included(&place.of_file, &place.around)).collect();
                Crates { config: of.config, views, seen: of.seen }
            }));
        }
        within.pop();
        out
    }

    /// Puts the answers of the types in `report`, in place of the syntax tier's.
    fn answer(&self, files: &[InCrates<'_>], lints: &Wanted, threads: usize, report: &mut Report) {
        let mut findings = std::mem::take(&mut report.findings);
        findings.retain(|(_, f)| !(lints.contains(&f.lint) && TYPED.contains(&f.lint)));
        if lints.contains(&Lint::DisallowedMethods) {
            report.maybe_disallowed.clear();
        }
        let written = self.written_by_scripts(files);
        let files: Vec<&InCrates<'_>> = files.iter().chain(written.values().map(|(_, file)| file)).collect();
        let shown: Vec<String> = files.iter().map(|f| f.path.to_string_lossy().into_owned()).collect();
        let answers = &self.answers;
        let id_of = |path: &Path| written.get(path).map(|(id, _)| id).or_else(|| self.files.get(path));
        let sites = |path: &Path| {
            let id = id_of(path);
            Sites {
                asked: id.and_then(|id| answers.sites.get(id)).map_or(&[], Vec::as_slice),
                made: id.and_then(|id| answers.made.get(id)).map_or(&[], Vec::as_slice),
                looked_at: id.and_then(|id| answers.looked_at.get(id)),
            }
        };
        // Sites are places in the text that rust-analyzer has. It is the same but for a byte order mark and
        // `\r\n`, unless the file changed.
        let read: HashMap<&Path, &str> = files.iter().filter_map(|f| Some((f.path, &**self.texts.get(id_of(f.path)?)?))).collect();
        let done = on_threads(&files, threads, |file| {
            let sites = sites(file.path);
            let is_asked = bodies::may_find(file.text, lints) || made::text_has_a_part(file.text, lints);
            if sites.asked.is_empty() && sites.made.is_empty() && !is_asked {
                return None;
            }
            let text = &file.text.strip_prefix('\u{feff}').unwrap_or(file.text).replace("\r\n", "\n");
            if read.get(file.path).is_some_and(|read| read != text) {
                return Some(Err("the file changed while it was checked"));
            }
            let year = file.crates.first().map_or(2024, |c| c.config.edition);
            // One that nests too deep has no answer: the syntax tier says so already.
            let (answer, too_deep) = nesting::watch(|| {
                let tree = nesting::tree_in(text, year)?;
                let mut typed = lint_typed(text, &tree, &file.crates, lints, &sites);
                if written.contains_key(file.path) {
                    // The syntax tier read all others.
                    let more = lint_syntax(text, &tree, &file.crates, &StdNames::default());
                    typed.findings.extend(more.into_iter().filter(|f| ADDED.contains(&f.lint) && lints.contains(&f.lint)));
                }
                let normal = Normal::of(file.text);
                typed.findings.iter_mut().filter_map(|f| f.suggestion.as_mut()).for_each(|s| normal.put_back(s));
                let unseen = std::mem::take(&mut typed.unseen).into_iter();
                let unseen: Vec<_> = unseen.map(|(lint, line, name)| (lint, line, Above::of(&name))).collect();
                Some((typed.findings, typed.made, typed.unknown, unseen))
            });
            answer.filter(|_| !too_deep).map(Ok)
        });
        let mut untyped: BTreeSet<(String, u32, String)> = BTreeSet::new();
        let mut made = ByPlace::new();
        for ((file, path), answer) in files.iter().zip(shown).zip(done) {
            let (found, in_macros, unknown, unseen) = match answer {
                None => continue,
                Some(Err(why)) => {
                    untyped.insert((path, 1, why.to_owned()));
                    continue;
                }
                Some(Ok(answer)) => answer,
            };
            findings.extend(found.into_iter().map(|f| (path.clone(), f)));
            // Each once, however many calls make it. Two that end apart are two.
            made.extend(
                in_macros
                    .into_iter()
                    .map(|((file, at), lint, level, message, told)| (file, at.start(), at.end(), lint, level, message, told)),
            );
            for (lint, line) in unknown {
                untyped.insert((path.clone(), line, format!("rust-analyzer has no type or no value for what `{}` is about", lint.name())));
            }
            for (lint, line, above) in unseen {
                if let Some(why) = self.why_unseen(file, written.get(file.path).map(|(id, _)| id), &above) {
                    untyped.insert((path.clone(), line, format!("{why}, so `{}` has no answer", lint.name())));
                }
            }
        }
        let mut paths: HashMap<FileId, &Path> = self.files.iter().map(|(path, id)| (*id, path.as_path())).collect();
        paths.extend(written.iter().map(|(path, (id, _))| (*id, *path)));
        findings.extend(self.in_macros(made, &paths, &findings, &files));
        // An edit of what a build script wrote is gone with the next build. The help stays.
        let written: HashSet<String> = written.keys().map(|path| path.to_string_lossy().into_owned()).collect();
        for (_, finding) in findings.iter_mut().filter(|(path, _)| written.contains(path)) {
            finding.suggestion = finding.suggestion.take().and_then(Suggestion::without_edits);
        }
        for (file, range, why) in &self.answers.gaps {
            // One in a file outside of the root is for that file's own workspace.
            if let Some(path) = paths.get(file) {
                let text = self.texts.get(file);
                let line = text.and_then(|text| text.get(..range.start().into())).map_or(1, |before| before.matches('\n').count() + 1);
                untyped.insert((path.to_string_lossy().into_owned(), u32::try_from(line).unwrap_or(u32::MAX), why.clone()));
            }
        }
        report.untyped = untyped.into_iter().map(|(path, line, why)| (path, format!("line {line}: {why}"))).collect();
        findings.sort_by(|(a, f), (b, g)| (Path::new(a), f.line, f.column).cmp(&(Path::new(b), g.line, g.column)));
        report.findings = findings;
    }

    /// The findings `made` in what macros make, but those that the syntax tier has in `known` and those in std.
    fn in_macros(
        &self,
        made: ByPlace,
        paths: &HashMap<FileId, &Path>,
        known: &[(String, Finding)],
        files: &[&InCrates<'_>],
    ) -> Vec<(String, Finding)> {
        let place = |path: &str, f: &Finding| (path.to_owned(), f.line, f.column, f.lint, f.level);
        let known: BTreeSet<_> = known.iter().filter(|(_, f)| ADDED.contains(&f.lint)).map(|(path, f)| place(path, f)).collect();
        let mut lines: HashMap<FileId, LineIndex> = HashMap::new();
        let mut trees: HashMap<FileId, Option<SourceFile>> = HashMap::new();
        let files: HashMap<&Path, &InCrates<'_>> = files.iter().map(|f| (f.path, *f)).collect();
        // What was told apart may suggest the same, or nothing: that is one finding.
        let mut said = Suggested::new();
        let mut out = Vec::new();
        for (file, start, end, lint, level, message, told) in made {
            let Some(path) = paths.get(&file).copied().or_else(|| self.outside.get(&file).map(PathBuf::as_path)) else { continue };
            let Some(text) = self.texts.get(&file) else { continue };
            let (line, column) = lines.entry(file).or_insert_with(|| LineIndex::new(text)).position(text, start);
            // An edit is only for a file of the run, and needs what is written there.
            let of_run = files.get(path).filter(|_| matches!(told, Told::Contains(_)));
            let config = of_run.and_then(|f| f.crates.first()).map(|c| c.config);
            let suggestion = match (&told, of_run, config) {
                (Told::Contains(_), Some(of), Some(config)) => {
                    let tree = trees.entry(file).or_insert_with(|| nesting::watch(|| nesting::tree_in(text, config.edition)).0);
                    let node = tree.as_ref().and_then(|tree| crate::source::node_at(tree, TextRange::new(start, end)));
                    let mut suggestion = node.and_then(|n| typed(lint, text, (&n, TextRange::new(start, end)), &message, &told, config));
                    if let Some(suggestion) = &mut suggestion {
                        Normal::of(of.text).put_back(suggestion);
                    }
                    suggestion
                }
                (Told::Help(help), ..) => Suggestion::said(vec![help.clone().into()]),
                _ => crate::suggest::always_of(lint),
            };
            let before = said.entry((file, start, end, lint, level, message.clone())).or_default();
            if before.contains(&suggestion) {
                continue;
            }
            before.push(suggestion.clone());
            let finding =
                (path.to_string_lossy().into_owned(), Finding { lint, level, line, column, message: message.into_owned(), suggestion });
            if !known.contains(&place(&finding.0, &finding.1)) {
                out.push(finding);
            }
        }
        out
    }

    /// Why the types have no answer for a call in `file` at `above`, or nothing when no build of this machine's target has it:
    /// clippy doesn't look there. `written`: the file, when a build script wrote it.
    fn why_unseen(&self, file: &InCrates<'_>, written: Option<&FileId>, above: &Above) -> Option<&'static str> {
        const NO_BODY: &str = "rust-analyzer has no body with this code";
        if let Some(id) = written {
            let mut owners = self.answers.included.get(id).into_iter().flatten();
            return (!above.in_macro && owners.any(|(_, k)| k.may_have(&above.cfgs).is_some())).then_some(NO_BODY);
        }
        if let Some(owners) = self.files.get(file.path).and_then(|id| self.answers.owners.get(id)) {
            // A macro may drop its arguments.
            return (!above.in_macro && owners.iter().any(|k| k.may_have(&above.cfgs).is_some())).then_some(NO_BODY);
        }
        // rust-analyzer has it as no module: a `cfg` on a `mod` leaves it out, or an `include!` has it.
        if file.crates.iter().flat_map(|c| &c.views).all(is_unbuilt) || file.under.is_empty() || self.elsewhere.contains(file.path) {
            return None;
        }
        let package = self.package_of(file.path);
        if package.is_empty() {
            return Some("no crate of the workspace that --types loads has this file");
        }
        let cfgs = file.under.iter().map(|cfgs| [parsed(cfgs), above.cfgs.clone()].concat());
        let ways: Vec<With> = cfgs.flat_map(|cfgs| package.iter().filter_map(move |k| k.may_have(&cfgs)).collect::<Vec<_>>()).collect();
        // Nothing says that the build without `cfg(test)` was read for this one.
        (ways.contains(&With::NoTest) || (ways.contains(&With::Test) && !above.in_macro)).then_some(NO_BODY)
    }

    /// The crates of the package whose directory is the nearest above `path`.
    fn package_of(&self, path: &Path) -> Vec<&Options> {
        let path = self.root.join(path);
        let dirs = || self.packages.iter().filter(|(dir, _)| path.starts_with(dir));
        let nearest = dirs().map(|(dir, _)| dir.components().count()).max();
        dirs().filter(|(dir, _)| Some(dir.components().count()) == nearest).map(|(_, options)| &**options).collect()
    }
}

/// The predicates `cfgs` as rust-analyzer has them.
fn parsed(cfgs: &[String]) -> Vec<CfgExpr> {
    let text = cfgs.iter().map(|cfg| format!("#[cfg({cfg})]\n")).chain(["fn f() {}\n".to_owned()]).collect::<String>();
    nesting::tree(&text).map_or_else(Vec::new, |tree| tree.syntax().children().flat_map(|n| cfgs_on(&n)).collect())
}

/// The `cfg`s among the attributes of `node`.
fn cfgs_on(node: &SyntaxNode) -> Vec<CfgExpr> {
    let Some(node) = ast::AnyHasAttrs::cast(node.clone()) else { return Vec::new() };
    let cfgs = ast::attrs_including_inner(&node).filter_map(|a| match a.meta()? {
        ast::Meta::CfgMeta(m) => Some(CfgExpr::parse_from_ast(m.cfg_predicate()?)),
        _ => None,
    });
    cfgs.collect()
}

/// Whether no build has the crate of `view`.
fn is_unbuilt(view: &View) -> bool {
    view.above.attrs.iter().filter_map(|a| predicate(a)).any(|cfg| cfg == NEVER)
}

/// What is around a call in its file.
struct Above {
    /// The `cfg`s.
    cfgs: Vec<CfgExpr>,
    /// It is in a macro's arguments.
    in_macro: bool,
}

impl Above {
    fn of(name: &SyntaxToken) -> Above {
        let around: Vec<SyntaxNode> = name.parent_ancestors().collect();
        let in_macro = around.iter().any(|n| n.kind() == SyntaxKind::TOKEN_TREE);
        Above { cfgs: around.iter().flat_map(cfgs_on).collect(), in_macro }
    }
}

fn flag(name: &str) -> CfgAtom {
    CfgAtom::Flag(hir::Symbol::intern(name))
}

/// Gives `krate` the `cfg`s that it has when clippy looks at it.
fn as_clippy_builds(db: &mut RootDatabase, krate: Crate) {
    let mut options = krate.cfg_options(db).clone();
    options.apply_diff(CfgDiff::new(vec![flag("clippy")], vec![flag("rust_analyzer")]));
    krate.set_cfg_options(db).to(options);
}

/// The Rust files in `root`, by their paths from it.
fn files_in(vfs: &Vfs, root: &Path) -> HashMap<PathBuf, FileId> {
    let files = vfs.iter().filter_map(|(id, path)| {
        let path: &Path = path.as_path()?.as_ref();
        Some((path.strip_prefix(root).ok()?.to_path_buf(), id))
    });
    files.collect()
}

/// The files that aren't in `root` nor std's, with their whole paths.
fn files_outside(db: &RootDatabase, vfs: &Vfs, root: &Path) -> HashMap<FileId, PathBuf> {
    let source_root = |file: FileId| db.file_source_root(file).source_root_id(db);
    let stds: BTreeSet<_> =
        all_crates(db).iter().map(|k| k.data(db)).filter(|k| k.origin.is_lang()).map(|k| source_root(k.root_file_id)).collect();
    let files = vfs.iter().filter(|(file, _)| !stds.contains(&source_root(*file)));
    let outside = files.filter_map(|(file, path)| {
        let path: &Path = path.as_path()?.as_ref();
        (!path.starts_with(root)).then(|| (file, path.to_path_buf()))
    });
    outside.collect()
}
