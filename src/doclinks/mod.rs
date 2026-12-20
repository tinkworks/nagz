//! `rustdoc::broken_intra_doc_links` and `rustdoc::private_intra_doc_links` for a workspace, with the answer rustdoc
//! 1.100.1 gives on `cargo doc --workspace --no-deps`, from rust-analyzer's name resolution (`ra_ap_hir`). Only in a
//! build with the `types` feature (README, "Doc links").
//!
//! - `load`: the workspace as a doc build sees it;
//! - `items`: which items' docs rustdoc reads;
//! - `links`: which Markdown links are intra-doc links;
//! - `resolve`: what a link names;
//! - `levels`: what `Cargo.toml`, `RUSTDOCFLAGS` and attributes make of a finding.
//!
//! rust-analyzer goes on with what it can load. This doesn't: a workspace that doesn't load is an [`Error`], and what
//! can't be resolved in one that does is in [`Report::gaps`].

mod items;
mod levels;
mod links;
mod load;
mod resolve;

use crate::Level;
use items::{Item, Seen};
use links::{Dis, DocPath, Ns};
use ra_ap_hir as hir;
use ra_ap_hir_def::nameres::assoc::{ImplItems, TraitItems};
use ra_ap_hir_def::nameres::diagnostics::{DefDiagnostic, DefDiagnosticKind};
use ra_ap_hir_expand::{MacroCallId, resolve_span};
use ra_ap_ide_db::RootDatabase;
use ra_ap_ide_db::base_db::SourceDatabase;
use ra_ap_syntax::{AstNode, AstToken, SyntaxKind, SyntaxNode, TextRange, TextSize, ast};
use ra_ap_vfs::{FileId, Vfs};
use resolve::{At, Found, Res, Resolver};
use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};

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
    /// An option that names nothing.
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

/// Checks the doc links of the workspace that `root` is in.
///
/// # Errors
/// The workspace can't be loaded, or `options` names a package it doesn't have.
pub fn check_doc_links(root: &Path, options: &Options) -> Result<Report, Error> {
    let root = std::fs::canonicalize(root).map_err(|e| Error::Load(format!("{}: {e}", root.display())))?;
    let args = rustdoc_args(&root)?;
    let workspace = load::load(&root, &options.packages, &args)?;
    let private_items = options.private_items || args.iter().any(|a| a == "--document-private-items");
    hir::attach_db(&workspace.db, || check(&workspace, private_items))
}

/// The arguments cargo gives rustdoc: `CARGO_ENCODED_RUSTDOCFLAGS`, else `RUSTDOCFLAGS`, else `build.rustdocflags` in the
/// nearest `.cargo/config.toml` that has it.
fn rustdoc_args(root: &Path) -> Result<Vec<String>, Error> {
    let words = |text: &str| text.split_whitespace().map(str::to_owned).collect();
    if let Ok(flags) = std::env::var("CARGO_ENCODED_RUSTDOCFLAGS") {
        return Ok(flags.split('\x1f').filter(|f| !f.is_empty()).map(str::to_owned).collect());
    }
    if let Ok(flags) = std::env::var("RUSTDOCFLAGS") {
        return Ok(words(&flags));
    }
    for dir in root.ancestors() {
        let path = dir.join(".cargo/config.toml");
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        let table: toml::Table = text.parse().map_err(|e| Error::Load(format!("{}: {e}", path.display())))?;
        match table.get("build").and_then(|b| b.get("rustdocflags")) {
            Some(toml::Value::String(s)) => return Ok(words(s)),
            Some(toml::Value::Array(a)) => return Ok(a.iter().filter_map(toml::Value::as_str).map(str::to_owned).collect()),
            _ => {}
        }
    }
    Ok(Vec::new())
}

fn check(workspace: &load::Workspace, private_items: bool) -> Result<Report, Error> {
    let db = &workspace.db;
    let resolver = Resolver::new(db);
    let mut report = Report::default();
    let mut findings = BTreeSet::new();
    for krate in &workspace.crates {
        let cut_off = cut_off(db, krate.krate);
        let Some(seen) = Seen::of(db, krate.krate, krate.bin, private_items) else {
            return Err(Error::Load("a crate without `core`: the standard library isn't loaded".into()));
        };
        report.crates += 1;
        let mut gaps = BTreeSet::new();
        unresolved(db, workspace, krate.krate, &mut gaps);
        report.gaps.extend(gaps);
        let mut reporter =
            Reporter { db, vfs: &workspace.vfs, root: &workspace.root, krate, findings: &mut findings, gaps: &mut report.gaps, cut_off };
        for item in seen.items(db) {
            if cut_off.is_some() && item != Item::Module(krate.krate.root_module(db)) {
                continue;
            }
            let Some(docs) = item.docs(db) else { continue };
            report.items += 1;
            report.links += check_item(db, &resolver, &seen, item, docs, &mut reporter);
        }
    }
    report.findings = findings.into_iter().collect();
    Ok(report)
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
fn unresolved(db: &RootDatabase, workspace: &load::Workspace, krate: hir::Crate, gaps: &mut BTreeSet<String>) {
    let at = |file: hir::HirFileId| {
        let path = workspace.vfs.file_path(file.original_file(db).file_id(db)).to_string();
        let root = workspace.root.display().to_string();
        path.strip_prefix(&root).map_or(path.clone(), |p| p.trim_start_matches('/').to_owned())
    };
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
            // Code a `cfg` takes out, and errors that leave every name in place.
            _ => return,
        });
    };
    let mut expanded: Vec<MacroCallId> = Vec::new();
    hir::crate_def_map(db, krate.into()).diagnostics().iter().for_each(&mut add);
    for module in krate.modules(db) {
        let id = hir::ModuleId::from(module);
        let scope = &id.def_map(db)[id].scope;
        expanded.extend(scope.all_macro_calls());
        for i in scope.impls() {
            let (items, diagnostics) = ImplItems::of(db, i);
            expanded.extend(items.macro_calls().map(|(_, call)| call));
            diagnostics.iter().for_each(&mut add);
        }
        for def in module.declarations(db) {
            if let hir::ModuleDef::Trait(t) = def {
                let (items, diagnostics) = TraitItems::query_with_diagnostics(db, t.into());
                expanded.extend(items.macro_calls().map(|(_, call)| call));
                diagnostics.iter().for_each(&mut add);
            }
        }
    }
    gaps.append(&mut known);
    for call in expanded {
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

/// A `#[doc = ".."]` or a doc comment.
struct Fragment {
    at: hir::InFile<TextRange>,
    /// `///`, not `#[doc]`.
    comment: bool,
    inner: bool,
    /// The file an `include_str!` reads.
    included: Option<PathBuf>,
}

fn fragments(db: &RootDatabase, krate: hir::Crate, nodes: &[hir::InFile<SyntaxNode>], vfs: &Vfs) -> Vec<Fragment> {
    let mut out = Vec::new();
    for node in nodes {
        let Some(owner) = ast::AnyHasAttrs::cast(node.value.clone()) else { continue };
        for attr in ast::attrs_with_doc_including_inner(&owner) {
            let value = match &attr {
                ast::AnyAttr::DocComment(_) => None,
                ast::AnyAttr::Attr(a) => {
                    let value = a.meta().and_then(|m| m.skip_cfg_attrs().into_iter().find_map(|m| doc_value(&m)));
                    if value.is_none() {
                        continue;
                    }
                    value
                }
            };
            let dir = || {
                let file = vfs.file_path(node.file_id.original_file(db).file_id(db));
                file.as_path().and_then(|p| p.parent()).map(|p| -> PathBuf { p.to_path_buf().into() })
            };
            let included = value.as_ref().and_then(|v| included(db, krate, v)).and_then(|p| Some(dir()?.join(p)));
            out.push(Fragment {
                at: hir::InFile::new(node.file_id, attr.syntax().text_range()),
                comment: value.is_none(),
                inner: attr.kind().is_inner(),
                included,
            });
        }
    }
    out
}

/// The value in `doc = value`.
fn doc_value(meta: &ast::Meta) -> Option<ast::Expr> {
    let ast::Meta::KeyValueMeta(m) = meta else { return None };
    m.path().filter(|p| p.syntax().text() == "doc").and_then(|_| m.expr())
}

/// The path in `include_str!(..)`: a string, or a `concat!` of strings and `env!`s.
fn included(db: &RootDatabase, krate: hir::Crate, value: &ast::Expr) -> Option<PathBuf> {
    let ast::Expr::MacroExpr(call) = value else { return None };
    let call = call.macro_call()?;
    let name = call.path()?.segment()?.name_ref()?;
    if name.text() != "include_str" {
        return None;
    }
    let env = ra_ap_ide_db::base_db::Crate::from(krate).env(db);
    let mut path = String::new();
    let mut word = String::new();
    for token in call.token_tree()?.syntax().descendants_with_tokens().filter_map(ra_ap_syntax::NodeOrToken::into_token) {
        if token.kind() == SyntaxKind::IDENT {
            token.text().clone_into(&mut word);
        } else if let Some(text) = ast::String::cast(token) {
            let text = text.value().ok()?;
            path.push_str(&if word == "env" { env.get(&text)? } else { text.into_owned() });
            word.clear();
        }
    }
    (!path.is_empty()).then(|| PathBuf::from(path))
}

/// Checks the links in one item's docs; how many intra-doc links they have.
fn check_item(db: &RootDatabase, resolver: &Resolver<'_>, seen: &Seen, item: Item, docs: &hir::Docs, reporter: &mut Reporter<'_>) -> usize {
    let text = docs.docs();
    if !text.contains('[') {
        return 0;
    }
    let nodes = item.nodes(db);
    let fragments = fragments(db, seen.krate(), &nodes, reporter.vfs);
    let Some(mut module) = item.module(db) else { return 0 };
    if let Item::Module(m) = item
        && fragments.first().is_some_and(|f| !f.inner)
    {
        // `/// docs` above a `mod` are written outside it.
        module = m.parent(db).unwrap_or(m);
    }
    let at = At { item, module };
    let mut failed = HashSet::new();
    let mut count = 0;
    for link in links::links(text) {
        let Some(path) = links::preprocess(&link) else { continue };
        count += 1;
        let found = match path {
            Err(why) => Some((Kind::Broken, why)),
            Ok(path) => {
                // rustdoc reports one definition (`[x]: path`) of a broken path per item.
                let defined = matches!(link.kind, pulldown_cmark::LinkType::Reference | pulldown_cmark::LinkType::Shortcut);
                let found = judge(db, resolver, seen, at, &path, &link.dest);
                if defined && matches!(found, Some((Kind::Broken, _))) && !failed.insert(path) {
                    continue;
                }
                found
            }
        };
        if let Some((kind, message)) = found {
            reporter.report(&nodes, &fragments, docs, &link, kind, message);
        }
    }
    count
}

/// What rustdoc says about a link: nothing when it is fine.
fn judge(db: &RootDatabase, resolver: &Resolver<'_>, seen: &Seen, at: At, link: &DocPath, written: &str) -> Option<(Kind, String)> {
    let path = link.path.as_str();
    let mut dis = link.dis;
    let broken = |why: String| Some((Kind::Broken, why));
    let mut found = match dis {
        Some(d) => resolver.resolve(at, path, d.ns(), dis),
        None => every_namespace(db, resolver, at, path),
    };
    if found.is_empty() {
        return broken(format!("unresolved link to `{path}`"));
    }
    if found.len() > 1 && descriptions(db, &found).len() < 2 {
        found.truncate(1);
    }
    if link.fragment.is_some() && found.iter().any(|f| f.on_page) {
        return broken(format!("`{written}` contains an anchor, but links to {}s are already anchored", found[0].descr(db)));
    }
    if found.len() > 1 {
        found.retain(|f| linkable(db, seen, f));
        match descriptions(db, &found).as_slice() {
            [] => return broken(format!("all items matching `{path}` are private or doc(hidden)")),
            [_] if found.len() == 1 => dis = None,
            [_] => return None,
            all => return broken(format!("`{path}` is both {}", all.join(" and "))),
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
    (exported == Some(false) && seen.exported(db, at.item))
        .then(|| (Kind::Private, format!("public documentation for `{}` links to private item `{path}`", at.item.name(db))))
}

/// A link without a disambiguator: everything it names in any namespace, but not the derive macro beside a trait.
fn every_namespace(db: &RootDatabase, resolver: &Resolver<'_>, at: At, path: &str) -> Vec<Found> {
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
    if seen.local_def_exported(db, page).is_some() { seen.has_page(db, page) } else { resolve::foreign_public(db, page) }
}

/// rustdoc's `verify_disambiguator`: whether the item is of the kind the link says.
fn agrees(found: Found, dis: Option<Dis>, db: &RootDatabase) -> bool {
    let is = found.descr(db);
    match dis {
        None | Some(Dis::Namespace(_)) => true,
        Some(Dis::Primitive) => matches!(found.res, Res::Primitive(_)) && !found.on_page,
        Some(Dis::Kind("function")) => matches!(is, "function" | "associated function"),
        Some(Dis::Kind("constant")) => matches!(is, "constant" | "associated constant"),
        Some(Dis::Kind(kind)) => is == kind,
    }
}

/// Turns a link into a finding: its place in a file, and its level there.
struct Reporter<'a> {
    db: &'a RootDatabase,
    vfs: &'a Vfs,
    root: &'a PathBuf,
    krate: &'a load::Crate,
    findings: &'a mut BTreeSet<Finding>,
    gaps: &'a mut Vec<String>,
    /// Where the crate ends, for one whose root has a false `#![cfg]`.
    cut_off: Option<TextSize>,
}

impl Reporter<'_> {
    fn report(
        &mut self,
        nodes: &[hir::InFile<SyntaxNode>],
        fragments: &[Fragment],
        docs: &hir::Docs,
        link: &links::Link,
        kind: Kind,
        message: String,
    ) {
        let db = self.db;
        let level = levels::level_at(kind, &owners(db, nodes), self.krate.krate.cfg(db), &self.krate.flags);
        if level == Level::Allow {
            return;
        }
        let text = docs.docs();
        let start = link.range.start + text[link.range.clone()].find(|c| c != ' ' && c != '`').unwrap_or(0);
        // To the end of its line: a link over two lines of comments has the comment marks in between in the source.
        let needle = text[start..link.range.end.max(start)].lines().next().unwrap_or("");
        match self.place(fragments, docs, link, start, needle) {
            Some(Place::In(file, offset, _)) => {
                let path = self.vfs.file_path(file).as_path().map(|p| -> PathBuf { p.to_path_buf().into() });
                let Some(path) = path else {
                    self.gaps.push(format!("a finding in a file without a path: {message}"));
                    return;
                };
                if self.cut_off.is_none_or(|c| offset < c) {
                    self.add(&path, db.file_text(file).text(db), usize::from(offset), kind, level, message);
                }
            }
            Some(Place::Included(path, source, offset)) => self.add(&path, &source, offset, kind, level, message),
            // rustc doesn't lint what another crate's macro writes.
            Some(Place::ForeignMacro) => {}
            None => self.gaps.push(format!("a finding without a place: {message}")),
        }
    }

    fn add(&mut self, path: &Path, source: &str, offset: usize, kind: Kind, level: Level, message: String) {
        let before = &source[..offset.min(source.len())];
        let line_start = before.rfind('\n').map_or(0, |i| i + 1);
        self.findings.insert(Finding {
            path: path.strip_prefix(self.root).unwrap_or(path).display().to_string(),
            line: before.matches('\n').count() + 1,
            column: before[line_start..].chars().count() + 1,
            kind,
            level,
            message,
        });
    }

    /// Where rustdoc points: the link in the source, or the item's first doc comment when it can't tell which text the
    /// link came from.
    fn place(&self, fragments: &[Fragment], docs: &hir::Docs, link: &links::Link, start: usize, needle: &str) -> Option<Place> {
        let first = fragments.first()?;
        let text = docs.docs();
        // `/// docs` on `mod x;` and `//! docs` in its file have no span together.
        let one_file = fragments.iter().all(|f| f.at.file_id == first.at.file_id);
        let comments = fragments.iter().all(|f| f.comment);
        let certain = one_file && (comments || fragments.len() == 1 || text.matches(&text[link.range.clone()]).count() == 1);
        if !certain {
            return Some(self.in_source(first, first.at.value.start(), ""));
        }
        let range = TextRange::at(TextSize::try_from(start).ok()?, TextSize::from(1));
        if let Some((at, _)) = docs.find_ast_range(range) {
            let fragment = fragments.iter().find(|f| f.at.file_id == at.file_id && f.at.value.contains(at.value.start()))?;
            return Some(self.in_source(fragment, at.value.start(), needle));
        }
        for path in fragments.iter().filter_map(|f| f.included.as_ref()) {
            let Some((path, source)) = path.canonicalize().ok().and_then(|p| Some((p.clone(), std::fs::read_to_string(p).ok()?))) else {
                continue;
            };
            let same = fragments.len() == 1 && source.get(start..).is_some_and(|s| s.starts_with(needle));
            if let Some(offset) = if same { Some(start) } else { only(&source, needle) } {
                return Some(Place::Included(path, source, offset));
            }
        }
        // What an attribute macro gives back has no map to its source; its tokens know their comment.
        let written = fragments.iter().filter(|f| matches!(f.at.file_id, hir::HirFileId::MacroFile(_)));
        let mut places = written.map(|f| self.in_source(f, f.at.value.start(), needle));
        let exact = places.find(|p| !matches!(p, Place::In(_, _, false)));
        Some(exact.unwrap_or_else(|| self.in_source(first, first.at.value.start(), "")))
    }

    /// `offset` in the file of `fragment`, or, when a macro wrote that, where the text is that the macro was given or
    /// has: the place of `needle` in it.
    fn in_source(&self, fragment: &Fragment, offset: TextSize, needle: &str) -> Place {
        let db = self.db;
        let file = match fragment.at.file_id {
            hir::HirFileId::FileId(file) => return Place::In(file.file_id(db), offset, true),
            hir::HirFileId::MacroFile(file) => file,
        };
        let spans = file.expansion_span_map(db);
        let hash = spans.span_at(fragment.at.value.start());
        if let Some(expansion) = hash.ctx.outer_expn(db)
            && MacroCallId::from(expansion).loc(db).def.krate != self.krate.krate.into()
        {
            return Place::ForeignMacro;
        }
        let token = resolve_span(db, spans.span_at(offset));
        let file = token.file_id.file_id(db);
        let within = only(&db.file_text(file).text(db)[token.range], needle).and_then(|i| TextSize::try_from(i).ok());
        Place::In(file, token.range.start() + within.unwrap_or_default(), within.is_some())
    }
}

/// Where a finding is.
enum Place {
    /// And whether it is the link, not only the docs it is in.
    In(FileId, TextSize, bool),
    /// In a file of docs: its path, its text and the offset.
    Included(PathBuf, String, usize),
    ForeignMacro,
}

/// Where `needle` is in `text`, when it is there once.
fn only(text: &str, needle: &str) -> Option<usize> {
    let at = text.find(needle).filter(|_| !needle.is_empty())?;
    (text.rfind(needle) == Some(at)).then_some(at)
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
