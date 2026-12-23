//! `nagz --types`: the lints of the syntax tier that types decide, answered with types, in a build with the `types` feature
//! (README, "Types").
//!
//! The rest of nagz runs first, as it does without the flag, and gives each file its levels, its `clippy.toml` and what its
//! crates hand down. Then rust-analyzer gives the type of what each call is on, and its answer takes the place of the syntax
//! tier's for the lints in [`TYPED`], at the same levels. Without one of them on, no workspace is loaded.
//!
//! - `load`: the workspace in rust-analyzer's database;
//! - `bodies`: which calls there are, and what their receivers are.
//!
//! What rust-analyzer can't answer is no clean answer: it is in [`Report::untyped`], and nagz exits with 4.

pub(crate) mod bodies;
pub(crate) mod load;

use crate::builds::NEVER;
use crate::cfg::holds;
use crate::modtree::View;
use crate::needed::Whole;
use crate::source::{Typed, lint_typed, predicate};
use crate::tree::{InCrates, lint_files, on_threads, with_crates};
use crate::{Cache, Config, Dir, Finding, Lint, Report, nesting};
use bodies::Answers;
use ra_ap_cfg::{CfgAtom, CfgDiff, CfgExpr, CfgOptions};
use ra_ap_hir as hir;
use ra_ap_ide_db::RootDatabase;
use ra_ap_ide_db::base_db::salsa::Setter;
use ra_ap_ide_db::base_db::{Crate, SourceDatabase, TargetKind, all_crates};
use ra_ap_syntax::{AstNode, SourceFile, SyntaxKind, SyntaxNode, SyntaxToken, TextSize, ast};
use ra_ap_vfs::{FileId, Vfs};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The lints that types answer.
pub const TYPED: &[Lint] = &[Lint::ExpectUsed, Lint::UnwrapUsed];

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

/// [`lint_tree`](crate::lint_tree) with the answers of types for the lints in [`TYPED`], and what those cost: nothing when
/// none of them is on.
///
/// # Errors
/// The workspace can't be loaded.
pub fn lint_tree_typed(root: &Path, base: &Config, cache: &mut Cache, threads: usize) -> Result<(Report, Option<Work>), Error> {
    let source = Dir::new(root);
    let mut report = lint_files(&source, base, cache, threads);
    let whole = Whole::with_conf_dir(&source, base.conf_dir.as_deref());
    let work = with_crates(&whole, base, threads, |files| {
        let lints = wanted(files);
        if lints.is_empty() {
            return Ok(None);
        }
        if !root.join("Cargo.toml").is_file() {
            // Cargo would go on to a workspace further up, and the answer would be about other code than what was asked for.
            return Err(Error::Argument(format!("{}: no Cargo.toml in it, which --types needs", root.display())));
        }
        if let Some(first) = report.too_deep.first() {
            // rust-analyzer has no limit of its own for it: it takes minutes, or the stack.
            return Err(Error::Load(format!("{first} nests too deep for rust-analyzer")));
        }
        let (tier, work) = Tier::read(root, files, &lints, threads)?;
        tier.answer(files, &lints, threads, &mut report);
        Ok(Some(work))
    })?;
    Ok((report, work))
}

/// The lints of [`TYPED`] that a file may have a finding of. One that is only named in an `allow` may be among them.
fn wanted(files: &[InCrates<'_>]) -> Vec<Lint> {
    let may = |lint: Lint, file: &InCrates<'_>| {
        file.crates.iter().any(|of| {
            let above = of.views.iter().flat_map(|v| &v.above.attrs);
            of.config.may_report(lint, above) || (of.config.on.has(lint) && names(file.text, lint))
        })
    };
    TYPED.iter().copied().filter(|&lint| files.iter().any(|file| may(lint, file))).collect()
}

/// Whether `text` has the name of `lint` or of a group of it.
fn names(text: &str, lint: Lint) -> bool {
    std::iter::once(lint.name()).chain(lint.groups().iter().copied()).any(|name| text.contains(name))
}

/// A workspace, and what its types say.
struct Tier {
    db: RootDatabase,
    answers: Answers,
    /// The files in the root, by their paths from it.
    files: HashMap<PathBuf, FileId>,
}

impl Tier {
    fn read(root: &Path, linted: &[InCrates<'_>], lints: &[Lint], threads: usize) -> Result<(Tier, Work), Error> {
        let start = Instant::now();
        let root = std::fs::canonicalize(root).map_err(|e| Error::Load(format!("{}: {e}", root.display())))?;
        let build = load::Build { without: &[], tests: true, threads };
        let (mut db, vfs) = load::database(&root, &build).map_err(Error::Load)?;
        let files = files_in(&vfs, &root);
        // Cargo doesn't build a target whose `required-features` are off.
        let unbuilt = linted.iter().filter(|f| !f.crates.is_empty() && f.crates.iter().flat_map(|c| &c.views).all(is_unbuilt));
        let unbuilt: BTreeSet<&Path> = unbuilt.map(|f| f.path).collect();
        let ours: BTreeSet<FileId> = files.iter().filter(|(path, _)| !unbuilt.contains(path.as_path())).map(|(_, id)| *id).collect();
        let is_ours = |k: &Crate| k.data(&db).origin.is_local() && ours.contains(&k.data(&db).root_file_id);
        let crates: Vec<Crate> = all_crates(&db).iter().copied().filter(is_ours).collect();
        if crates.is_empty() {
            return Err(Error::Load("the workspace has no crate in this directory".into()));
        }
        for &krate in &crates {
            as_clippy_builds(&mut db, krate);
        }
        let load = start.elapsed();
        let start = Instant::now();
        let answers = hir::attach_db(&db, || bodies::read(&db, &crates, lints, threads));
        let work = Work { load, infer: start.elapsed(), crates: crates.len(), bodies: answers.bodies, inferred: answers.inferred };
        Ok((Tier { db, answers, files }, work))
    }

    /// Puts the answers of the types in `report`, in place of the syntax tier's.
    fn answer(&self, files: &[InCrates<'_>], lints: &[Lint], threads: usize, report: &mut Report) {
        let (by_syntax, mut findings): (Vec<_>, Vec<_>) =
            std::mem::take(&mut report.findings).into_iter().partition(|(_, f)| lints.contains(&f.lint));
        let mut syntactic: BTreeMap<&str, Vec<&Finding>> = BTreeMap::new();
        for (path, f) in &by_syntax {
            syntactic.entry(path).or_default().push(f);
        }
        let shown: Vec<String> = files.iter().map(|f| f.path.to_string_lossy().into_owned()).collect();
        let (ids, by_file) = (&self.files, &self.answers.sites);
        let sites = |path: &Path| ids.get(path).and_then(|id| by_file.get(id));
        let none = Vec::new();
        // Sites are places in the text that rust-analyzer has. It is the same but for a byte order mark and
        // `\r\n`, unless the file changed.
        let read: HashMap<&Path, &str> =
            files.iter().filter_map(|f| Some((f.path, &**self.db.file_text(*ids.get(f.path)?).text(&self.db)))).collect();
        let done = on_threads(&files.iter().zip(&shown).collect::<Vec<_>>(), threads, |(file, shown)| {
            let (sites, others) = (sites(file.path).unwrap_or(&none), syntactic.get(shown.as_str()));
            if sites.is_empty() && others.is_none() {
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
                let typed = lint_typed(text, &tree, &file.crates, sites);
                let unseen = others.into_iter().flatten().filter(|f| !typed.seen.contains(&(f.lint, f.line, f.column)));
                let unseen: Vec<_> = unseen.map(|f| (f.lint, f.line, Above::of(text, &tree, f))).collect();
                Some((typed, unseen))
            });
            answer.filter(|_| !too_deep).map(Ok)
        });
        let mut untyped: BTreeSet<(String, u32, String)> = BTreeSet::new();
        for ((file, path), answer) in files.iter().zip(shown).zip(done) {
            let (Typed { findings: found, unknown, .. }, unseen) = match answer {
                None => continue,
                Some(Err(why)) => {
                    untyped.insert((path, 1, why.to_owned()));
                    continue;
                }
                Some(Ok(answer)) => answer,
            };
            findings.extend(found.into_iter().map(|f| (path.clone(), f)));
            for (lint, line) in unknown {
                untyped.insert((path.clone(), line, format!("rust-analyzer has no type for what `{}` is about", lint.name())));
            }
            for (lint, line, above) in unseen {
                if let Some(why) = self.why_unseen(file, &above) {
                    untyped.insert((path.clone(), line, format!("{why}, so `{}` has no answer", lint.name())));
                }
            }
        }
        let paths: HashMap<FileId, &PathBuf> = self.files.iter().map(|(path, id)| (*id, path)).collect();
        for (file, range, why) in &self.answers.gaps {
            // One in a file outside of the root is for that file's own workspace.
            if let Some(path) = paths.get(file) {
                let text = self.db.file_text(*file).text(&self.db);
                let line = text.get(..range.start().into()).map_or(1, |before| before.matches('\n').count() + 1);
                untyped.insert((path.to_string_lossy().into_owned(), u32::try_from(line).unwrap_or(u32::MAX), why.clone()));
            }
        }
        report.untyped = untyped.into_iter().map(|(path, line, why)| (path, format!("line {line}: {why}"))).collect();
        findings.sort_by(|(a, f), (b, g)| (Path::new(a), f.line, f.column).cmp(&(Path::new(b), g.line, g.column)));
        report.findings = findings;
    }

    /// Why the types have no answer for a call that the syntax tier reports in `file` at `above`, or nothing when no build of
    /// this machine's target has it: clippy doesn't look there.
    fn why_unseen(&self, file: &InCrates<'_>, above: &Above) -> Option<&'static str> {
        const WITHOUT_TEST: &str = "only a build without `cfg(test)` has this code, and --types looks at the one with it";
        let owners = self.files.get(file.path).and_then(|id| self.answers.owners.get(id));
        let Some(owners) = owners else {
            // No crate has the file: a `cfg` on a `mod` leaves it out.
            let only_without = |view: &View| {
                let mut cfgs = view.above.attrs.iter().filter_map(|a| predicate(a));
                let off_with = cfgs.clone().any(|cfg| holds(cfg, true) == Some(false));
                off_with && cfgs.all(|cfg| holds(cfg, false) != Some(false))
            };
            return file.crates.iter().flat_map(|c| &c.views).any(only_without).then_some(WITHOUT_TEST);
        };
        let has = |options: &CfgOptions| above.cfgs.iter().all(|cfg| options.check(cfg) != Some(false));
        if owners.iter().any(|k| has(k.cfg_options(&self.db))) {
            // A macro may drop its arguments.
            return (!above.in_macro).then_some("rust-analyzer has no code here");
        }
        let without_test = |k: &Crate| {
            let mut options = k.cfg_options(&self.db).clone();
            options.apply_diff(CfgDiff::new(Vec::new(), vec![flag("test")]));
            !matches!(k.data(&self.db).target_kind, TargetKind::Test | TargetKind::Bench) && has(&options)
        };
        owners.iter().any(without_test).then_some(WITHOUT_TEST)
    }
}

/// Whether no build has the crate of `view`.
fn is_unbuilt(view: &View) -> bool {
    view.above.attrs.iter().filter_map(|a| predicate(a)).any(|cfg| cfg == NEVER)
}

/// What is around a finding of the syntax tier in its file.
struct Above {
    /// The `cfg`s.
    cfgs: Vec<CfgExpr>,
    /// It is in a macro's arguments.
    in_macro: bool,
}

impl Above {
    fn of(text: &str, tree: &SourceFile, finding: &Finding) -> Above {
        let line: usize = text.split_inclusive('\n').take(finding.line.saturating_sub(1) as usize).map(str::len).sum();
        let column: usize = text[line..].chars().take(finding.column.saturating_sub(1) as usize).map(char::len_utf8).sum();
        let at = TextSize::try_from(line + column).unwrap_or_default();
        let token = tree.syntax().token_at_offset(at).right_biased();
        let around: Vec<SyntaxNode> = token.iter().flat_map(SyntaxToken::parent_ancestors).collect();
        let metas = around.iter().cloned().filter_map(ast::AnyHasAttrs::cast);
        let metas = metas.flat_map(|n| ast::attrs_including_inner(&n).filter_map(|a| a.meta()).collect::<Vec<_>>());
        let cfgs = metas.filter_map(|m| match m {
            ast::Meta::CfgMeta(m) => Some(CfgExpr::parse_from_ast(m.cfg_predicate()?)),
            _ => None,
        });
        Above { cfgs: cfgs.collect(), in_macro: around.iter().any(|n| n.kind() == SyntaxKind::TOKEN_TREE) }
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
