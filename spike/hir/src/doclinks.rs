//! nagz#12, experiment 1: rustdoc's `broken_intra_doc_links` and `private_intra_doc_links` on rust-analyzer's name
//! resolution, as rustdoc 1.99.1's `passes/collect_intra_doc_links.rs` decides them:
//!
//! - which items it reads: every documented item with `--document-private-items`; without it, only items reachable
//!   from outside the crate by public paths (re-exports included), as `effective_visibilities().is_exported`;
//! - which Markdown links are intra-doc links (`preprocess_link`: no `/` in a real link, backticks stripped, one `#`
//!   at most, disambiguators `struct@`… and suffixes `()`, `!`, generics stripped, no spaces left, and a shortcut link
//!   without backticks ignored unless it looks like a path);
//! - resolution in the item's scope (the module's own for inner `//!` docs), on `hir::resolve_doc_path_on`, which
//!   follows rustdoc: inherent items, then trait items, then fields;
//! - private: an exported item's docs that link to a local item that isn't exported.
//!
//! What it doesn't model yet: `#[doc(hidden)]` stripping, a disambiguator that names the wrong kind, links in docs a
//! macro writes, and docs of re-exports.

use std::collections::{BTreeSet, HashSet};
use std::path::Path;

use hir::{AsAssocItem, HasVisibility, Semantics};
use ide_db::RootDatabase;
use ide_db::documentation::HasDocs;
use pulldown_cmark::{BrokenLink, CowStr, Event, LinkType, Options, Parser, Tag};
use ra_ap_hir as hir;
use ra_ap_ide_db as ide_db;
use ra_ap_syntax::{AstNode, TextRange, TextSize, ast};
use ra_ap_vfs::{FileId, Vfs};

use crate::Finding;

pub(crate) const BROKEN: &str = "rustdoc::broken_intra_doc_links";
pub(crate) const PRIVATE: &str = "rustdoc::private_intra_doc_links";

/// The items reachable from outside their crate by public paths: what rustdoc documents without
/// `--document-private-items`.
pub(crate) struct Exported {
    defs: HashSet<hir::ModuleDef>,
    /// The workspace's crates: a link to anything else (std, a dependency) is never private.
    krates: HashSet<hir::Crate>,
    /// Binaries: cargo documents them with `--document-private-items`.
    bins: HashSet<hir::Crate>,
    /// Crates whose root says `#![cfg(...)]` that is false here: rustdoc documents nothing in them.
    disabled: HashSet<hir::Crate>,
    /// Per crate name, the features a doc build doesn't turn on (`doc_disabled_features`).
    off: std::collections::HashMap<String, HashSet<String>>,
}

impl Exported {
    pub(crate) fn of(
        sema: &Semantics<'_, RootDatabase>,
        vfs: &Vfs,
        krates: &[hir::Crate],
        off: std::collections::HashMap<String, HashSet<String>>,
    ) -> Self {
        let db = sema.db;
        let mut defs = HashSet::new();
        let mut bins = HashSet::new();
        let mut disabled = HashSet::new();
        for &krate in krates {
            let root_file = krate.root_file(db);
            let path = vfs.file_path(root_file);
            let path = path.as_path().map(|p| p.to_string()).unwrap_or_default();
            if path.ends_with("/main.rs") || path.contains("/src/bin/") {
                bins.insert(krate);
            }
            let tree = sema.parse_guess_edition(root_file);
            let off = ast::HasAttrs::attrs(&tree).any(|a| {
                let Some(ast::Meta::CfgMeta(m)) = a.meta() else { return false };
                m.cfg_predicate().is_some_and(|p| krate.cfg(db).check(&ra_ap_cfg::CfgExpr::parse_from_ast(p)) == Some(false))
            });
            if off {
                disabled.insert(krate);
            }
            // A module in another crate: an entry visible from it is public.
            let Some(foreign) = krate.dependencies(db).first().map(|d| d.krate.root_module(db)) else { continue };
            let root = krate.root_module(db);
            defs.insert(hir::ModuleDef::Module(root));
            let mut stack = vec![root];
            let mut seen = HashSet::new();
            while let Some(m) = stack.pop() {
                if !seen.insert(m) {
                    continue;
                }
                for (_, def) in m.scope(db, Some(foreign)) {
                    let hir::ScopeDef::ModuleDef(def) = def else { continue };
                    if def.module(db).is_none_or(|dm| dm.krate(db) != krate)
                        && !matches!(def, hir::ModuleDef::Module(x) if x.krate(db) == krate)
                    {
                        continue;
                    }
                    defs.insert(def);
                    if let hir::ModuleDef::Module(sub) = def {
                        stack.push(sub);
                    }
                }
            }
        }
        Self { defs, krates: krates.iter().copied().collect(), bins, disabled, off }
    }

    fn module_def(&self, db: &RootDatabase, def: hir::ModuleDef) -> bool {
        match def {
            hir::ModuleDef::EnumVariant(v) => self.defs.contains(&hir::ModuleDef::Adt(hir::Adt::Enum(v.parent_enum(db)))),
            hir::ModuleDef::Function(f) if f.as_assoc_item(db).is_some() => self.assoc(db, f.as_assoc_item(db)),
            hir::ModuleDef::Const(c) if c.as_assoc_item(db).is_some() => self.assoc(db, c.as_assoc_item(db)),
            hir::ModuleDef::TypeAlias(t) if t.as_assoc_item(db).is_some() => self.assoc(db, t.as_assoc_item(db)),
            _ => self.defs.contains(&def),
        }
    }

    fn assoc(&self, db: &RootDatabase, item: Option<hir::AssocItem>) -> bool {
        let Some(item) = item else { return false };
        match item.container(db) {
            hir::AssocItemContainer::Trait(t) => self.defs.contains(&hir::ModuleDef::Trait(t)),
            hir::AssocItemContainer::Impl(i) => {
                let public = i.trait_(db).is_some() || item.visibility(db) == hir::Visibility::Public;
                public && self.impl_(db, i)
            }
        }
    }

    fn impl_(&self, db: &RootDatabase, i: hir::Impl) -> bool {
        match i.self_ty(db).as_adt() {
            Some(adt) => adt.module(db).krate(db) != i.module(db).krate(db) || self.defs.contains(&hir::ModuleDef::Adt(adt)),
            // An impl for a type from elsewhere (a primitive, a reference): documented with the trait.
            None => i
                .trait_(db)
                .is_none_or(|t| t.module(db).krate(db) != i.module(db).krate(db) || self.defs.contains(&hir::ModuleDef::Trait(t))),
        }
    }

    fn field(&self, db: &RootDatabase, f: hir::Field) -> bool {
        let parent = match f.parent_def(db) {
            hir::Variant::Struct(s) => hir::ModuleDef::Adt(hir::Adt::Struct(s)),
            hir::Variant::Union(u) => hir::ModuleDef::Adt(hir::Adt::Union(u)),
            hir::Variant::EnumVariant(v) => return self.module_def(db, hir::ModuleDef::EnumVariant(v)),
        };
        f.visibility(db) == hir::Visibility::Public && self.defs.contains(&parent)
    }

    fn link_target(&self, db: &RootDatabase, def: hir::DocLinkDef) -> Option<bool> {
        let (exported, krate) = match def {
            hir::DocLinkDef::ModuleDef(d) => (self.module_def(db, d), d.module(db).map(|m| m.krate(db))),
            hir::DocLinkDef::Field(f) => (self.field(db, f), Some(f.parent_def(db).module(db).krate(db))),
            hir::DocLinkDef::SelfType(t) => (self.defs.contains(&hir::ModuleDef::Trait(t)), Some(t.module(db).krate(db))),
        };
        krate.is_some_and(|k| self.krates.contains(&k)).then_some(exported)
    }
}

/// One documented item: whether rustdoc reads its docs, and how to resolve a link in them.
#[derive(Clone, Copy)]
enum Item {
    Module(hir::Module),
    Def(hir::ModuleDef),
    Field(hir::Field),
    Impl(hir::Impl),
    Macro(hir::Macro),
}

impl Item {
    fn docs(self, db: &RootDatabase) -> Option<hir::Docs> {
        let docs = match self {
            Self::Module(m) => m.docs_with_rangemap(db),
            Self::Field(f) => f.docs_with_rangemap(db),
            Self::Impl(i) => i.docs_with_rangemap(db),
            Self::Macro(m) => m.docs_with_rangemap(db),
            Self::Def(d) => match d {
                hir::ModuleDef::Module(m) => m.docs_with_rangemap(db),
                hir::ModuleDef::Function(x) => x.docs_with_rangemap(db),
                hir::ModuleDef::Adt(x) => x.docs_with_rangemap(db),
                hir::ModuleDef::EnumVariant(x) => x.docs_with_rangemap(db),
                hir::ModuleDef::Const(x) => x.docs_with_rangemap(db),
                hir::ModuleDef::Static(x) => x.docs_with_rangemap(db),
                hir::ModuleDef::Trait(x) => x.docs_with_rangemap(db),
                hir::ModuleDef::TypeAlias(x) => x.docs_with_rangemap(db),
                hir::ModuleDef::Macro(x) => x.docs_with_rangemap(db),
                hir::ModuleDef::BuiltinType(_) => None,
            },
        };
        docs.map(std::borrow::Cow::into_owned)
    }

    fn resolve(self, db: &RootDatabase, link: &str, ns: Option<hir::Namespace>, inner: hir::IsInnerDoc) -> Option<hir::DocLinkDef> {
        match self {
            Self::Module(m) => m.resolve_doc_path(db, link, ns, inner),
            Self::Field(f) => f.resolve_doc_path(db, link, ns, inner),
            Self::Impl(i) => i.resolve_doc_path(db, link, ns, inner),
            Self::Macro(m) => m.resolve_doc_path(db, link, ns, inner),
            Self::Def(d) => match d {
                hir::ModuleDef::Module(x) => x.resolve_doc_path(db, link, ns, inner),
                hir::ModuleDef::Function(x) => x.resolve_doc_path(db, link, ns, inner),
                hir::ModuleDef::Adt(x) => x.resolve_doc_path(db, link, ns, inner),
                hir::ModuleDef::EnumVariant(x) => x.resolve_doc_path(db, link, ns, inner),
                hir::ModuleDef::Const(x) => x.resolve_doc_path(db, link, ns, inner),
                hir::ModuleDef::Static(x) => x.resolve_doc_path(db, link, ns, inner),
                hir::ModuleDef::Trait(x) => x.resolve_doc_path(db, link, ns, inner),
                hir::ModuleDef::TypeAlias(x) => x.resolve_doc_path(db, link, ns, inner),
                hir::ModuleDef::Macro(x) => x.resolve_doc_path(db, link, ns, inner),
                hir::ModuleDef::BuiltinType(_) => None,
            },
        }
    }

    fn exported(self, db: &RootDatabase, ex: &Exported) -> bool {
        match self {
            Self::Module(m) => ex.module_def(db, hir::ModuleDef::Module(m)),
            Self::Def(d) => ex.module_def(db, d),
            Self::Macro(m) => ex.module_def(db, hir::ModuleDef::Macro(m)),
            Self::Field(f) => ex.field(db, f),
            Self::Impl(i) => ex.impl_(db, i),
        }
    }
}

/// Lints the docs of every item in `files`. `private_items`: as `--document-private-items`.
pub(crate) fn lint(
    sema: &Semantics<'_, RootDatabase>,
    ex: &Exported,
    vfs: &Vfs,
    root: &Path,
    files: &[FileId],
    private_items: bool,
    found: &mut BTreeSet<Finding>,
) {
    let db = sema.db;
    for &file in files {
        let Some(module) = sema.file_to_module_def(file) else { continue };
        let krate = module.krate(db);
        if ex.disabled.contains(&krate) || !ex.krates.contains(&krate) {
            continue;
        }
        let private_items = private_items || ex.bins.contains(&krate);
        let empty = HashSet::new();
        let off = krate.display_name(db).map_or(&empty, |n| ex.off.get(n.crate_name().as_str()).unwrap_or(&empty));
        let mut items = vec![Item::Module(module)];
        let tree = sema.parse_guess_edition(file);
        if cfg_off(sema, tree.syntax(), module, off) {
            continue;
        }
        for n in tree.syntax().descendants() {
            let item = if let Some(x) = ast::Fn::cast(n.clone()) {
                sema.to_def(&x).map(|f| Item::Def(f.into()))
            } else if let Some(x) = ast::Adt::cast(n.clone()) {
                sema.to_def(&x).map(|a| Item::Def(a.into()))
            } else if let Some(x) = ast::Variant::cast(n.clone()) {
                sema.to_def(&x).map(|v| Item::Def(v.into()))
            } else if let Some(x) = ast::Const::cast(n.clone()) {
                sema.to_def(&x).map(|c| Item::Def(c.into()))
            } else if let Some(x) = ast::Static::cast(n.clone()) {
                sema.to_def(&x).map(|s| Item::Def(s.into()))
            } else if let Some(x) = ast::Trait::cast(n.clone()) {
                sema.to_def(&x).map(|t| Item::Def(t.into()))
            } else if let Some(x) = ast::TypeAlias::cast(n.clone()) {
                sema.to_def(&x).map(|t| Item::Def(t.into()))
            } else if let Some(x) = ast::Module::cast(n.clone()) {
                // `mod x;`'s docs are read with its file's.
                if x.item_list().is_some() { sema.to_def(&x).map(Item::Module) } else { None }
            } else if let Some(x) = ast::Macro::cast(n.clone()) {
                sema.to_def(&x).map(Item::Macro)
            } else if let Some(x) = ast::RecordField::cast(n.clone()) {
                sema.to_def(&x).map(Item::Field)
            } else if let Some(x) = ast::TupleField::cast(n.clone()) {
                sema.to_def(&x).map(Item::Field)
            } else if let Some(x) = ast::Impl::cast(n.clone()) {
                sema.to_def(&x).map(Item::Impl)
            } else {
                None
            };
            if item.is_some() && cfg_off(sema, &n, module, off) {
                continue;
            }
            items.extend(item);
            if let Some(u) = ast::Use::cast(n.clone())
                && !cfg_off(sema, &n, module, off)
            {
                lint_use(sema, ex, &u, private_items, file, found, vfs, root);
            }
        }
        for item in items {
            let exported = item.exported(db, ex);
            if !private_items && !exported {
                continue;
            }
            let Some(docs) = item.docs(db) else { continue };
            let fallback = module_fallback(sema, item);
            for link in links(docs.docs()) {
                let pre = match preprocess(&link) {
                    None => continue,
                    Some(Err(why)) => {
                        report(sema, &docs, link.range, fallback, BROKEN, why, found, vfs, root);
                        continue;
                    }
                    Some(Ok(p)) => p,
                };
                let inner = docs.find_ast_range(link.range).map_or(hir::IsInnerDoc::No, |(_, inner)| inner);
                match resolve(db, item, &pre, inner) {
                    None => {
                        let why = format!("unresolved link to `{}`", pre.path);
                        report(sema, &docs, link.range, fallback, BROKEN, why, found, vfs, root);
                    }
                    Some(target) => {
                        if exported && target.is_some_and(|t| ex.link_target(db, t) == Some(false)) {
                            let why = format!("public documentation links to private item `{}`", pre.path);
                            report(sema, &docs, link.range, fallback, PRIVATE, why, found, vfs, root);
                        }
                    }
                }
            }
        }
    }
}

/// A `use`'s docs, resolved in the module that holds it, as rustdoc resolves a re-export's.
#[allow(clippy::too_many_arguments)]
fn lint_use(
    sema: &Semantics<'_, RootDatabase>,
    ex: &Exported,
    u: &ast::Use,
    private_items: bool,
    file: FileId,
    found: &mut BTreeSet<Finding>,
    vfs: &Vfs,
    root: &Path,
) {
    let db = sema.db;
    let Some((md, map)) = use_docs(u) else { return };
    let Some(module) = sema.scope(u.syntax()).map(|s| s.module()) else { return };
    let public = ast::HasVisibility::visibility(u).is_some_and(|v| v.syntax().text() == "pub");
    let exported = public && ex.module_def(db, hir::ModuleDef::Module(module));
    if !private_items && !exported {
        return;
    }
    let source = |at: usize| {
        let i = map.partition_point(|(m, _)| *m <= at).saturating_sub(1);
        map[i].1 + TextSize::try_from(at - map[i].0).unwrap_or_default()
    };
    for link in links(&md) {
        let at = source(usize::from(link.range.start()));
        let pre = match preprocess(&link) {
            None => continue,
            Some(Err(why)) => {
                report_at(sema, file, at, BROKEN, why, found, vfs, root);
                continue;
            }
            Some(Ok(p)) => p,
        };
        match resolve(db, Item::Module(module), &pre, hir::IsInnerDoc::Yes) {
            None => report_at(sema, file, at, BROKEN, format!("unresolved link to `{}`", pre.path), found, vfs, root),
            Some(Some(t)) => {
                if exported && ex.link_target(db, t) == Some(false) {
                    let why = format!("public documentation links to private item `{}`", pre.path);
                    report_at(sema, file, at, PRIVATE, why, found, vfs, root);
                }
            }
            Some(None) => {}
        }
    }
}

/// `None`: unresolved, or ambiguous as rustdoc judges it. `Some(None)`: resolved to something that isn't an item of a
/// crate here (a primitive, `self`).
fn resolve(db: &RootDatabase, item: Item, pre: &Pre, inner: hir::IsInnerDoc) -> Option<Option<hir::DocLinkDef>> {
    let found = match pre.ns {
        Some(ns) => item.resolve(db, &pre.path, Some(ns), inner),
        None => {
            // Every namespace, as rustdoc: two different kinds of item is an ambiguity it reports as a broken link,
            // except a trait and the derive of the same name.
            let all: Vec<hir::DocLinkDef> = [hir::Namespace::Types, hir::Namespace::Values, hir::Namespace::Macros]
                .into_iter()
                .filter_map(|ns| item.resolve(db, &pre.path, Some(ns), inner))
                .collect();
            let mut kinds: Vec<&str> = all.iter().map(|d| kind(db, d)).collect();
            kinds.dedup();
            let derive_and_trait = kinds == ["trait", "derive"];
            if kinds.len() > 1 && !derive_and_trait {
                return None;
            }
            all.into_iter().next()
        }
    };
    let first = pre.path.split("::").next().unwrap_or("");
    match found {
        Some(d) => Some(Some(d)),
        // `self`, `crate`, `super`, `Self` alone name the module or the item itself.
        None if matches!(pre.path.as_str(), "self" | "crate" | "super" | "Self") => Some(None),
        // A primitive and its associated items (`u8`, `str::len`) when no item here has the name: std's, by name.
        None if pre.primitive || is_primitive(first) => {
            let shadowed = item
                .resolve(db, first, Some(hir::Namespace::Types), inner)
                .is_some_and(|d| !matches!(d, hir::DocLinkDef::ModuleDef(hir::ModuleDef::BuiltinType(_))));
            (!shadowed).then_some(None)
        }
        None => None,
    }
}

/// What rustdoc calls an item's kind, for the ambiguity check.
fn kind(db: &RootDatabase, d: &hir::DocLinkDef) -> &'static str {
    match *d {
        hir::DocLinkDef::Field(_) => "field",
        hir::DocLinkDef::SelfType(_) => "trait",
        hir::DocLinkDef::ModuleDef(m) => match m {
            hir::ModuleDef::Module(_) => "module",
            hir::ModuleDef::Function(_) => "function",
            hir::ModuleDef::Adt(hir::Adt::Struct(_)) => "struct",
            hir::ModuleDef::Adt(hir::Adt::Enum(_)) => "enum",
            hir::ModuleDef::Adt(hir::Adt::Union(_)) => "union",
            hir::ModuleDef::EnumVariant(_) => "variant",
            hir::ModuleDef::Const(_) => "constant",
            hir::ModuleDef::Static(_) => "static",
            hir::ModuleDef::Trait(_) => "trait",
            hir::ModuleDef::TypeAlias(_) => "type alias",
            hir::ModuleDef::BuiltinType(_) => "primitive",
            hir::ModuleDef::Macro(mac) => {
                if matches!(mac.kind(db), hir::MacroKind::Derive | hir::MacroKind::DeriveBuiltIn) {
                    "derive"
                } else {
                    "macro"
                }
            }
        },
    }
}

/// Features `cargo doc --workspace` doesn't turn on, by crate name (`simee_android`): a feature of a workspace package
/// that only a dev-dependency enables. rust-analyzer unifies dev-dependencies' features (from `cargo metadata`); a doc
/// build doesn't, so code behind them isn't documented. Read with `cargo metadata --no-deps` (what each package
/// declares) and `cargo tree -e normal,build` (what the build enables).
pub(crate) fn doc_disabled_features(root: &Path) -> std::collections::HashMap<String, HashSet<String>> {
    let run = |args: &[&str]| {
        std::process::Command::new("cargo")
            .args(args)
            .current_dir(root)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default()
    };
    let meta = run(&["metadata", "--format-version", "1", "--no-deps"]);
    let tree = run(&["tree", "--workspace", "-e", "normal,build", "--prefix", "none", "-f", "{p}|{f}"]);
    let mut enabled: std::collections::HashMap<String, HashSet<String>> = std::collections::HashMap::new();
    for line in tree.lines() {
        let Some((p, f)) = line.split_once('|') else { continue };
        let name = p.split_whitespace().next().unwrap_or("").to_owned();
        let feats = f.trim_end_matches(" (*)").split(',').filter(|x| !x.is_empty()).map(str::to_owned);
        enabled.entry(name).or_default().extend(feats);
    }
    declared_features(&meta)
        .into_iter()
        .map(|(name, declared)| {
            let on = enabled.get(&name);
            let off = declared.into_iter().filter(|f| on.is_none_or(|on| !on.contains(f))).collect();
            (name.replace('-', "_"), off)
        })
        .collect()
}

/// Whether a `#[cfg]` on `node`, its items or the `mod` declarations that reach its file is false in a doc build:
/// with the crate's cfg, less `off`'s features.
fn cfg_off(sema: &Semantics<'_, RootDatabase>, node: &ra_ap_syntax::SyntaxNode, module: hir::Module, off: &HashSet<String>) -> bool {
    if off.is_empty() {
        return false;
    }
    let db = sema.db;
    let cfg = module.krate(db).cfg(db);
    let mut chain: Vec<ra_ap_syntax::SyntaxNode> = node.ancestors().collect();
    let mut m = Some(module);
    while let Some(x) = m {
        if let Some(decl) = x.declaration_source(db) {
            chain.extend(decl.value.syntax().ancestors());
        }
        m = x.parent(db);
    }
    chain.iter().filter_map(|n| ast::AnyHasAttrs::cast(n.clone())).any(|owner| {
        ast::HasAttrs::attrs(&owner).any(|a| {
            let Some(ast::Meta::CfgMeta(m)) = a.meta() else { return false };
            let Some(pred) = m.cfg_predicate() else { return false };
            let expr = ra_ap_cfg::CfgExpr::parse_from_ast(pred);
            expr.fold(&|atom| match atom {
                ra_ap_cfg::CfgAtom::KeyValue { key, value } if key.as_str() == "feature" && off.contains(value.as_str()) => false,
                _ => cfg.check_atom(atom),
            }) == Some(false)
        })
    })
}

/// `(package, declared features)` from `cargo metadata`'s JSON.
fn declared_features(meta: &str) -> Vec<(String, Vec<String>)> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(meta) else { return Vec::new() };
    v["packages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| {
            let name = p["name"].as_str()?.to_owned();
            let feats = p["features"].as_object().map(|m| m.keys().cloned().collect()).unwrap_or_default();
            Some((name, feats))
        })
        .collect()
}

fn is_primitive(name: &str) -> bool {
    matches!(
        name,
        "bool"
            | "char"
            | "str"
            | "u8"
            | "u16"
            | "u32"
            | "u64"
            | "u128"
            | "usize"
            | "i8"
            | "i16"
            | "i32"
            | "i64"
            | "i128"
            | "isize"
            | "f16"
            | "f32"
            | "f64"
            | "f128"
            | "array"
            | "slice"
            | "tuple"
            | "unit"
            | "pointer"
            | "reference"
            | "fn"
            | "never"
            | "!"
    )
}

/// Where a link's finding goes: its own place in the docs, or `at` when rustdoc reports it at the item instead.
#[allow(clippy::too_many_arguments)]
fn report(
    sema: &Semantics<'_, RootDatabase>,
    docs: &hir::Docs,
    range: TextRange,
    at: Option<hir::FileRange>,
    lint: &'static str,
    message: String,
    found: &mut BTreeSet<Finding>,
    vfs: &Vfs,
    root: &Path,
) {
    let range = match at {
        Some(at) => at,
        None => {
            let Some((at, _)) = docs.find_ast_range(range) else { return };
            at.original_node_file_range_rooted(sema.db)
        }
    };
    report_at(sema, range.file_id.file_id(sema.db), range.range.start(), lint, message, found, vfs, root);
}

#[allow(clippy::too_many_arguments)]
fn report_at(
    sema: &Semantics<'_, RootDatabase>,
    file: FileId,
    offset: TextSize,
    lint: &'static str,
    message: String,
    found: &mut BTreeSet<Finding>,
    vfs: &Vfs,
    root: &Path,
) {
    let _ = sema;
    let path = vfs.file_path(file);
    let Some(path) = path.as_path() else { return };
    let path: &Path = path.as_ref();
    let Ok(rel) = path.strip_prefix(root) else { return };
    let Ok(text) = std::fs::read_to_string(path) else { return };
    let offset = usize::from(offset).min(text.len());
    let before = &text[..offset];
    let line = before.matches('\n').count() + 1;
    let col = offset - before.rfind('\n').map_or(0, |i| i + 1) + 1;
    found.insert((rel.display().to_string(), line as u32, col as u32, lint, message));
}

/// rustdoc reports a link in an outline module's docs at its `mod` declaration when the docs come from both files
/// (`/// ...` on `mod x;` and `//!` in `x.rs`): their spans can't be joined.
fn module_fallback(sema: &Semantics<'_, RootDatabase>, item: Item) -> Option<hir::FileRange> {
    let Item::Module(m) = item else { return None };
    let decl = m.declaration_source(sema.db)?;
    if decl.value.item_list().is_some() || ast::HasAttrs::doc_comments(&decl.value).next().is_none() {
        return None;
    }
    let mut range = sema.original_range(decl.value.syntax());
    if let Some(first) = decl.value.syntax().children_with_tokens().find(|e| {
        !matches!(e.kind(), ra_ap_syntax::SyntaxKind::ATTR | ra_ap_syntax::SyntaxKind::WHITESPACE | ra_ap_syntax::SyntaxKind::COMMENT)
    }) {
        range.range = TextRange::new(first.text_range().start(), range.range.end());
    }
    Some(range)
}

/// Docs on a `use` (a re-export's), which hir keeps no docs for: the `///` lines, and each line's offset in the
/// Markdown and in the file.
fn use_docs(u: &ast::Use) -> Option<(String, Vec<(usize, TextSize)>)> {
    let mut md = String::new();
    let mut map = Vec::new();
    for c in ast::HasAttrs::doc_comments(u) {
        let Some(tok) = c.outer_doc_comment_token() else { continue };
        let text = tok.text();
        let Some(body) = text.strip_prefix("///") else { continue };
        map.push((md.len(), tok.text_range().start() + TextSize::from(3)));
        md.push_str(body);
        md.push('\n');
    }
    (!md.is_empty()).then_some((md, map))
}

/// A link in Markdown, as rustdoc's `markdown_links` sees it.
#[derive(Debug, PartialEq)]
pub(crate) struct Link {
    pub(crate) kind: LinkType,
    pub(crate) link: String,
    pub(crate) range: TextRange,
}

/// The links in `md`, with rustdoc's Markdown options; a reference that is defined nowhere (`[Foo]`, `[Foo][]`,
/// `[x][Foo]`) is a link to its own text, as rustdoc's broken-link callback makes it.
pub(crate) fn links(md: &str) -> Vec<Link> {
    let opts = Options::ENABLE_TABLES
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_SMART_PUNCTUATION;
    let mut callback = |l: BrokenLink<'_>| Some((CowStr::from(l.reference.into_string()), CowStr::from("")));
    let mut out = Vec::new();
    for (event, range) in Parser::new_with_broken_link_callback(md, opts, Some(&mut callback)).into_offset_iter() {
        if let Event::Start(Tag::Link { link_type, dest_url, .. }) = event {
            let start = TextSize::try_from(range.start).unwrap_or_default();
            let end = TextSize::try_from(range.end).unwrap_or_default();
            out.push(Link { kind: link_type, link: dest_url.into_string(), range: TextRange::new(start, end) });
        }
    }
    out
}

/// A link rustdoc resolves: its path, and the namespace a disambiguator names.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Pre {
    pub(crate) path: String,
    pub(crate) ns: Option<hir::Namespace>,
    pub(crate) primitive: bool,
}

/// rustdoc's `preprocess_link`: `None` for a link that isn't an intra-doc link, `Some(Err)` for one that is and is
/// malformed.
pub(crate) fn preprocess(l: &Link) -> Option<Result<Pre, String>> {
    let unknown = matches!(l.kind, LinkType::ShortcutUnknown | LinkType::CollapsedUnknown | LinkType::ReferenceUnknown);
    let can_be_url = !unknown;
    if l.link.is_empty() || (can_be_url && l.link.contains('/')) {
        return None;
    }
    let stripped = l.link.replace('`', "");
    let mut parts = stripped.split('#');
    let link = parts.next().unwrap_or("").trim();
    if link.is_empty() {
        return None;
    }
    let _fragment = parts.next();
    if parts.next().is_some() {
        return Some(Err("unresolved link: multiple anchors".into()));
    }
    let (ns, primitive, path) = match disambiguate(link) {
        Ok(Some((ns, prim, path))) => (ns, prim, path.trim()),
        Ok(None) => (None, false, link),
        Err(e) => {
            let ignore = can_be_url && link.contains(|c: char| !(c.is_alphanumeric() || ":_<>, !*&;@()".contains(c)));
            return if ignore { None } else { Some(Err(e)) };
        }
    };
    let shortcut = l.kind == LinkType::ShortcutUnknown;
    let ignore_urllike = can_be_url || (shortcut && !l.link.contains('`'));
    if ignore_urllike && path.contains(|c: char| !(c.is_alphanumeric() || ":_<>, !*&;".contains(c))) {
        return None;
    }
    if shortcut
        && let Some(rest) = l.link.strip_prefix('!')
        && !rest.is_empty()
        && rest.chars().all(|c| c.is_ascii_alphabetic())
    {
        return None;
    }
    let path = match strip_generics(path) {
        Some(p) => p,
        None => return Some(Err(format!("unresolved link to `{path}`: malformed generics"))),
    };
    if path.contains(' ') {
        return None;
    }
    Some(Ok(Pre { path, ns, primitive }))
}

type Disambiguated<'a> = Option<(Option<hir::Namespace>, bool, &'a str)>;

/// rustdoc's `Disambiguator::from_str`: the namespace and whether it names a primitive.
fn disambiguate(link: &str) -> Result<Disambiguated<'_>, String> {
    use hir::Namespace::{Macros, Types, Values};
    const SUFFIXES: [(&str, hir::Namespace); 5] = [("!()", Macros), ("!{}", Macros), ("![]", Macros), ("()", Values), ("!", Macros)];
    if let Some(idx) = link.find('@') {
        let (prefix, rest) = link.split_at(idx);
        let (ns, prim) = match prefix {
            "struct" | "enum" | "trait" | "union" | "module" | "mod" | "type" | "tyalias" | "typealias" => (Types, false),
            "prim" | "primitive" => (Types, true),
            "const" | "constant" | "static" | "function" | "fn" | "method" | "field" | "variant" | "value" => (Values, false),
            "derive" | "macro" => (Macros, false),
            _ => return Err(format!("unknown disambiguator `{prefix}`")),
        };
        let ns = if prefix == "variant" { None } else { Some(ns) };
        for (suffix, sns) in SUFFIXES {
            if let Some(p) = rest.strip_suffix(suffix) {
                if ns.is_some_and(|n| n != sns) {
                    return Err(format!("unmatched disambiguator `{prefix}` and suffix `{suffix}`"));
                } else if p.len() > 1 {
                    return Ok(Some((ns, prim, &p[1..])));
                }
            }
        }
        return Ok(Some((ns, prim, &rest[1..])));
    }
    for (suffix, ns) in SUFFIXES {
        if let Some(p) = link.strip_suffix(suffix)
            && !p.is_empty()
        {
            return Ok(Some((Some(ns), false, p)));
        }
    }
    Ok(None)
}

/// rustdoc's `strip_generics_from_path`, in outline: drops every `<…>`; `None` when they don't balance.
fn strip_generics(path: &str) -> Option<String> {
    if !path.contains(['<', '>']) {
        return Some(path.to_owned());
    }
    let mut out = String::new();
    let mut depth = 0u32;
    for c in path.chars() {
        match c {
            '<' => depth += 1,
            '>' => depth = depth.checked_sub(1)?,
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    (depth == 0 && !out.is_empty()).then(|| out.trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pre(md: &str) -> Vec<Option<Result<Pre, String>>> {
        links(md).iter().map(preprocess).collect()
    }

    fn ok(path: &str, ns: Option<hir::Namespace>) -> Option<Result<Pre, String>> {
        Some(Ok(Pre { path: path.into(), ns, primitive: false }))
    }

    #[test]
    fn finds_links_rustdoc_finds() {
        assert_eq!(pre("See [`Foo`] and [Bar]."), vec![ok("Foo", None), ok("Bar", None)]);
        assert_eq!(pre("[text](crate::a::B) [x][`c::D`]"), vec![ok("crate::a::B", None), ok("c::D", None)]);
        assert_eq!(pre("`[NotALink]` and\n\n```\n[nor]\n```\n"), vec![]);
    }

    #[test]
    fn skips_what_isnt_an_intra_doc_link() {
        assert_eq!(pre("[site](https://x.org/a) [#anchor](#frag) [a b] [1, 2] [!NOTE]"), vec![None, None, None, None, None]);
        // A defined reference is a real link.
        assert_eq!(pre("[web]\n\n[web]: https://example.com/\n"), vec![None]);
    }

    #[test]
    fn reads_disambiguators_and_suffixes() {
        use hir::Namespace::{Macros, Types, Values};
        assert_eq!(
            pre("[`struct@Foo`] [`fn@bar`] [`baz()`] [`m!`] [`macro@n`]"),
            vec![ok("Foo", Some(Types)), ok("bar", Some(Values)), ok("baz", Some(Values)), ok("m", Some(Macros)), ok("n", Some(Macros)),]
        );
        assert_eq!(pre("[`Vec<T>`] [`Option<Vec<u8>>::map`]"), vec![ok("Vec", None), ok("Option::map", None)]);
        assert!(matches!(pre("[`bogus@x`]").as_slice(), [Some(Err(_))]));
        assert!(matches!(pre("[`a<b`]").as_slice(), [Some(Err(_))]));
        assert!(matches!(pre("[`a#b#c`]").as_slice(), [Some(Err(_))]));
    }
}
