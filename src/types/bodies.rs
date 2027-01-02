//! What the types of a workspace say of its calls of `unwrap`, `expect` and their `_err` forms, of its comparisons of a string's
//! first or last `char`, and of its remainders, by the rules of clippy's `methods/unwrap_expect_used.rs`,
//! `methods/chars_cmp.rs`, `methods/chars_cmp_with_unwrap.rs` and `operators/modulo_one.rs` (1.100.0); and the walk over its
//! bodies, for the lints of `disallowed`, `manual_map` and `struct_pattern` too.
//!
//! Inference is the dear part, so a body gets there only when it may have something to find: its text has one of the names or
//! the shape of a finding, and then so has its lowered code, at a place that is written in a file and not made by a macro.
//!
//! One database answers for one build here and nothing is edited once something was asked (the build without `cfg(test)` has a database
//! of its own), so the solver cache of rust-analyzer that loses a dependency
//! (`spike/hir/README.md`, "rust-analyzer loses a dependency") changes no answer: that needs an edit.

use super::builds::{Options, Run};
use super::consts::{self, Consts, Int, No};
use super::disallowed::{self, DevOnly, Items, Paths, Wanted};
use super::included::{self, Place};
use super::made::{self, Made};
use super::memory::Limit;
use super::shapes::{has_cfg, may_have, shapes};
use super::spans::{Expansion, Spans, called_at, expression, has_parens, tokens};
use super::{
    awaits, bounds, calls, comparisons, constants, listed_macros, listed_types, manual_map, map_unwrap_or, results, stores, struct_pattern,
};
use crate::config::Aside;
use crate::modtree::attr_text;
use crate::syntax::{ENDS_WITH, MODULO_MINUS_ONE, MODULO_ONE, STARTS_WITH};
use crate::{Lint, source};
use ra_ap_hir as hir;
use ra_ap_hir_def::expr_store::{
    Body, ExprOrPatSource, ExpressionStore, ExpressionStoreDiagnostics, ExpressionStoreSourceMap, StoreVisitor, path::Path as HirPath,
};
use ra_ap_hir_def::hir::{ArithOp, BinaryOp, CmpOp, Expr, ExprId, Literal, PatId};
use ra_ap_hir_def::nameres::diagnostics::DefDiagnosticKind;
use ra_ap_hir_def::nameres::{DefMap, crate_def_map};
use ra_ap_hir_def::signatures::FunctionSignature;
use ra_ap_hir_def::{
    AdtId, AssocItemId, CallableDefId, DefWithBodyId, EnumId, ExpressionStoreOwnerId as Owner, GenericDefId, HasModule, Lookup,
    ModuleDefId, VariantId,
};
use ra_ap_hir_expand::{EditionedFileId, HirFileId, InFile, MacroCallKind};
use ra_ap_hir_ty::InferenceResult;

use ra_ap_hir_ty::method_resolution::CandidateId;
use ra_ap_hir_ty::next_solver::{Ty, TyKind};
use ra_ap_ide_db::RootDatabase;
use ra_ap_ide_db::base_db::{Crate, SourceDatabase};
use ra_ap_syntax::{AstNode, Edition, NodeOrToken, SyntaxKind, SyntaxNode, SyntaxToken, TextRange, TextSize, ast};
use ra_ap_vfs::FileId;
use std::cell::LazyCell;
use std::collections::{HashMap, HashSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// What the types make of a call, a comparison or a remainder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// A finding, with its message.
    Fires(&'static str),
    /// The receiver is something else, or its other side can't be, or the divisor is.
    Quiet,
    /// rust-analyzer has no type for the receiver, or no value for the divisor.
    Unknown,
}

/// One place that a lint looks at, written in a file: a call of one of the names, a comparison, a remainder, or what has the shape
/// of a finding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Site {
    pub(crate) lint: Lint,
    pub(crate) range: TextRange,
    /// What tells it from the others of its lint, and is found in a macro's arguments too: where a call ends, a remainder's `%`
    /// starts or the name `chars` of a comparison does.
    pub(crate) key: TextSize,
    pub(crate) verdict: Verdict,
    /// Clippy has the finding only where this is allowed.
    pub(crate) allowing: Option<Aside>,
    /// What has the levels, when that isn't what is at `range`: an `async` body has those of what it keeps, and what a proc macro put at a token
    /// of what it was given has those of the call.
    pub(crate) within: Option<TextRange>,
    /// It runs only when a constant is computed.
    pub(crate) constant: bool,
    /// The levels are those of the crate itself, whatever is around this.
    pub(crate) of_crate: bool,
    /// The attributes above it in the code that macros made of what is around it, outermost first, as [`attr_text`] gives them.
    pub(crate) attrs: Vec<String>,
    /// The configured paths that name what is here: of `disallowed_methods`, `disallowed_types` and `disallowed_macros`.
    pub(crate) paths: Paths,
    /// The minor version of Rust 1 that the crate's `msrv` has to allow, or 0, and one that it mustn't.
    pub(crate) since: u32,
    pub(crate) until: Option<u32>,
}

impl Site {
    /// One at the levels of what is there, for any `msrv`.
    pub(super) fn of(lint: Lint, range: TextRange, key: TextSize, verdict: Verdict) -> Site {
        Site {
            lint,
            range,
            key,
            verdict,
            allowing: None,
            within: None,
            constant: false,
            of_crate: false,
            attrs: Vec::new(),
            paths: Paths::default(),
            since: 0,
            until: None,
        }
    }
}

/// The names that the two lints look for, each with its lint and whether it takes the other side of a `Result`.
pub(crate) fn named(name: &str) -> Option<(Lint, bool)> {
    match name {
        "unwrap" => Some((Lint::UnwrapUsed, false)),
        "unwrap_err" => Some((Lint::UnwrapUsed, true)),
        "expect" => Some((Lint::ExpectUsed, false)),
        "expect_err" => Some((Lint::ExpectUsed, true)),
        _ => None,
    }
}

/// Whether `text` may lead to a site of one of `lints`: it has a name of its as a word, a `%` before what may be an expression, or
/// what [`may_have`] looks for, or includes a file.
pub(crate) fn may_find(text: &str, lints: &Wanted) -> bool {
    let word = |c: char| c == '_' || c.is_alphanumeric();
    let has = |name: &str| {
        text.match_indices(name).any(|(at, _)| {
            let rest = &text[at + name.len()..];
            let rest = rest.strip_prefix("_err").unwrap_or(rest);
            !text[..at].ends_with(word) && !rest.starts_with(word)
        })
    };
    (lints.contains(&Lint::UnwrapUsed) && has("unwrap"))
        || (lints.contains(&Lint::ExpectUsed) && has("expect"))
        || (lints.iter().any(|l| matches!(l, Lint::CharsLastCmp | Lint::CharsNextCmp)) && has("chars"))
        || (lints.contains(&Lint::ModuloOne) && has_remainder(text))
        || (lints.contains(&Lint::MapUnwrapOr) && map_unwrap_or::may_have(text))
        || lints.iter().any(|lint| may_have(text, *lint))
        || lints.is_named_in(text)
        || lints.renames_an_end_in(text)
        || text.contains("include!")
}

/// [`may_find`] for a macro call that can't be expanded. That leaves it without an answer, so what only might have a shape
/// isn't enough.
fn may_find_in(call: &SyntaxNode, lints: &Wanted) -> bool {
    let named = lints.only(|lint| !lint.needs_types());
    let within = call.descendants_with_tokens().filter_map(NodeOrToken::into_token);
    may_find(&call.text().to_string(), &named) || !shapes(call, lints).is_empty() || made::may_matter(within, lints)
}

/// Whether `text` has a `%` that may be a remainder's: not one at the end of a string, before a mark or in a `%=`.
fn has_remainder(text: &str) -> bool {
    text.split('%').skip(1).any(|rest| {
        let next = rest.trim_start().chars().next();
        next.is_some_and(|c| c == '_' || c.is_alphanumeric() || "({[<-!*&:/$".contains(c))
    })
}

/// What one body gives.
#[derive(Default)]
pub(super) struct Found {
    pub(super) sites: Vec<(FileId, Site)>,
    pub(super) made: Vec<(FileId, Made)>,
    looked_at: Vec<(FileId, TextSize)>,
    /// What couldn't be read of it: where, and why.
    gaps: Vec<(FileId, TextRange, String)>,
    nested: Vec<Owner>,
    /// What it includes.
    included: Vec<(FileId, Place)>,
    pub(super) inferred: bool,
}

impl Found {
    /// Adds `more`, and gives what macros make of it.
    fn add_values(&mut self, more: constants::Found) -> Vec<made::Seen> {
        self.sites.extend(more.sites);
        self.looked_at.extend(more.looked_at);
        self.inferred |= more.inferred;
        more.seen
    }

    fn add_awaits(&mut self, more: awaits::Found) {
        self.sites.extend(more.sites);
        self.made.extend(more.made);
        self.looked_at.extend(more.looked_at);
        self.inferred |= more.inferred;
    }
}

/// What all of them give.
#[derive(Default)]
pub(crate) struct Answers {
    pub(crate) sites: HashMap<FileId, Vec<Site>>,
    /// What macros make, by the file of the call.
    pub(crate) made: HashMap<FileId, Vec<Made>>,
    /// The numbers and names in macros' arguments that the lints of [`made::ADDED`] looked at.
    pub(crate) looked_at: HashMap<FileId, HashSet<TextSize>>,
    pub(crate) gaps: Vec<(FileId, TextRange, String)>,
    /// The `cfg`s of the crates that have each file as a module.
    pub(crate) owners: HashMap<FileId, Vec<Arc<Options>>>,
    /// Where each file that an `include!`, or a `mod` of a crate with a build script, loads is loaded, with the `cfg`s of the crate.
    pub(crate) included: HashMap<FileId, Vec<(Place, Arc<Options>)>>,
    pub(crate) bodies: usize,
    pub(crate) inferred: usize,
}

impl Answers {
    /// These, of the files that `to` has for them. None when it has none for one.
    pub(super) fn moved(self, to: impl Fn(FileId) -> Option<FileId>) -> Option<Answers> {
        fn keys<T>(all: HashMap<FileId, T>, to: &impl Fn(FileId) -> Option<FileId>) -> Option<HashMap<FileId, T>> {
            all.into_iter().map(|(file, of)| Some((to(file)?, of))).collect()
        }
        let mut made = keys(self.made, &to)?;
        for one in made.values_mut().flatten() {
            if let Some((file, _)) = &mut one.at {
                *file = to(*file)?;
            }
        }
        let mut included = keys(self.included, &to)?;
        for (place, _) in included.values_mut().flatten() {
            place.by = to(place.by)?;
        }
        Some(Answers {
            included,
            sites: keys(self.sites, &to)?,
            made,
            looked_at: keys(self.looked_at, &to)?,
            gaps: self.gaps.into_iter().map(|(file, range, why)| Some((to(file)?, range, why))).collect::<Option<_>>()?,
            owners: keys(self.owners, &to)?,
            ..self
        })
    }

    /// Puts what one body gives with these, and gives the items in it that have code of their own.
    fn take(&mut self, found: Found, options: &Arc<Options>) -> Vec<Owner> {
        self.include(found.included, options);
        self.inferred += usize::from(found.inferred);
        self.gaps.extend(found.gaps);
        for (file, at) in found.looked_at {
            self.looked_at.entry(file).or_default().insert(at);
        }
        for (file, made) in found.made {
            let all = self.made.entry(file).or_default();
            if !all.contains(&made) {
                all.push(made);
            }
        }
        for (file, site) in found.sites {
            let sites = self.sites.entry(file).or_default();
            // A file that two crates have gives each site twice.
            if !sites.contains(&site) {
                sites.push(site);
            }
        }
        found.nested
    }

    /// Puts what a crate with these `options` includes with these.
    fn include(&mut self, included: Vec<(FileId, Place)>, options: &Arc<Options>) {
        for (file, place) in included {
            let places = self.included.entry(file).or_default();
            if !places.iter().any(|(known, of)| *known == place && Arc::ptr_eq(of, options)) {
                places.push((place, Arc::clone(options)));
            }
        }
    }

    /// Puts `more`, of another build of the same crates, with these.
    pub(super) fn add(&mut self, more: Answers) {
        fn join<T: PartialEq>(to: &mut HashMap<FileId, Vec<T>>, from: HashMap<FileId, Vec<T>>) {
            for (file, all) in from {
                let known = to.entry(file).or_default();
                for one in all {
                    if !known.contains(&one) {
                        known.push(one);
                    }
                }
            }
        }
        join(&mut self.sites, more.sites);
        join(&mut self.made, more.made);
        join(&mut self.owners, more.owners);
        join(&mut self.included, more.included);
        for (file, all) in more.looked_at {
            self.looked_at.entry(file).or_default().extend(all);
        }
        self.gaps.extend(more.gaps);
        self.bodies += more.bodies;
        self.inferred += more.inferred;
    }
}

/// Reads every body of `crates` for `lints`, on `threads` threads. The error is that `limit` has no room for it.
pub(super) fn read(
    db: &RootDatabase,
    crates: &[Crate],
    (run, dev_only): (&Run, &DevOnly),
    lints: &Wanted,
    threads: usize,
    limit: &Limit,
) -> Result<Answers, String> {
    let mut out = Answers::default();
    let mut todo = Vec::new();
    let mut lints = lints.clone();
    let items = Items::of(db, crates, dev_only, &mut lints);
    let lints = &lints;
    // A macro of one crate may be called in another.
    let writes = disallowed::is_named_by_others(db, crates, lints)
        || each(db, crates, threads, limit, |db, krate| macros_may_write(db, *krate, lints))?.into_iter().any(|w| w.unwrap_or(true));
    let options: HashMap<Crate, Arc<Options>> = crates.iter().map(|k| (*k, Arc::new(Options::of(db, *k, run)))).collect();
    for (krate, list) in crates.iter().zip(each(db, crates, threads, limit, |db, krate| list_crate(db, *krate, lints, writes))?) {
        match list {
            Ok(List { files, defs, bodies, gaps, included }) => {
                for file in files {
                    out.owners.entry(file).or_default().push(Arc::clone(&options[krate]));
                }
                out.include(included, &options[krate]);
                out.bodies += bodies;
                out.gaps.extend(gaps);
                todo.extend(defs);
            }
            Err(why) => {
                let why = format!("rust-analyzer panicked on the crate: {why}");
                out.gaps.push((krate.data(db).root_file_id, TextRange::default(), why));
            }
        }
    }
    let spans = Spans::default();
    let uses = |db: &RootDatabase, krate: &Crate| {
        let mut found = Found::default();
        listed_types::uses(db, crate_def_map(db, *krate), &items, lints, &spans, &mut found);
        listed_macros::of_items(db, crate_def_map(db, *krate), &items, lints, &spans, &mut found);
        found
    };
    for (krate, found) in crates.iter().zip(each(db, crates, threads, limit, uses)?) {
        match found {
            Ok(found) => {
                out.take(found, &options[krate]);
            }
            Err(why) => {
                let why = format!("rust-analyzer panicked on the `use`s and macros of the crate: {why}");
                out.gaps.push((krate.data(db).root_file_id, TextRange::default(), why));
            }
        }
    }
    while !todo.is_empty() {
        let mut nested = Vec::new();
        for (def, found) in todo.iter().zip(each(db, &todo, threads, limit, |db, def| body(db, *def, lints, &items, &spans))?) {
            match found {
                Ok(found) => nested.extend(out.take(found, &options[&def.krate(db)])),
                Err(why) => {
                    let root = def.krate(db).data(db).root_file_id;
                    let (file, range) = catch_unwind(AssertUnwindSafe(|| written(db, *def))).unwrap_or((root, TextRange::default()));
                    out.gaps.push((file, range, format!("rust-analyzer panicked on this body: {why}")));
                }
            }
        }
        todo = nested;
    }
    Ok(out)
}

/// `work` on each of `items`, on `threads` threads that each have a handle on the database; in the items' order. The error of an
/// item is the first line of a panic's message, and that of all of them that `limit` has no room for the rest.
fn each<T: Sync, R: Send>(
    db: &RootDatabase,
    items: &[T],
    threads: usize,
    limit: &Limit,
    work: impl Fn(&RootDatabase, &T) -> R + Sync,
) -> Result<Vec<Result<R, String>>, String> {
    /// Neighbors share the parse of their file.
    const RUN: usize = 8;
    /// Inference recurses deeply.
    const STACK: usize = 64 << 20;
    let next = AtomicUsize::new(0);
    let one = |db: RootDatabase| {
        let mut mine = Vec::new();
        hir::attach_db(&db, || {
            loop {
                let start = next.fetch_add(RUN, Ordering::Relaxed);
                let run = items.iter().enumerate().skip(start).take(RUN);
                if run.len() == 0 || limit.has_room().is_err() {
                    break;
                }
                mine.extend(run.map(|(i, item)| (i, catch_unwind(AssertUnwindSafe(|| work(&db, item))).map_err(|why| said(&*why)))));
            }
        });
        mine
    };
    let mut done: Vec<(usize, Result<R, String>)> = std::thread::scope(|scope| {
        let start = |_| {
            let db = db.clone();
            std::thread::Builder::new().stack_size(STACK).spawn_scoped(scope, || one(db)).expect("a thread")
        };
        let workers: Vec<_> = (0..threads.max(1)).map(start).collect();
        workers.into_iter().flat_map(|w| w.join().unwrap_or_else(|e| std::panic::resume_unwind(e))).collect()
    });
    // What the last items took too: a thread that stopped left some out.
    limit.look()?;
    done.sort_by_key(|(i, _)| *i);
    Ok(done.into_iter().map(|(_, r)| r).collect())
}

fn said(why: &(dyn std::any::Any + Send)) -> String {
    let text = why.downcast_ref::<String>().map(String::as_str).or_else(|| why.downcast_ref::<&str>().copied());
    text.and_then(|t| t.lines().next()).unwrap_or("no message").to_owned()
}

/// The files and the bodies of one crate.
struct List {
    files: Vec<FileId>,
    /// Those that may have something to find.
    defs: Vec<Owner>,
    /// How many there are.
    bodies: usize,
    gaps: Vec<(FileId, TextRange, String)>,
    /// What its items include.
    included: Vec<(FileId, Place)>,
}

/// The files of the modules of `map`.
fn files_of_modules(db: &RootDatabase, map: &DefMap) -> HashSet<EditionedFileId> {
    map.modules().map(|(_, m)| m.definition_source(db).file_id.original_file(db)).collect()
}

/// The files with the items of `map`: those of its modules, and what they include.
pub(super) fn files_of(db: &RootDatabase, map: &DefMap) -> HashSet<EditionedFileId> {
    files_of_modules(db, map).into_iter().chain(included::files(db, map)).collect()
}

/// Whether `krate` defines a macro that may write something of `lints`.
fn macros_may_write(db: &RootDatabase, krate: Crate, lints: &Wanted) -> bool {
    let is_definition = |n: &SyntaxNode| matches!(n.kind(), SyntaxKind::MACRO_RULES | SyntaxKind::MACRO_DEF);
    files_of(db, crate_def_map(db, krate)).into_iter().any(|file| {
        let root = HirFileId::from(file).parse_or_expand(db);
        let text = root.text();
        // Most files define none.
        text.to_string().contains("macro")
            && root.descendants().filter(is_definition).any(|n| {
                made::may_write(&n, lints) || {
                    let text = n.text().to_string();
                    lints.is_named_in(&text) || lints.renames_an_end_in(&text) || text.contains("include!")
                }
            })
    })
}

/// Whether `code`, in `file`, may have something to find: by its text, or by a macro that it calls when one
/// of the workspace `writes` something.
fn may_make(file: HirFileId, code: &SyntaxNode, lints: &Wanted, writes: bool) -> bool {
    let text = code.text().to_string();
    let calls = made::calls_a_macro(&text);
    may_find(&text, lints) || (calls && writes) || ((file.is_macro() || calls) && made::has_a_part(code, lints))
}

fn list_crate(db: &RootDatabase, krate: Crate, lints: &Wanted, writes: bool) -> List {
    let map = crate_def_map(db, krate);
    let files = files_of_modules(db, map).into_iter().map(|file| file.file_id(db)).collect();
    let mut included = included::modules(db, krate, map);
    included.extend(included::places(db, included::macro_calls(db, map)));
    let gaps = unexpanded(db, map, lints);
    let mut defs = Vec::new();
    bodies_of(db, map, &mut defs);
    let bodies = defs.iter().filter(|def| matches!(def, Owner::Body(_))).count();
    let mut known: HashMap<HirFileId, bool> = HashMap::new();
    defs.retain(|&def| {
        let (file, range) = place(db, def);
        let root = || file.parse_or_expand(db);
        *known.entry(file).or_insert_with(|| may_make(file, &root(), lints, writes))
            && match root().covering_element(range) {
                NodeOrToken::Node(item) => may_make(file, &item, lints, writes),
                // No item is one token.
                NodeOrToken::Token(_) => true,
            }
    });
    List { files, defs, bodies, gaps, included }
}

/// The macro calls among the items of `map` that rust-analyzer can't expand and that may have a call to find.
fn unexpanded(db: &RootDatabase, map: &DefMap, lints: &Wanted) -> Vec<(FileId, TextRange, String)> {
    let calls = map.diagnostics().iter().filter_map(|d| match &d.kind {
        DefDiagnosticKind::UnresolvedMacroCall { ast, path } => {
            Some((ast.file_id(), InFile::new(ast.file_id(), ast.erased_ast_id()).to_range(db), path))
        }
        DefDiagnosticKind::MacroError { ast, path, .. } => Some((ast.file_id, ast.to_range(db), path)),
        _ => None,
    });
    let calls = calls.filter(|(file, range, _)| match file.parse_or_expand(db).covering_element(*range) {
        NodeOrToken::Node(call) => may_find_in(&call, lints),
        NodeOrToken::Token(token) => may_find(token.text(), lints),
    });
    calls
        .map(|(file, range, path)| {
            let (file, range) = in_file(db, file, range);
            (file, range, format!("rust-analyzer can't expand the macro `{}`", path.display(db, Edition::CURRENT)))
        })
        .collect()
}

/// Where `range` of `file` is written: of what a macro made, the outermost call.
pub(super) fn in_file(db: &RootDatabase, file: HirFileId, range: TextRange) -> (FileId, TextRange) {
    let at = InFile::new(file, range).original_node_file_range_rooted(db);
    let at = (at.file_id.file_id(db), at.range);
    // What a proc macro put at its call.
    if called_at(db, file, at).is_some() { outermost(db, file).unwrap_or(at) } else { at }
}

/// What has the levels of all that macros made in `file`, where it is written: the outermost call, the item that an attribute is on, or what is
/// around the type that a `derive` is on. None for a file that no macro made.
fn outermost(db: &RootDatabase, file: HirFileId) -> Option<(FileId, TextRange)> {
    let calls = std::iter::successors(file.macro_file(), |call| call.loc(db).kind.file_id().macro_file());
    let call = calls.last()?.loc(db);
    let range = match &call.kind {
        MacroCallKind::FnLike { ast_id, .. } => ast_id.to_node(db).syntax().text_range(),
        MacroCallKind::Attr { ast_id, .. } => ast_id.to_node(db).syntax().text_range(),
        MacroCallKind::Derive { ast_id, .. } => ast_id.to_node(db).syntax().parent()?.text_range(),
    };
    Some((call.kind.file_id().original_file(db).file_id(db), range))
}

/// What has the levels of `node`, which rustc has at `range` of `file`, when a proc macro only says that it is there: the text there is
/// something else's, and what is around that isn't around this. None for what is written there.
pub(super) fn within(db: &RootDatabase, node: &InFile<SyntaxNode>, file: FileId, range: TextRange) -> Option<TextRange> {
    let call = node.file_id.macro_file()?;
    if (Expansion { db, spans: &Spans::default(), call }).is_there(&node.value, (file, range)) {
        return None;
    }
    outermost(db, node.file_id).filter(|(of, _)| *of == file).map(|(_, range)| range)
}

/// Whether it can't be told if rustc has `node`, which has [`within`], in a definition.
pub(super) fn may_be_a_definition_s(db: &RootDatabase, spans: &Spans, node: &InFile<SyntaxNode>) -> bool {
    let Some(call) = node.file_id.macro_file() else { return false };
    let by = Expansion { db, spans, call };
    let ends = [tokens(&node.value).next(), tokens(&node.value).last()];
    ends.iter().flatten().any(|end| by.writer(end).is_none() && by.may_be_a_group_s(end))
}

/// What has the levels of what is at `range` of `file`, where it is written: [`in_file`], but for what a `derive` made what is around the type, as
/// its items are beside that.
pub(super) fn leveled(db: &RootDatabase, file: HirFileId, range: TextRange) -> (FileId, TextRange) {
    let mut calls = std::iter::successors(file.macro_file(), |call| call.loc(db).kind.file_id().macro_file());
    let beside = calls.find_map(|call| match &call.loc(db).kind {
        MacroCallKind::Derive { ast_id, .. } => Some(InFile::new(ast_id.file_id, ast_id.to_node(db).syntax().parent()?)),
        _ => None,
    });
    match beside {
        Some(around) => in_file(db, around.file_id, around.value.text_range()),
        None => in_file(db, file, range),
    }
}

/// The item that has the code of `def`, where rust-analyzer has it.
pub(super) fn place(db: &RootDatabase, def: Owner) -> (HirFileId, TextRange) {
    macro_rules! of {
        ($id:expr) => {{
            let id = $id.lookup(db).id;
            (id.file_id, id.to_range(db))
        }};
    }
    match def {
        Owner::Body(DefWithBodyId::FunctionId(f)) | Owner::Signature(GenericDefId::FunctionId(f)) => of!(f),
        Owner::Body(DefWithBodyId::ConstId(c)) | Owner::Signature(GenericDefId::ConstId(c)) => of!(c),
        Owner::Body(DefWithBodyId::StaticId(s)) | Owner::Signature(GenericDefId::StaticId(s)) => of!(s),
        Owner::Body(DefWithBodyId::VariantId(v)) | Owner::VariantFields(VariantId::EnumVariantId(v)) => of!(v),
        Owner::Signature(GenericDefId::AdtId(AdtId::StructId(s))) | Owner::VariantFields(VariantId::StructId(s)) => of!(s),
        Owner::Signature(GenericDefId::AdtId(AdtId::UnionId(u))) | Owner::VariantFields(VariantId::UnionId(u)) => of!(u),
        Owner::Signature(GenericDefId::AdtId(AdtId::EnumId(e))) => of!(e),
        Owner::Signature(GenericDefId::ImplId(i)) => of!(i),
        Owner::Signature(GenericDefId::TraitId(t)) => of!(t),
        Owner::Signature(GenericDefId::TypeAliasId(t)) => of!(t),
    }
}

/// The syntax of that item, which a macro may have made.
pub(super) fn item_of(db: &RootDatabase, def: Owner) -> Option<InFile<SyntaxNode>> {
    let (file, range) = place(db, def);
    file.parse_or_expand(db).covering_element(range).into_node().map(|node| InFile::new(file, node))
}

pub(super) fn written(db: &RootDatabase, def: Owner) -> (FileId, TextRange) {
    let (file, range) = place(db, def);
    in_file(db, file, range)
}

/// What has code in the modules of a crate, or in those of a block: the bodies, and the types of each item's head and fields.
pub(super) fn bodies_of(db: &RootDatabase, map: &DefMap, out: &mut Vec<Owner>) {
    // The head of an item, and its body when it has one.
    let both = |head: GenericDefId, body: DefWithBodyId| [Owner::Signature(head), Owner::Body(body)];
    let assoc = |item: &AssocItemId, out: &mut Vec<Owner>| match *item {
        AssocItemId::FunctionId(f) => out.extend(both(f.into(), f.into())),
        AssocItemId::ConstId(c) => out.extend(both(c.into(), c.into())),
        AssocItemId::TypeAliasId(t) => out.push(Owner::Signature(t.into())),
    };
    for (_, module) in map.modules() {
        for item in module.scope.declarations() {
            match item {
                ModuleDefId::FunctionId(f) => out.extend(both(f.into(), f.into())),
                ModuleDefId::ConstId(c) => out.extend(both(c.into(), c.into())),
                ModuleDefId::StaticId(s) => out.extend(both(s.into(), s.into())),
                ModuleDefId::TypeAliasId(t) => out.push(Owner::Signature(t.into())),
                ModuleDefId::AdtId(of) => {
                    out.push(Owner::Signature(of.into()));
                    match of {
                        AdtId::StructId(s) => out.push(Owner::VariantFields(s.into())),
                        AdtId::UnionId(u) => out.push(Owner::VariantFields(u.into())),
                        AdtId::EnumId(e) => {
                            let variants = e.enum_variants(db).variants.values();
                            out.extend(variants.flat_map(|(v, _)| [Owner::VariantFields((*v).into()), Owner::Body((*v).into())]));
                        }
                    }
                }
                ModuleDefId::TraitId(t) => {
                    out.push(Owner::Signature(t.into()));
                    t.trait_items(db).items.iter().for_each(|(_, i)| assoc(i, out));
                }
                _ => {}
            }
        }
        out.extend(module.scope.unnamed_consts().flat_map(|c| both(c.into(), c.into())));
        for i in module.scope.impls() {
            out.push(Owner::Signature(i.into()));
            i.impl_items(db).items.iter().for_each(|(_, i)| assoc(i, out));
        }
    }
}

/// The macro calls in a body that rust-analyzer can't expand and that may have something to find.
fn unexpanded_in(db: &RootDatabase, map: &ExpressionStoreSourceMap, lints: &Wanted) -> Vec<(FileId, TextRange, String)> {
    let failed = map.expansions().filter(|(call, id)| {
        let node = || call.map(|ptr| ptr.to_node(&call.file_id.parse_or_expand(db)));
        id.parse_macro_expansion(db).err.is_some() && may_find_in(node().value.syntax(), lints)
    });
    // Nothing else says that the arguments of a macro that isn't known have a type.
    let unknown = map.diagnostics().iter().filter_map(|d| match d {
        ExpressionStoreDiagnostics::UnresolvedMacroCall { node, .. } => Some(node),
        _ => None,
    });
    let unknown = unknown.filter(|call| {
        let node = call.value.to_node(&call.file_id.parse_or_expand(db));
        let name = node.path().and_then(|path| path.segment()?.name_ref());
        lints.is_type_named_in(&node.syntax().text().to_string())
            || name.is_some_and(|name| lints.is_a_macro_s(name.text().trim_start_matches("r#")))
    });
    let gap = |(file, range): (FileId, TextRange)| (file, range, "rust-analyzer can't expand this macro call".to_owned());
    failed.map(|(call, _)| call).chain(unknown).map(|call| gap(in_file(db, call.file_id, call.value.text_range()))).collect()
}

/// Puts what `of` calls and names of the lists that ask for no expression in `out`.
fn listed(of: &made::Of<'_>, items: &Items, lints: &Wanted, out: &mut Found) {
    listed_types::read(of, items, lints, out);
    listed_macros::read(of, items, lints, out);
}

/// Reads one body, or the constants in the types of one item.
fn body(db: &RootDatabase, def: Owner, lints: &Wanted, items: &Items, spans: &Spans) -> Found {
    let (body, map) = ExpressionStore::with_source_map(db, def);
    let mut out = Found::default();
    let of = made::Of { db, def, body, map, spans };
    listed(&of, items, lints, &mut out);
    out.gaps.extend(unexpanded_in(db, map, lints));
    out.included.extend(included::places(db, map.expansions().map(|(_, call)| *call)));
    // Most types have no constant.
    if body.expr_roots().next().is_none() {
        return out;
    }
    for (_, scope) in body.blocks(db) {
        bodies_of(db, scope, &mut out.nested);
        listed_types::uses(db, scope, items, lints, spans, &mut out);
        out.gaps.extend(unexpanded(db, scope, lints));
        out.included.extend(included::places(db, included::macro_calls(db, scope)));
    }
    let (mut seen, looked_at) = of.read(lints);
    out.looked_at = looked_at;
    for values in [constants::read(&of, lints), bounds::read(&of, lints), comparisons::read(&of, lints), results::read(&of, lints)] {
        seen.extend(out.add_values(values));
    }
    disallowed::read(&of, items, lints, &mut out);
    out.add_awaits(awaits::read(&of, lints));
    let mut asked = Vec::new();
    for (id, expr) in body.exprs() {
        let Some((lint, ask)) = ask(body, expr).filter(|(lint, _)| lints.contains(lint)) else { continue };
        // One that lowering made up has no syntax. Clippy looks at no call and no comparison that a macro's definition makes; it
        // looks at such a remainder.
        let written = written_at(db, map, id);
        if let Ask::Remainder { right } = ask
            && of.is_of_a_definition(id, written.is_some())
        {
            seen.extend(made::remainder(&of, id, right));
            if let Some((node, file, range)) = written {
                out.looked_at.extend(key(db, map, &ask, &node, range).map(|key| (file, key)));
            }
            continue;
        }
        let Some((node, file, range)) = written else { continue };
        let Some(key) = key(db, map, &ask, &node, range) else { continue };
        let range = with_parens(db, spans, &node, file, range);
        let within = within(db, &node, file, range);
        let is_told = within.is_none() || !may_be_a_definition_s(db, spans, &node);
        asked.push(Asked { id, lint, ask, file, range, within, is_told, key, attrs: attrs(db, node) });
    }
    if lints.contains(&Lint::UnneededStructPattern) {
        bare_patterns(db, def, (body, map), &mut out);
    }
    let maps = if lints.contains(&Lint::ManualMap) { maps_by_hand(db, def, (body, map), &mut out) } else { Vec::new() };
    // Those in a constant are left out, and a type has nothing else.
    if let (Owner::Body(def), false) = (def, maps.is_empty()) {
        out.inferred = true;
        let reader = manual_map::Reader::new(db, def, Body::of(db, def), InferenceResult::of(db, def));
        let written = |id: Result<ExprId, PatId>| {
            let at = id.map_or_else(|pat| map.pat_syntax(pat), |expr| map.expr_syntax(expr));
            at.ok().and_then(|at| place_of(db, at)).is_some()
        };
        for (candidate, file, mut site) in maps {
            (site.verdict, site.allowing) = reader.verdict(&candidate, &written);
            out.sites.push((file, site));
        }
    }
    if let (Owner::Body(def), true) = (def, lints.contains(&Lint::MapUnwrapOr)) {
        maps_unwrapped(db, def, (body, map), spans, &mut out);
    }
    if asked.is_empty() && seen.is_empty() {
        return out;
    }
    let runs = outside_constants(stores::function(def).is_none(), def, body);
    // Clippy's `is_inside_const_context` has a `const fn` too.
    let runs_after = LazyCell::new(|| outside_constants(stores::is_const(db, def), def, body));
    let asks_for_both = |lint: Lint| matches!(lint, bounds::LINT | Lint::ManualRangeContains);
    for one in seen {
        let is_constant = |expr| !(if asks_for_both(one.lint) { &*runs_after } else { &runs }).contains(&expr);
        let constant = one.expr.is_some_and(is_constant);
        out.made.push(leveled_made(db, spans, one, constant));
    }
    // A remainder by a literal has its answer without types, and one by what can't be a constant.
    for Asked { id, lint, ask, file, range, within, is_told, key, attrs } in asked {
        let infer = if ask.needs_types(body) { stores::infer(db, def, body, id) } else { None };
        out.inferred |= infer.is_some();
        let verdict = match ask {
            Ask::Remainder { right } => remainder(body, right, infer.map(|infer| Consts::new(db, def, (body, map), infer))),
            Ask::Call { err, receiver, callee } => infer.map_or(Verdict::Unknown, |infer| match callee {
                // By path, clippy asks for an associated function: a function `unwrap` of a module is another.
                Some(callee)
                    if !matches!(infer.assoc_resolutions_for_expr(callee), Some((CandidateId::FunctionId(f), _)) if FunctionSignature::of(db, f).name.as_str() == name_of(lint, err)) =>
                {
                    if is_unknown(infer.expr_ty(callee)) { Verdict::Unknown } else { Verdict::Quiet }
                }
                _ => verdict(db, def, infer.expr_ty(receiver), lint, err),
            }),
            Ask::Chars { chain, other } => {
                // Clippy leaves a chain alone that is on what a macro makes.
                let is_made = chain.receivers.iter().any(|r| written_at(db, map, *r).is_none());
                match (other, infer) {
                    (Other::Else, _) => Verdict::Quiet,
                    _ if is_made => Verdict::Quiet,
                    (Other::Char, _) => Verdict::Fires(chars_message(lint)),
                    (Other::Call(callee), Some(infer)) => chars(db, def, infer, &chain, callee),
                    (Other::Call(_), None) => Verdict::Unknown,
                }
            }
        };
        let verdict = if is_told || verdict == Verdict::Quiet { verdict } else { Verdict::Unknown };
        out.sites.push((file, Site { within, constant: !runs.contains(&id), attrs, ..Site::of(lint, range, key, verdict) }));
    }
    out
}

/// `seen`, with what has its levels and the file of that.
fn leveled_made(db: &RootDatabase, spans: &Spans, seen: made::Seen, constant: bool) -> (FileId, Made) {
    let made::Seen { lint, node, message, since, place, .. } = seen;
    let (file, call) = in_file(db, node.file_id, node.value.text_range());
    let within = within(db, &node, file, call);
    // Such a one is there whatever the place is, but this can't say where.
    let at = place.filter(|_| within.is_none() || !may_be_a_definition_s(db, spans, &node));
    let (attrs, paths) = (attrs(db, node), Paths::default());
    (file, Made { lint, at, message, since, call: within.unwrap_or(call), constant, of_crate: false, attrs, paths })
}

/// The syntax of an expression or a pattern and its place, when it is written in a file. Clippy looks at nothing that a macro's
/// definition makes, and what lowering made up has no syntax.
fn place_of(db: &RootDatabase, at: ExprOrPatSource) -> Option<(InFile<SyntaxNode>, FileId, TextRange)> {
    let node = at.map(|ptr| ptr.syntax_node_ptr().to_node(&at.file_id.parse_or_expand(db)));
    if let Some(call) = node.file_id.macro_file() {
        let within = Expansion { db, spans: &Spans::default(), call };
        let ends = [tokens(&node.value).next()?, tokens(&node.value).last()?];
        if ends.iter().any(|end| within.writer(end).is_none() && within.by_proc_macro(end).is_some()) {
            let (file, range) = within.joined(&ends)?;
            return Some((node, file, range));
        }
    }
    if let Some((range, _)) = node.as_ref().original_file_range_opt(db).filter(|(_, context)| context.is_root()) {
        return Some((node, range.file_id.file_id(db), range.range));
    }
    // rust-analyzer asks for all of it to be from there.
    let (file, range) = Expansion { db, spans: &Spans::default(), call: node.file_id.macro_file()? }.given_by_a_proc_macro(&node.value)?;
    Some((node, file, range))
}

/// Puts the answers of `unneeded_struct_pattern` in `out`. Clippy points at what is after the path.
fn bare_patterns(db: &RootDatabase, def: Owner, (body, map): (&ExpressionStore, &ExpressionStoreSourceMap), out: &mut Found) {
    for (pat, verdict) in struct_pattern::patterns(db, def, body) {
        let Some((node, file, range)) = map.pat_syntax(pat).ok().and_then(|at| place_of(db, at)) else { continue };
        let Some(path) = node.value.children().find(|n| ast::Path::can_cast(n.kind())) else { continue };
        // It may be in another file: rust-analyzer has what a proc macro put at its call at the macro's function.
        let path = InFile::new(node.file_id, path).as_ref().original_file_range_opt(db).map(|(at, _)| at);
        let path = path.filter(|at| at.file_id.file_id(db) == file).map(|at| at.range);
        // What a macro that isn't a `macro_rules!` made may only say that it is from here.
        let Some(braces) = path.and_then(|path| range.contains_range(path).then(|| TextRange::new(path.end(), range.end()))) else {
            continue;
        };
        if !db.file_text(file).text(db).get(..braces.end().into()).is_some_and(|before| before.ends_with('}')) {
            continue;
        }
        let lint = Lint::UnneededStructPattern;
        out.sites.push((file, Site { attrs: attrs(db, node), ..Site::of(lint, braces, range.end(), verdict) }));
    }
}

/// What `manual_map` needs the types for, each with its place, and in `out` the sites that it leaves alone without them.
fn maps_by_hand(
    db: &RootDatabase,
    def: Owner,
    (body, map): (&ExpressionStore, &ExpressionStoreSourceMap),
    out: &mut Found,
) -> Vec<(manual_map::Candidate, FileId, Site)> {
    let candidates: Vec<_> = body.exprs().filter_map(|(id, _)| Some((id, manual_map::Candidate::of(body, id)?))).collect();
    if candidates.is_empty() {
        return Vec::new();
    }
    // Clippy's `is_in_const_context` has a `const fn` too.
    let runs = outside_constants(stores::is_const(db, def), def, body);
    let mut maps = Vec::new();
    for (id, candidate) in candidates {
        let Some((node, file, range)) = written_at(db, map, id) else { continue };
        let arms = ast::MatchExpr::cast(node.value.clone()).and_then(|m| m.match_arm_list());
        let spared = arms.as_ref().is_some_and(|list| list.arms().any(|arm| has_cfg(&arm)));
        // Clippy asks of a `match` that its text is one: a macro's may only say that it is from here.
        let text = db.file_text(file).text(db);
        let is_one = arms.is_none() || text.get(range.start().into()..range.end().into()).is_some_and(|t| t.ends_with('}'));
        let of = Site::of(Lint::ManualMap, range, range.end(), Verdict::Quiet);
        let site = Site { constant: !runs.contains(&id), attrs: attrs(db, node), ..of };
        if spared || !is_one || site.constant || !candidate.may_fire(body) {
            out.sites.push((file, site));
        } else {
            maps.push((candidate, file, site));
        }
    }
    maps
}

/// `range`, where `node` is in `file`, with the parentheses around it: they are a part of it.
fn with_parens(db: &RootDatabase, spans: &Spans, node: &InFile<SyntaxNode>, file: FileId, range: TextRange) -> TextRange {
    let around = if has_parens(db, node) { expression(db, spans, node) } else { None };
    around.filter(|((of, _), _)| *of == file).map_or(range, |((_, around), _)| around.cover(range))
}

/// What each expression of `body` is directly in.
fn parents(body: &ExpressionStore) -> HashMap<ExprId, ExprId> {
    let mut out = HashMap::new();
    for (id, _) in body.exprs() {
        body.walk_child_exprs(id, |child| out.extend([(child, id)]));
    }
    out
}

/// Whether rustc has `expr` as written in a file. What std's `line!`, `column!` and `file!` give is where the call is, and what the other
/// macros that the compiler has give is not, though rust-analyzer may have the text of `concat!("a")` where the `"a"` is.
fn is_written(db: &RootDatabase, map: &ExpressionStoreSourceMap, expr: ExprId) -> bool {
    let call = map.expr_syntax(expr).ok().and_then(|at| at.file_id.macro_file());
    let name = call.and_then(|call| calls::name_in_std(db, call.loc(db).def));
    match name.as_deref() {
        Some("line" | "column" | "file") => true,
        Some("concat" | "concat_bytes" | "env" | "include_bytes" | "include_str" | "option_env") => false,
        _ => written_at(db, map, expr).is_some(),
    }
}

/// Whether `expr` is written as a range or a `for`: for rustc a macro made the code that it makes of these.
fn is_desugared(db: &RootDatabase, map: &ExpressionStoreSourceMap, expr: ExprId) -> bool {
    written_at(db, map, expr).is_some_and(|(node, ..)| matches!(node.value.kind(), SyntaxKind::FOR_EXPR | SyntaxKind::RANGE_EXPR))
}

/// Puts the answers of `map_unwrap_or` in `out`.
fn maps_unwrapped(
    db: &RootDatabase,
    def: DefWithBodyId,
    (body, map): (&ExpressionStore, &ExpressionStoreSourceMap),
    spans: &Spans,
    out: &mut Found,
) {
    let reader = LazyCell::new(|| manual_map::Reader::new(db, def, Body::of(db, def), InferenceResult::of(db, def)));
    // A variable that a text to be formatted names has no place of its own: what is around it has one, and starts before the call's
    // other arguments as the text does.
    let around = LazyCell::new(|| parents(body));
    let place = |expr: ExprId| {
        let at = std::iter::successors(Some(expr), |e| around.get(e).copied()).find_map(|e| map.expr_syntax(e).ok())?;
        Some(in_file(db, at.file_id, at.value.text_range()).1)
    };
    for (id, _) in body.exprs() {
        let Some(candidate) = map_unwrap_or::Candidate::of(body, id) else { continue };
        let Some((node, file, range)) = written_at(db, map, id) else { continue };
        let answers = if candidate.parts().all(|part| is_written(db, map, part)) {
            out.inferred = true;
            candidate.answers(&reader, &place, &|part| is_desugared(db, map, part))
        } else {
            Vec::new()
        };
        let (key, range) = (range.end(), with_parens(db, spans, &node, file, range));
        let within = within(db, &node, file, range);
        let is_told = within.is_none() || !may_be_a_definition_s(db, spans, &node);
        let attrs = attrs(db, node);
        let site = |verdict: Verdict, since: u32, until: Option<u32>| Site {
            within,
            attrs: attrs.clone(),
            since,
            until,
            ..Site::of(Lint::MapUnwrapOr, range, key, verdict)
        };
        if answers.is_empty() {
            out.sites.push((file, site(Verdict::Quiet, 0, None)));
        }
        out.sites.extend(answers.into_iter().map(|a| {
            let verdict = if is_told || a.verdict == Verdict::Quiet { a.verdict } else { Verdict::Unknown };
            (file, site(verdict, a.since, a.until))
        }));
    }
}

/// What a lint asks of the types, for one expression.
enum Ask {
    /// Is the receiver of this call an `Option` or a `Result`?
    Call { err: bool, receiver: ExprId, callee: Option<ExprId> },
    /// Is the divisor 1 or -1?
    Remainder { right: ExprId },
    /// Is this the first or the last `char` of a `str`?
    Chars { chain: Chain, other: Other },
}

/// The other side of a comparison.
#[derive(Clone, Copy)]
enum Other {
    /// A `char`, and the chain ends in an `unwrap`.
    Char,
    /// A call with one argument, of this, and the chain has no `unwrap`: `Some(..)` maybe.
    Call(ExprId),
    /// What the lints have nothing to say of, as a macro may make it.
    Else,
}

impl Ask {
    fn needs_types(&self, body: &ExpressionStore) -> bool {
        match self {
            Ask::Call { .. } => true,
            Ask::Remainder { right } => consts::literal(body, *right).is_none() && consts::may_fold(body, *right),
            Ask::Chars { other, .. } => matches!(other, Other::Call(_)),
        }
    }
}

/// `s.chars().next()` and the like.
struct Chain {
    lint: Lint,
    /// It ends in `unwrap()`.
    unwrapped: bool,
    /// The call of `chars`.
    chars: ExprId,
    /// What each of its methods is called on, `s` last.
    receivers: Vec<ExprId>,
}

/// An expression that a lint asks something of.
struct Asked {
    id: ExprId,
    lint: Lint,
    ask: Ask,
    file: FileId,
    range: TextRange,
    /// See [`Site::within`].
    within: Option<TextRange>,
    /// Whether it is known that rustc has it there: see [`may_be_a_definition_s`].
    is_told: bool,
    key: TextSize,
    attrs: Vec<String>,
}

/// What is asked of `expr`, and for which lint.
fn ask(body: &ExpressionStore, expr: &Expr) -> Option<(Lint, Ask)> {
    match expr {
        Expr::MethodCall { receiver, method_name, args, .. } => {
            let name = method_name.as_str();
            let (lint, err) = named(name)?;
            (args.len() == usize::from(name.starts_with("expect"))).then_some((lint, Ask::Call { err, receiver: *receiver, callee: None }))
        }
        Expr::Call { callee, args } => {
            // The path that a call by path names.
            let Expr::Path(path) = &body[*callee] else { return None };
            let (lint, err) = named(last_name(path)?)?;
            Some((lint, Ask::Call { err, receiver: *args.first()?, callee: Some(*callee) }))
        }
        Expr::BinaryOp { rhs, op: Some(BinaryOp::ArithOp(ArithOp::Rem)), .. } => Some((Lint::ModuloOne, Ask::Remainder { right: *rhs })),
        Expr::BinaryOp { lhs, rhs, op: Some(BinaryOp::CmpOp(CmpOp::Eq { .. })) } => {
            let sides = [(*lhs, *rhs), (*rhs, *lhs)];
            let mut asks = sides.into_iter().filter_map(|(chain, other)| {
                let chain = chars_chain(body, chain)?;
                let other = match &body[other] {
                    Expr::Literal(Literal::Char(_)) if chain.unwrapped => Other::Char,
                    Expr::Call { callee, args } if !chain.unwrapped && args.len() == 1 => Other::Call(*callee),
                    _ => Other::Else,
                };
                Some((chain.lint, Ask::Chars { chain, other }))
            });
            asks.next()
        }
        _ => None,
    }
}

/// `expr` as the methods `chars`, one that gives an end, and maybe `unwrap`, by their names.
fn chars_chain(body: &ExpressionStore, expr: ExprId) -> Option<Chain> {
    let method = |expr: ExprId| match &body[expr] {
        Expr::MethodCall { receiver, method_name, .. } => Some((*receiver, method_name.as_str())),
        _ => None,
    };
    let (mut end, mut receivers) = (expr, Vec::new());
    let unwrapped = method(expr).filter(|(_, name)| *name == "unwrap");
    if let Some((receiver, _)) = unwrapped {
        receivers.push(receiver);
        end = receiver;
    }
    let (chars, name) = method(end)?;
    let lint = match name {
        "next" => Lint::CharsNextCmp,
        "last" | "next_back" => Lint::CharsLastCmp,
        _ => return None,
    };
    let (string, _) = method(chars).filter(|(_, name)| *name == "chars")?;
    receivers.extend([chars, string]);
    Some(Chain { lint, unwrapped: unwrapped.is_some(), chars, receivers })
}

/// [`place_of`] for `expr`.
pub(super) fn written_at(
    db: &RootDatabase,
    map: &ExpressionStoreSourceMap,
    expr: ExprId,
) -> Option<(InFile<SyntaxNode>, FileId, TextRange)> {
    place_of(db, map.expr_syntax(expr).ok()?)
}

/// See [`Site::key`].
fn key(db: &RootDatabase, map: &ExpressionStoreSourceMap, ask: &Ask, node: &InFile<SyntaxNode>, range: TextRange) -> Option<TextSize> {
    let start = |token: InFile<SyntaxToken>| Some(token.original_file_range_opt(db)?.range.start());
    match ask {
        Ask::Call { .. } => Some(range.end()),
        Ask::Remainder { .. } => {
            let percent = ast::BinExpr::cast(node.value.clone())?.op_token()?;
            start(node.with_value(percent))
        }
        Ask::Chars { chain, .. } => {
            let source = map.expr_syntax(chain.chars).ok()?;
            let call = source.map(|ptr| ptr.syntax_node_ptr().to_node(&source.file_id.parse_or_expand(db)));
            let name = ast::MethodCallExpr::cast(call.value.clone())?.name_ref()?.syntax().first_token()?;
            start(call.with_value(name))
        }
    }
}

/// Clippy's `modulo_one`. Its patterns ask for an unsigned 1, which a literal is whatever its type: `x % (2 - 1)` is none for an
/// `i32`.
pub(super) fn remainder(body: &ExpressionStore, right: ExprId, consts: Option<Consts<'_>>) -> Verdict {
    let value = match consts::literal(body, right) {
        Some(literal) => Ok(literal),
        None => match consts {
            _ if !consts::may_fold(body, right) => Err(No::Constant),
            Some(consts) => consts.int(right),
            None => Err(No::Answer),
        },
    };
    match value {
        Ok(Int::Unsigned(1)) => Verdict::Fires(MODULO_ONE),
        Ok(Int::Signed(-1)) => Verdict::Fires(MODULO_MINUS_ONE),
        Ok(_) | Err(No::Constant) => Verdict::Quiet,
        Err(No::Answer) => Verdict::Unknown,
    }
}

fn chars_message(lint: Lint) -> &'static str {
    if lint == Lint::CharsNextCmp { STARTS_WITH } else { ENDS_WITH }
}

/// Clippy's `chars_cmp`: a comparison with `Some(..)` is of a `str`'s `chars`. One with a `char`, after an `unwrap`, is of any.
fn chars(db: &RootDatabase, def: Owner, infer: &InferenceResult, chain: &Chain, callee: ExprId) -> Verdict {
    let Some(string) = chain.receivers.last() else { return Verdict::Quiet };
    let callee = infer.expr_ty(callee);
    let known = ra_ap_hir_def::lang_item::lang_items(db, def.krate(db));
    match callee.inner().internee {
        TyKind::FnDef(of, _) if matches!(of.0, CallableDefId::EnumVariantId(v) if Some(v) == known.OptionSome) => {}
        _ if is_unknown(callee) => return Verdict::Unknown,
        _ => return Verdict::Quiet,
    }
    let ty = infer.type_of_expr_with_adjust(*string).unwrap_or_else(|| infer.expr_ty(*string)).strip_references();
    match ty.is_str() {
        true => Verdict::Fires(chars_message(chain.lint)),
        false if is_unknown(ty) => Verdict::Unknown,
        false => Verdict::Quiet,
    }
}

pub(super) fn last_name(path: &HirPath) -> Option<&str> {
    path.segments().last().map(|s| s.name.as_str())
}

fn name_of(lint: Lint, err: bool) -> &'static str {
    match (lint, err) {
        (Lint::UnwrapUsed, false) => "unwrap",
        (Lint::UnwrapUsed, true) => "unwrap_err",
        (_, false) => "expect",
        (_, true) => "expect_err",
    }
}

pub(super) fn is_unknown(ty: Ty<'_>) -> bool {
    matches!(ty.inner().internee, TyKind::Error(_) | TyKind::Infer(_))
}

/// Clippy's `check`: an `Option`, or a `Result` whose other side can be, behind any number of references.
fn verdict(db: &RootDatabase, def: Owner, receiver: Ty<'_>, lint: Lint, err: bool) -> Verdict {
    let ty = receiver.strip_references();
    if is_unknown(ty) {
        return Verdict::Unknown;
    }
    let Some((AdtId::EnumId(e), args)) = ty.as_adt() else { return Verdict::Quiet };
    let known = ra_ap_hir_def::lang_item::lang_items(db, def.krate(db));
    // `Result` is no lang item, its variants are.
    let result: Option<EnumId> = known.ResultOk.map(|v| v.lookup(db).parent);
    if Some(e) == known.Option {
        return match (lint, err) {
            (_, true) => Verdict::Quiet,
            (Lint::UnwrapUsed, _) => Verdict::Fires("used `unwrap()` on an `Option` value"),
            _ => Verdict::Fires("used `expect()` on an `Option` value"),
        };
    }
    if Some(e) != result {
        return Verdict::Quiet;
    }
    let never = |ty: Ty<'_>| ty.is_never() || matches!(ty.as_adt(), Some((AdtId::EnumId(e), _)) if e.enum_variants(db).variants.is_empty());
    match args.types().nth(usize::from(!err)) {
        Some(other) if is_unknown(other) => Verdict::Unknown,
        Some(other) if never(other) => Verdict::Quiet,
        _ => Verdict::Fires(match (lint, err) {
            (Lint::UnwrapUsed, false) => "used `unwrap()` on a `Result` value",
            (Lint::UnwrapUsed, true) => "used `unwrap_err()` on a `Result` value",
            (_, false) => "used `expect()` on a `Result` value",
            (_, true) => "used `expect_err()` on a `Result` value",
        }),
    }
}

/// See [`Site::attrs`].
pub(super) fn attrs(db: &RootDatabase, node: InFile<SyntaxNode>) -> Vec<String> {
    let made: Vec<_> = node.as_ref().ancestors_with_macros(db).take_while(|n| n.file_id.is_macro()).collect();
    made.iter().rev().flat_map(|n| source::own_attr_nodes(&n.value).map(|a| attr_text(&a)).collect::<Vec<_>>()).collect()
}

/// The expressions of a body that don't only run when a constant is computed: a constant's, a static's, a discriminant's, and
/// what is in a `const { .. }`, an array's length or a const argument. A closure there runs later. `constant` says it of the body, or of
/// the constants in the types that `def` has.
fn outside_constants(constant: bool, def: Owner, body: &ExpressionStore) -> HashSet<ExprId> {
    struct Children<'a> {
        store: &'a ExpressionStore,
        constant: bool,
        found: Vec<(ExprId, bool)>,
    }
    impl StoreVisitor for Children<'_> {
        fn on_expr(&mut self, expr: ExprId) {
            self.found.push((expr, self.constant));
        }
        fn on_anon_const_expr(&mut self, expr: ExprId) {
            self.found.push((expr, true));
        }
        fn on_pat(&mut self, pat: PatId) {
            self.store.visit_pat_children(pat, self);
        }
    }
    let mut runs = HashSet::new();
    let mut todo: Vec<_> = match def {
        // Those in its types are found from it.
        Owner::Body(_) => body.expr_roots().next_back().map(|root| (root, constant)).into_iter().collect(),
        _ => body.expr_roots().map(|root| (root, constant)).collect(),
    };
    while let Some((expr, constant)) = todo.pop() {
        if !constant {
            runs.insert(expr);
        }
        let constant = constant && !matches!(body[expr], Expr::Closure { .. });
        let mut children = Children { store: body, constant, found: Vec::new() };
        body.visit_expr_children(expr, &mut children);
        todo.append(&mut children.found);
    }
    runs
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A body that is left out has no answer, and says nothing: only one without a call of the names may be.
    #[test]
    fn a_body_is_left_out_only_without_the_names() {
        let of = |lints: &[Lint]| Wanted::new(lints.to_vec(), std::iter::empty());
        let both = of(&[Lint::ExpectUsed, Lint::UnwrapUsed]);
        for text in [
            "a.unwrap()",
            "a.unwrap_err()",
            "Option::expect(a, b)",
            "a.expect_err(b)",
            "a.unwrap_or(1).unwrap()",
            "include!(\"a.rs\")",
            "r#unwrap()",
        ] {
            assert!(may_find(text, &both), "{text}");
        }
        for text in ["", "a.unwrap_or(1)", "a.unwrap_errs()", "my_unwrap()", "expected", "a.expect_none(b)"] {
            assert!(!may_find(text, &both), "{text}");
        }
        let others = of(&[Lint::CharsLastCmp, Lint::ModuloOne]);
        for text in ["s.chars().last()", "a % 1", "a%b", "a %\n    -1", "a % /* one */ 1", "a % $b", "a % b'a'", "a %= 1; a % (1)"] {
            assert!(may_find(text, &others), "{text}");
            assert!(!may_find(text, &both), "{text}");
        }
        for text in ["a %= 1", "\"100%\"", "\"{}%, {}%.\"", "my_chars()", "a.unwrap()"] {
            assert!(!may_find(text, &others), "{text}");
        }
        assert!(!may_find("a.unwrap()", &of(&[Lint::ExpectUsed])) && !may_find("a.expect(b)", &of(&[Lint::UnwrapUsed])));
    }
}
