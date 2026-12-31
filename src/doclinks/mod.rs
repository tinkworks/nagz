//! `rustdoc::broken_intra_doc_links` and `rustdoc::private_intra_doc_links` for a workspace, with the answer rustdoc
//! 1.100.1 gives on `cargo doc --workspace --no-deps`, from rust-analyzer's name resolution (`ra_ap_hir`). Only in a
//! build with the `types` feature (README, "Doc links").
//!
//! - `load`: the workspace as a doc build sees it;
//! - `profile`: which crates have `debug_assertions`;
//! - `items`: which items' docs rustdoc reads;
//! - `bodies`: the impls written inside bodies, which are among them;
//! - `tree`: where in the docs each item is, in the place of a `use` too, and which have a page;
//! - `uses`: what a `use` names, and the `use`s it goes through;
//! - `docs`: an item's docs, and where each part is in the source;
//! - `links`: which Markdown links are intra-doc links;
//! - `resolve`: what a link names;
//! - `textual`: which of a crate's own `macro_rules!` a link can name;
//! - `levels`: what `Cargo.toml`, `RUSTDOCFLAGS` and attributes make of a finding;
//! - `config`: the flags cargo gives rustc and rustdoc.
//!
//! rust-analyzer goes on with what it can load. This doesn't: a workspace that doesn't load is an [`Error`], and what
//! can't be read or resolved in one that does is in [`Report::gaps`].

mod bodies;
mod config;
mod docs;
mod items;
mod levels;
mod links;
mod load;
mod profile;
mod resolve;
mod textual;
mod tree;
mod uses;

use crate::types::included::macro_calls;
use crate::{Dir, Files, Level};
use bodies::InBodies;
use docs::{Docs, Source};
use items::{Item, Seen};
use links::{Dis, DocPath, Ns};
use ra_ap_hir as hir;
use ra_ap_hir_def::nameres::assoc::{ImplItems, TraitItems};
use ra_ap_hir_def::nameres::diagnostics::{DefDiagnostic, DefDiagnosticKind};
use ra_ap_hir_expand::MacroCallId;
use ra_ap_ide_db::RootDatabase;
use ra_ap_ide_db::base_db::SourceDatabase;
use ra_ap_syntax::{AstNode, SyntaxNode, TextSize, ast};
use resolve::{At, Found, Res, Resolver};
use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use textual::Textual;
use tree::Place;

/// One of the two lints.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    /// The link names nothing, or two things.
    Broken,
    /// A public item's docs link to an item that isn't.
    Private,
}

impl Kind {
    /// The lint's name.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Kind::Broken => "rustdoc::broken_intra_doc_links",
            Kind::Private => "rustdoc::private_intra_doc_links",
        }
    }
}

/// What to check.
#[derive(Clone, Debug, Default)]
pub struct Options {
    /// Only these packages' docs; every workspace member's when empty.
    pub packages: Vec<String>,
    /// As `cargo doc --document-private-items`: the docs of private items too.
    pub private_items: bool,
    /// What is at warn is at deny, as with `-D warnings` at the end of `RUSTDOCFLAGS`.
    pub deny_warnings: bool,
}

/// A link rustdoc reports.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Finding {
    /// Relative to the workspace's root.
    pub path: String,
    /// From 1.
    pub line: usize,
    /// In characters, from 1.
    pub column: usize,
    /// Which lint.
    pub kind: Kind,
    /// Never `allow`.
    pub level: Level,
    /// rustdoc's message.
    pub message: String,
}

/// What a run found.
#[derive(Clone, Debug, Default)]
pub struct Report {
    /// Sorted by place.
    pub findings: Vec<Finding>,
    /// What couldn't be resolved, so that links in it or to it may have a wrong answer. A run with any isn't a pass.
    pub gaps: Vec<String>,
    /// The crates whose docs were read.
    pub crates: usize,
    /// The items with docs.
    pub items: usize,
    /// The intra-doc links in them.
    pub links: usize,
}

/// Why there is no report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// An option that names nothing, or a directory with nothing to check.
    Argument(String),
    /// The workspace, its build scripts, its proc macros or the standard library's source can't be loaded.
    Load(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Argument(why) | Error::Load(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for Error {}

/// Checks the doc links of the workspace that `root` is in, all of it.
///
/// # Errors
/// The workspace can't be loaded, `root` has no Rust file, or `options` names a package it doesn't have.
pub fn check_doc_links(root: &Path, options: &Options) -> Result<Report, Error> {
    let root = std::fs::canonicalize(root).map_err(|e| Error::Load(format!("{}: {e}", root.display())))?;
    // Cargo would go on to a workspace further up, and the answer would be about other code than what was asked for.
    let files = Dir::new(&root);
    if files.unlisted().is_empty() && !files.paths().iter().any(|p| p.extension().is_some_and(|e| e == "rs")) {
        return Err(Error::Argument(format!("{}: no Rust file to check", root.display())));
    }
    let mut flags = config::flags(&root)?;
    if options.deny_warnings {
        flags.rustdoc.extend(["-D", "warnings"].map(str::to_owned));
    }
    let workspace = load::load(&root, &options.packages, &flags)?;
    let private_items = options.private_items || flags.rustdoc.iter().any(|a| a == "--document-private-items");
    hir::attach_db(&workspace.db, || check(&workspace, private_items))
}

/// An item, where it is written and its docs.
struct Written {
    item: Item,
    /// Where the names in the docs are looked up.
    module: hir::Module,
    /// The body the item is in, whose names the docs have too.
    body: Option<hir::Module>,
    /// Of a module with docs on both sides, `module` and `body` are those of the inner ones, and these those of the outer ones.
    outer: Option<(hir::Module, Option<hir::Module>)>,
    nodes: Vec<hir::InFile<SyntaxNode>>,
    docs: Docs,
}

impl Written {
    /// `until`: where the crate ends, for one whose root has a false `#![cfg]`.
    fn read(workspace: &load::Workspace, item: Item, until: Option<TextSize>) -> Option<Written> {
        let db = &workspace.db;
        let nodes = item.nodes(db);
        let within = item.module(db)?;
        let docs = Docs::read(db, &workspace.vfs, within, &nodes, until);
        // `/// docs` above a `mod` are written outside it.
        let is_module = matches!(item, Item::Module(_));
        let around = || within.parent(db).unwrap_or(within);
        let in_body = |module: hir::Module| {
            let body = items::in_body(module, db).then_some(module);
            (if body.is_some() { module.nearest_non_block_module(db) } else { module }, body)
        };
        let both = is_module && docs.both_sides();
        let (module, body) = in_body(if is_module && !both && !docs.inner() { around() } else { within });
        let outer = both.then(|| in_body(around()));
        Some(Written { item, module, body, outer, nodes, docs })
    }

    /// The docs, then the deprecation notes.
    fn texts(&self) -> impl Iterator<Item = &str> {
        std::iter::once(&self.docs.text).chain(&self.docs.notes).map(String::as_str)
    }

    /// The text `text` of the docs of this, by itself or as the last `count` fragments of `docs`, with where its names are looked
    /// up. A deprecation note is looked up as an outer doc is.
    fn parts<'a>(&'a self, text: String, docs: &Docs, count: usize) -> Vec<Part<'a>> {
        let Some((module, body)) = self.outer else { return vec![Part { item: self, module: self.module, body: self.body, text }] };
        let (outer, inner) = docs.sides(count);
        vec![Part { item: self, module, body, text: outer }, Part { item: self, module: self.module, body: self.body, text: inner }]
    }

    fn note<'a>(&'a self, text: String) -> Part<'a> {
        let (module, body) = self.outer.unwrap_or((self.module, self.body));
        Part { item: self, module, body, text }
    }
}

/// A text with links, and what its names are looked up for.
struct Part<'a> {
    item: &'a Written,
    module: hir::Module,
    body: Option<hir::Module>,
    text: String,
}

/// An item as the docs have it.
struct Page<'a> {
    name: String,
    item: &'a Written,
    docs: Cow<'a, Docs>,
    /// The texts with links.
    texts: Vec<Part<'a>>,
}

impl<'a> Page<'a> {
    /// The pages `written` has: one, but for an item of a module one for each place it is in.
    fn of(workspace: &load::Workspace, seen: &Seen, written: &'a Written, all: &'a HashMap<Item, Written>) -> Vec<Page<'a>> {
        let db = &workspace.db;
        let own = |name: String| {
            let mut texts = written.parts(written.docs.text.clone(), &written.docs, written.docs.count());
            texts.extend(written.docs.notes.iter().map(|n| written.note(n.clone())));
            Page { name, item: written, docs: Cow::Borrowed(&written.docs), texts }
        };
        let places = seen.places(written.item);
        if places.is_empty() {
            return vec![own(written.item.name(db))];
        }
        let pages = places.iter().map(|place| {
            let name = place.renamed.clone().unwrap_or_else(|| written.item.name(db));
            let through = Page::through(db, written, place, all);
            if through.is_empty() { own(name) } else { Page::joined(workspace, name, written, &through) }
        });
        pages.collect()
    }

    /// The `use`s whose docs `written` has at `place`, each with whether rustdoc has them twice there.
    fn through(db: &RootDatabase, written: &Written, place: &Place, all: &'a HashMap<Item, Written>) -> Vec<(&'a Written, bool)> {
        let def = match written.item {
            Item::Module(m) => hir::ModuleDef::Module(m),
            Item::Def(d) => d,
            _ => return Vec::new(),
        };
        let mut out = Vec::new();
        for import in &place.imports {
            let twice = import.nested && !matches!(written.item, Item::Module(_)) && items::extern_block(db, def).is_none();
            for (i, (u, module)) in import.chain(db, def).into_iter().enumerate() {
                // The docs of a hidden `use` stay where they are.
                if i == 0 || !items::hidden_attr(db, u.into()) {
                    out.extend(all.get(&Item::Use(u, module)).map(|w| (w, twice && i == 0)));
                }
            }
        }
        out.retain(|(w, _): &(&Written, bool)| w.docs.written() || !w.docs.notes.is_empty() || !w.docs.gaps.is_empty());
        out
    }

    /// `item` with the docs of the `use`s in `through` before its own, and those of its `extern` block before all.
    fn joined(workspace: &load::Workspace, name: String, item: &'a Written, through: &[(&'a Written, bool)]) -> Page<'a> {
        let in_block = matches!(item.item, Item::Def(d) if items::extern_block(&workspace.db, d).is_some());
        let of_node = |n| Docs::read(&workspace.db, &workspace.vfs, item.module, std::slice::from_ref(n), None);
        let (block, own) = match item.nodes.as_slice() {
            [block, own] if in_block => (Some(of_node(block)), Cow::Owned(of_node(own))),
            _ => (None, Cow::Borrowed(&item.docs)),
        };
        let mut parts: Vec<(&Docs, bool)> = block.iter().map(|b| (b, false)).collect();
        parts.extend(through.iter().map(|(w, twice)| (&w.docs, *twice)));
        parts.push((&own, false));
        let (docs, mut texts) = Docs::joined(&parts);
        // rustdoc reads the block's and the item's as one text.
        let last = texts.pop().unwrap_or_default();
        let before = if block.is_some() { texts.remove(0) } else { String::new() };
        let mut texts: Vec<Part<'a>> = through.iter().map(|(w, _)| *w).zip(texts).map(|(w, text)| w.note(text)).collect();
        texts.extend(item.parts(before + &last, &docs, own.count()));
        let all = through.iter().map(|(w, _)| *w).chain([item]);
        texts.extend(all.flat_map(|w| w.docs.notes.iter().map(move |n| w.note(n.clone()))));
        Page { name, item, docs: Cow::Owned(docs), texts }
    }
}

fn check(workspace: &load::Workspace, private_items: bool) -> Result<Report, Error> {
    let db = &workspace.db;
    let resolver = Resolver::new(db);
    let mut report = Report { gaps: workspace.gaps.clone(), ..Report::default() };
    let mut findings = BTreeSet::new();
    for krate in &workspace.crates {
        let cut_off = cut_off(db, krate.krate);
        let Some(seen) = Seen::of(db, krate.krate, krate.bin, private_items) else {
            return Err(Error::Load("a crate without `core`: the standard library isn't loaded".into()));
        };
        report.crates += 1;
        let mut gaps = BTreeSet::new();
        let calls = macro_calls(db, hir::crate_def_map(db, krate.krate.into()));
        unresolved(db, workspace, krate.krate, &calls, &mut gaps);
        let bodies = InBodies::of(db, krate.krate, &calls);
        let unread =
            bodies.unread.iter().map(|f| format!("{}: not read: links in the docs of an impl inside a body", workspace.name_of(*f)));
        gaps.extend(unread);
        let root = Item::Module(krate.krate.root_module(db));
        let mut written = HashMap::new();
        for item in seen.items(db, &bodies).into_iter().filter(|i| cut_off.is_none() || *i == root) {
            if let Some(read) = Written::read(workspace, item, cut_off) {
                written.insert(item, read);
            } else {
                gaps.insert(format!("`{}`: an item in no module", item.name(db)));
            }
        }
        let texts = written.values().map(|w| (w.item, w.module, w.nodes.as_slice(), w.texts().collect()));
        let macros = Textual::of(db, &seen, texts);
        let pointers = root.nodes(db).iter().any(|n| has_feature(&n.value, "intra_doc_pointers"));
        let mut reporter = Reporter { workspace, krate, findings: &mut findings, gaps: &mut gaps, pointers };
        let known = Known::of(workspace, &seen, &written);
        let mut read = HashSet::new();
        for w in written.values().filter(|w| seen.checked(db, w.item)) {
            for page in Page::of(workspace, &seen, w, &written) {
                for (part, links) in check_page(&resolver, &seen, &page, &macros, &mut reporter) {
                    // Counted once, however many pages have them.
                    if read.insert(part) {
                        report.links += links;
                    }
                }
            }
        }
        for w in written.values() {
            report.items += usize::from(w.docs.written() && read.contains(&w.item));
            for gap in w.docs.gaps.iter().filter(|g| g.fatal || read.contains(&w.item)) {
                reporter.gaps.insert(format!("{}: {}", workspace.name_of(gap.file), gap.why));
            }
            for path in known.lacks(db, &seen, w) {
                let file = w.nodes.first().map_or_default(|n| workspace.name_of(n.file_id));
                let why = "rustdoc 1.100.1 crashes on this link in the docs of an `extern` block or the deprecation note of a glob";
                reporter.gaps.insert(format!("{file}: [{path}]: {why}"));
            }
        }
        report.gaps.extend(gaps);
    }
    report.findings = findings.into_iter().collect();
    Ok(report)
}

/// The paths rustc looked up for rustdoc, by module. rustdoc asks for others too where it moves docs to another item, those
/// of an `extern` block to each item in it, and it crashes when the answer isn't there: in the public pass rustc doesn't look
/// at the block.
struct Known(HashMap<hir::Module, HashSet<String>>);

impl Known {
    fn of(workspace: &load::Workspace, seen: &Seen, written: &HashMap<Item, Written>) -> Known {
        let db = &workspace.db;
        let block = |w: &Written| if let Item::Def(d) = w.item { items::extern_block(db, d) } else { None };
        let mut known: HashMap<hir::Module, HashSet<String>> = HashMap::new();
        // The modules with such a block; for the others nothing is asked.
        for w in written.values().filter(|w| block(w).is_some() && w.texts().any(|t| t.contains('['))) {
            known.entry(w.module).or_default();
        }
        for w in written.values() {
            let Some(paths) = known.get_mut(&w.module) else { continue };
            let mut add = |docs: &Docs| {
                let texts = std::iter::once(&docs.text).chain(&docs.notes);
                paths.extend(texts.filter(|t| t.contains('[')).flat_map(|t| links::looked_up(t)));
            };
            if block(w).is_none() {
                if seen.looked_up(db, w.item) {
                    add(&w.docs);
                }
                continue;
            }
            // The docs of the block and the item's own, each by itself.
            for (i, node) in w.nodes.iter().enumerate() {
                let own = i + 1 == w.nodes.len();
                if if own { seen.looked_up(db, w.item) } else { seen.private_items() } {
                    add(&Docs::read(db, &workspace.vfs, w.module, std::slice::from_ref(node), None));
                }
            }
        }
        Known(known)
    }

    /// The paths in `written`'s docs that rustdoc asks for and doesn't have.
    fn lacks(&self, db: &RootDatabase, seen: &Seen, written: &Written) -> Vec<String> {
        let paths = |text: &String| -> Vec<String> {
            let found = links::links(text).into_iter().filter_map(|l| links::preprocess(&l)).filter_map(Result::ok).map(|p| p.path);
            found.collect()
        };
        match written.item {
            Item::Use(u, module) if !written.docs.notes.is_empty() && seen.read(db, written.item) => {
                let mut globs = uses::imports(db, u, module).into_iter();
                let foreign = globs.any(|i| i.targets(db).into_iter().any(|t| tree::foreign_glob(db, &i, t)));
                if foreign { written.docs.notes.iter().flat_map(paths).collect() } else { Vec::new() }
            }
            Item::Def(d) if items::extern_block(db, d).is_some() && seen.checked(db, written.item) => {
                let Some(known) = self.0.get(&written.module) else { return Vec::new() };
                let texts = std::iter::once(&written.docs.text).chain(&written.docs.notes);
                texts.flat_map(paths).filter(|p| !known.contains(p)).collect()
            }
            _ => Vec::new(),
        }
    }
}

/// Whether the crate whose root file `root` is turns `feature` on.
fn has_feature(root: &SyntaxNode, feature: &str) -> bool {
    let Some(file) = ast::SourceFile::cast(root.clone()) else { return false };
    ast::attrs_including_inner(&file).any(|a| {
        let text = a.syntax().text().to_string();
        text.contains("feature") && text.contains(feature)
    })
}

/// Where the crate root's false `#![cfg(..)]` is, if it has one: rustc keeps nothing of such a crate but the attributes
/// before it.
fn cut_off(db: &RootDatabase, krate: hir::Crate) -> Option<TextSize> {
    let nodes = Item::Module(krate.root_module(db)).nodes(db);
    let root = nodes.iter().find_map(|n| ast::SourceFile::cast(n.value.clone()))?;
    let holds = |a: &ast::Attr| match a.meta() {
        Some(ast::Meta::CfgMeta(m)) => {
            m.cfg_predicate().is_none_or(|p| krate.cfg(db).check(&hir::CfgExpr::parse_from_ast(p)) != Some(false))
        }
        _ => true,
    };
    ast::attrs_including_inner(&root).find(|a| !holds(a)).map(|a| a.syntax().text_range().start())
}

/// What rust-analyzer couldn't resolve or expand in `krate`'s items: an error in the code, or a limit of rust-analyzer.
fn unresolved(db: &RootDatabase, workspace: &load::Workspace, krate: hir::Crate, expanded: &[MacroCallId], gaps: &mut BTreeSet<String>) {
    let at = |file: hir::HirFileId| workspace.name_of(file);
    let text = |node: &SyntaxNode| {
        let text = node.text().to_string();
        let mut lines = text.lines().filter(|l| !l.trim_start().starts_with(['/', '#', '*']));
        lines.next().unwrap_or("").to_owned()
    };
    let mut known = BTreeSet::new();
    let mut add = |d: &DefDiagnostic| {
        known.insert(match &d.kind {
            DefDiagnosticKind::UnresolvedModule { ast, .. } => {
                format!("{}: unresolved module: {}", at(ast.file_id), text(ast.to_node(db).syntax()))
            }
            DefDiagnosticKind::UnresolvedExternCrate { ast } => {
                format!("{}: unresolved crate: {}", at(ast.file_id), text(ast.to_node(db).syntax()))
            }
            DefDiagnosticKind::UnresolvedImport { id, .. } => {
                format!("{}: unresolved import: {}", at(id.file_id), text(id.to_node(db).syntax()))
            }
            DefDiagnosticKind::UnresolvedMacroCall { ast, path } => {
                format!("{}: unresolved macro: {}", at(ast.file_id()), path.display(db, ra_ap_syntax::Edition::CURRENT))
            }
            DefDiagnosticKind::MacroError { ast, path, err } => {
                let path = path.display(db, ra_ap_syntax::Edition::CURRENT);
                format!("{}: macro not expanded: {path}: {}", at(ast.file_id), err.render_to_string(db).message)
            }
            DefDiagnosticKind::UnimplementedBuiltinMacro { ast } => {
                format!("{}: rust-analyzer lacks the macro: {}", at(ast.file_id), text(ast.to_node(db).syntax()))
            }
            DefDiagnosticKind::InvalidDeriveTarget { ast, .. } => {
                format!("{}: not for a derive: {}", at(ast.file_id), text(ast.to_node(db).syntax()))
            }
            DefDiagnosticKind::MalformedDerive { ast, .. } => {
                format!("{}: malformed derive: {}", at(ast.file_id), text(ast.to_node(db).syntax()))
            }
            DefDiagnosticKind::MacroDefError { ast, message } => {
                format!("{}: macro not read: {}: {message}", at(ast.file_id), text(ast.to_node(db).syntax()))
            }
            // What a `cfg` takes out isn't in the docs.
            DefDiagnosticKind::UnconfiguredCode { .. } => return,
        });
    };
    let mut files: BTreeSet<hir::EditionedFileId> = BTreeSet::new();
    hir::crate_def_map(db, krate.into()).diagnostics().iter().for_each(&mut add);
    for module in krate.modules(db) {
        let id = hir::ModuleId::from(module);
        let scope = &id.def_map(db)[id].scope;
        files.insert(module.definition_source(db).file_id.original_file(db));
        if let Some((one, other)) = two_files(db, workspace, module) {
            gaps.insert(format!("{one}: {other} is there too, and rustc takes neither for `mod {}`", name_of(db, module)));
        }
        for i in scope.impls() {
            ImplItems::of(db, i).1.iter().for_each(&mut add);
        }
        for def in module.declarations(db) {
            if let hir::ModuleDef::Trait(t) = def {
                TraitItems::query_with_diagnostics(db, t.into()).1.iter().for_each(&mut add);
            }
        }
    }
    gaps.append(&mut known);
    files.extend(expanded.iter().filter_map(|call| call.loc(db).include_file_id(db, *call)));
    for file in files {
        let name = at(file.into());
        if workspace.vfs.line_endings(file.file_id(db)).is_none() {
            gaps.insert(format!("{name}: not read: it isn't UTF-8"));
        } else if let Some(error) = file.parse_errors(db).and_then(<[_]>::first) {
            let before = &db.file_text(file.file_id(db)).text(db)[..usize::from(error.range().start())];
            gaps.insert(format!("{name}:{}: syntax error: {error}", before.matches('\n').count() + 1));
        }
    }
    for &call in expanded {
        // A macro that ran and failed, or whose output doesn't parse: its items may not be there.
        let Some(failed) = call.parse_macro_expansion_error(db) else { continue };
        let why = match (&failed.err, failed.value.first()) {
            (Some(e), _) => e.render_to_string(db).message,
            (None, Some(e)) => e.to_string(),
            (None, None) => continue,
        };
        let node = call.loc(db).to_node(db);
        gaps.insert(format!("{}: macro not expanded: {}: {}", at(node.file_id), text(&node.value), why.lines().next().unwrap_or("")));
    }
}

fn name_of(db: &RootDatabase, module: hir::Module) -> String {
    module.name(db).map_or_default(|n| n.as_str().to_owned())
}

/// The file of `mod x;` and the other one it can be (`x.rs` and `x/mod.rs`), when both are there: rustc refuses that, and
/// rust-analyzer takes one.
fn two_files(db: &RootDatabase, workspace: &load::Workspace, module: hir::Module) -> Option<(String, String)> {
    let declaration = module.declaration_source(db)?.value;
    let cfg = module.krate(db).cfg(db);
    let mut metas = ast::attrs_including_inner(&declaration).flat_map(|a| docs::metas(&a, cfg));
    let has_path = metas.any(|m| matches!(&m, ast::Meta::KeyValueMeta(m) if m.path().is_some_and(|p| p.syntax().text() == "path")));
    let file = module.definition_source(db);
    if has_path || !matches!(file.value, hir::ModuleSource::SourceFile(_)) {
        return None;
    }
    let path: PathBuf = workspace.vfs.file_path(file.file_id.original_file(db).file_id(db)).as_path()?.to_path_buf().into();
    let other = if path.ends_with("mod.rs") { path.parent()?.with_extension("rs") } else { path.with_extension("").join("mod.rs") };
    let name = |p: &Path| p.strip_prefix(&workspace.root).unwrap_or(p).display().to_string();
    other.is_file().then(|| (name(&path), name(&other)))
}

/// What rustdoc says about a link that isn't fine.
struct Problem {
    kind: Kind,
    message: String,
    /// rustdoc says it once for all the definitions (`[x]: path`) of an item that have this path.
    once: bool,
}

impl Problem {
    fn broken(message: String, once: bool) -> Problem {
        Problem { kind: Kind::Broken, message, once }
    }
}

/// Checks the links in one item's docs: the items whose texts they are, each with how many intra-doc links it has.
fn check_page(
    resolver: &Resolver<'_>,
    seen: &Seen,
    page: &Page<'_>,
    macros: &Textual,
    reporter: &mut Reporter<'_>,
) -> HashMap<Item, usize> {
    let db = &reporter.workspace.db;
    let mut failed = HashSet::new();
    let mut counts = HashMap::new();
    // rustdoc leaves out what is written on a `use` that isn't exported.
    for Part { item: written, module, body, text } in page.texts.iter().filter(|p| seen.read(db, p.item.item)) {
        let count = counts.entry(written.item).or_default();
        if !text.contains('[') {
            continue;
        }
        let at = At { item: written.item, module: *module, macros };
        for link in links::links(text) {
            let Some(path) = links::preprocess(&link) else { continue };
            *count += 1;
            let problem = match path {
                Err(message) => Some(Problem::broken(message, false)),
                Ok(path) => {
                    let found = match path.dis {
                        Some(d) => resolver.resolve(at, &path.path, d.ns(), path.dis),
                        None => every_namespace(db, resolver, at, &path.path),
                    };
                    if found.first().is_some_and(|f| f.of_pointer) && !reporter.pointers {
                        let file = written.nodes.first().map_or_default(|n| reporter.workspace.name_of(n.file_id));
                        let why = "rustdoc refuses a link to a method of raw pointers (E0658)";
                        reporter.gaps.insert(format!("{file}: [{}]: {why}", path.path));
                        continue;
                    }
                    if body.is_some_and(|body| !same_in(db, resolver, at, body, &path)) {
                        let file = written.nodes.first().map_or_default(|n| reporter.workspace.name_of(n.file_id));
                        let why =
                            "it names something else in the body its impl is in, and rustdoc takes what the module's first such link names";
                        reporter.gaps.insert(format!("{file}: [{}]: {why}", path.path));
                        continue;
                    }
                    let defined = matches!(link.kind, pulldown_cmark::LinkType::Reference | pulldown_cmark::LinkType::Shortcut);
                    let problem = judge(db, seen, page, found, &path, &link.dest);
                    if defined && problem.as_ref().is_some_and(|p| p.once) && !failed.insert((written.item, path)) {
                        continue;
                    }
                    problem
                }
            };
            if let Some(problem) = problem {
                reporter.report(page, text, &link, problem);
            }
        }
    }
    counts
}

/// Whether `path` names the same in `body` as in the module around it.
fn same_in(db: &RootDatabase, resolver: &Resolver<'_>, at: At<'_>, body: hir::Module, path: &DocPath) -> bool {
    let inside = At { module: body, ..at };
    let same = |ns| resolver.resolve(inside, &path.path, ns, path.dis) == resolver.resolve(at, &path.path, ns, path.dis);
    let own = body.legacy_macros(db).into_iter().filter(|m| items::in_body(m.module(db), db));
    let mut own = own.map(|m| m.name(db));
    same(Ns::Types) && same(Ns::Values) && !own.any(|n| n.as_str() == path.path)
}

/// What rustdoc says about a link to `found`: nothing when it is fine.
fn judge(db: &RootDatabase, seen: &Seen, page: &Page<'_>, mut found: Vec<Found>, link: &DocPath, written: &str) -> Option<Problem> {
    let path = link.path.as_str();
    let mut dis = link.dis;
    let broken = |message: String| Some(Problem::broken(message, false));
    let once = |message: String| Some(Problem::broken(message, true));
    if found.is_empty() {
        return once(format!("unresolved link to `{path}`"));
    }
    if found.len() > 1 && descriptions(db, &found).len() < 2 {
        found.truncate(1);
    }
    if let Some(on_page) = found.iter().find(|f| f.on_page && link.fragment.is_some()) {
        return broken(format!("`{written}` contains an anchor, but links to {}s are already anchored", on_page.descr(db)));
    }
    if found.len() > 1 {
        found.retain(|f| linkable(db, seen, f));
        match descriptions(db, &found).as_slice() {
            [] => return once(format!("all items matching `{path}` are private or doc(hidden)")),
            [_] if found.len() == 1 => dis = None,
            [_] => return None,
            [a, b] => return once(format!("`{path}` is both {a} and {b}")),
            [most @ .., last] => return once(format!("`{path}` is {}, and {last}", most.join(", "))),
        }
    }
    let target = found[0];
    if matches!(dis, None | Some(Dis::Namespace(Ns::Types) | Dis::Primitive))
        && !matches!(target.res, Res::Primitive(_))
        && resolve::primitive(path).is_some()
    {
        // `[char]` with a module `char` in scope.
        let also = format!("`{path}` is both {} and a primitive type", with_article(target.descr(db)));
        return if dis == Some(Dis::Primitive) { None } else { broken(also) };
    }
    if !agrees(target, dis, db) {
        return broken(format!("incompatible link kind for `{path}`"));
    }
    let exported = match (target.derived, target.res) {
        (Some(i), _) => Some(seen.impl_exported(db, i)),
        (None, Res::Primitive(_)) => None,
        (None, Res::Def(d)) => seen.local_def_exported(db, d),
        (None, Res::Field(f)) => seen.local_field_exported(db, f),
    };
    (exported == Some(false) && seen.exported(db, page.item.item)).then(|| {
        let message = format!("public documentation for `{}` links to private item `{path}`", page.name);
        Problem { kind: Kind::Private, message, once: false }
    })
}

/// A link without a disambiguator: everything it names in any namespace, but not the derive macro beside a trait.
fn every_namespace(db: &RootDatabase, resolver: &Resolver<'_>, at: At<'_>, path: &str) -> Vec<Found> {
    let mut macros = resolver.resolve(at, path, Ns::Macros, None);
    let types = resolver.resolve(at, path, Ns::Types, None);
    let mut values = resolver.resolve(at, path, Ns::Values, None);
    if types.iter().any(|f| f.descr(db) == "trait") && macros.iter().any(|f| f.descr(db) == "derive macro") {
        macros.clear();
    }
    // A proc macro is a function in its own crate, and a macro.
    let is_macro = |v: &Found| v.descr(db) == "function" && macros.iter().any(|m| m.name(db) == v.name(db) && m.is_proc_macro(db));
    if values.iter().any(is_macro) {
        values.clear();
    }
    values.into_iter().chain(types).chain(macros).collect()
}

impl Found {
    fn name(&self, db: &RootDatabase) -> Option<hir::Name> {
        if let Res::Def(d) = self.res { d.name(db) } else { None }
    }

    fn is_proc_macro(&self, db: &RootDatabase) -> bool {
        matches!(self.res, Res::Def(hir::ModuleDef::Macro(m)) if m.is_proc_macro() || m.is_attr(db) || m.is_derive(db))
    }
}

/// The kinds of item in `found`, each once.
fn descriptions(db: &RootDatabase, found: &[Found]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for f in found {
        let word = with_article(f.descr(db));
        if !out.contains(&word) {
            out.push(word);
        }
    }
    out
}

fn with_article(word: &str) -> String {
    format!("{} {word}", if word.starts_with(['a', 'e', 'i', 'o']) { "an" } else { "a" })
}

/// rustdoc's `validate_link`: whether the docs have a page the link can go to.
fn linkable(db: &RootDatabase, seen: &Seen, found: &Found) -> bool {
    let def = match found.res {
        Res::Primitive(_) => return true,
        Res::Field(f) => return seen.local_field_exported(db, f).is_none(),
        Res::Def(d) => d,
    };
    let page = match (def, items::as_assoc(db, def).map(|a| a.container(db))) {
        (hir::ModuleDef::EnumVariant(v), _) => hir::Adt::Enum(v.parent_enum(db)).into(),
        (_, Some(hir::AssocItemContainer::Trait(t))) => t.into(),
        // rustdoc asks for a page of the impl, which has none.
        (_, Some(hir::AssocItemContainer::Impl(i))) => return i.module(db).krate(db) != seen.krate(),
        _ => def,
    };
    if seen.local_def_exported(db, page).is_some() { seen.has_page(page) } else { resolve::foreign_public(db, page) }
}

/// rustdoc's `verify_disambiguator`: whether the item is of the kind the link says.
fn agrees(found: Found, dis: Option<Dis>, db: &RootDatabase) -> bool {
    let is = found.descr(db);
    match dis {
        None | Some(Dis::Namespace(_)) => true,
        Some(Dis::Primitive) => matches!(found.res, Res::Primitive(_)) && !found.on_page,
        Some(Dis::Kind("function")) => matches!(is, "function" | "associated function"),
        Some(Dis::Kind("constant")) => matches!(is, "constant" | "associated constant"),
        Some(Dis::Kind("static")) => found.is_plain_static(db),
        Some(Dis::Kind(kind)) => is == kind,
    }
}

/// Turns a link into a finding: its place in a file, and its level there.
struct Reporter<'a> {
    workspace: &'a load::Workspace,
    krate: &'a load::Crate,
    findings: &'a mut BTreeSet<Finding>,
    gaps: &'a mut BTreeSet<String>,
    /// The crate has `#![feature(intra_doc_pointers)]`.
    pointers: bool,
}

impl Reporter<'_> {
    /// Reports `link`, in `text`, one of the texts of `page`.
    fn report(&mut self, page: &Page<'_>, text: &str, link: &links::Link, problem: Problem) {
        let db = &self.workspace.db;
        let Problem { kind, message, .. } = problem;
        let level = levels::level_at(kind, &owners(db, &page.item.nodes), self.krate.krate.cfg(db), &self.krate.flags);
        // rustc doesn't lint what another crate's macro writes.
        if level == Level::Allow || page.docs.foreign() {
            return;
        }
        let place = match page.docs.find(db, text, &link.range, link.whole) {
            Some((Source::File(file), offset)) => {
                let path = self.workspace.vfs.file_path(file).as_path().map(|p| -> PathBuf { p.to_path_buf().into() });
                path.map(|p| (p, db.file_text(file).text(db).to_string(), offset))
            }
            Some((Source::Included(file), offset)) => Some((file.0.clone(), file.1.clone(), offset)),
            None => None,
        };
        let Some((path, source, offset)) = place else {
            self.gaps.insert(format!("a finding without a place: {message}"));
            return;
        };
        let before = source.get(..offset).unwrap_or(&source);
        let line_start = before.rfind('\n').map_or(0, |i| i + 1);
        let path = path.strip_prefix(&self.workspace.root).unwrap_or(&path).display().to_string();
        let (line, column) = (before.matches('\n').count() + 1, before[line_start..].chars().count() + 1);
        self.findings.insert(Finding { path, line, column, kind, level, message });
    }
}

/// The nodes whose attributes hold at an item, innermost first: the item's, those around it in its file, and the `mod`
/// declarations that reach it.
fn owners(db: &RootDatabase, nodes: &[hir::InFile<SyntaxNode>]) -> Vec<SyntaxNode> {
    let mut out = Vec::new();
    let mut add = |node: &SyntaxNode| {
        for n in node.ancestors() {
            if !out.contains(&n) {
                out.push(n);
            }
        }
    };
    for node in nodes.iter().rev() {
        add(&node.value);
    }
    let file = nodes.first().map(|n| n.file_id.original_file(db).file_id(db));
    let mut module = file.and_then(|f| hir::Semantics::new(db).file_to_module_def(f));
    while let Some(m) = module {
        Item::Module(m).nodes(db).iter().rev().for_each(|n| add(&n.value));
        module = m.parent(db);
    }
    out
}
