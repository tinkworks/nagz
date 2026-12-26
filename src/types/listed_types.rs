//! `disallowed_types`, ported from clippy 1.100.1's `disallowed_types.rs`: a type, a bound or a `use` of one item that names something of
//! clippy.toml's `disallowed-types`.
//!
//! Clippy looks at rustc's types as they are written, and compares what each names. So an alias of a `use` hides nothing, and a `type` is
//! another item than what it stands for. What this asks is only what a path names, which needs no inference:
//!
//! - a type, wherever one is, but for the trait of an `impl` and of `<T as Trait>`;
//! - the type before the last names of a path, as in `Vec::new`. An `Enum::Variant` and a `Trait::function` are paths of an item to rustc, and
//!   have none;
//! - `<T as Trait>::Name` for an associated type. Of `T::Name` clippy has no answer, and says nothing;
//! - a `use` of one item. Clippy leaves those in a `{ .. }` alone.
//!
//! What the configured paths name is in [`super::disallowed`], and so is where a finding in what a macro makes is.

use super::bodies::{Found, Verdict};
use super::disallowed::{Items, Paths, Said, Wanted, place, with_dollar, written};
use super::made::Of;
use super::spans::{At, Expansion, Spans, tokens};
use super::{cfgs_on, one_item};
use crate::modtree::attr_text;
use crate::syntax::is_trait_of;
use crate::{Lint, source};
use ra_ap_hir_def::expr_store::{ExprOrPatSource, ExpressionStore, HygieneId, StoreVisitor, path::Path as HirPath};
use ra_ap_hir_def::hir::type_ref::{TypeRef, TypeRefId};
use ra_ap_hir_def::hir::{Expr, ExprId, Pat, PatId};
use ra_ap_hir_def::nameres::{DefMap, ModuleData, ModuleSource};
use ra_ap_hir_def::resolver::{HasResolver, ResolveValueResult, Resolver, TypeNs};
use ra_ap_hir_def::{AssocItemId, HasModule, Lookup as _, ModuleDefId, TraitId};
use ra_ap_hir_expand::mod_path::ModPath;
use ra_ap_hir_expand::{HirFileId, InFile};
use ra_ap_ide_db::RootDatabase;
use ra_ap_ide_db::base_db::Crate;
use ra_ap_syntax::ast::HasVisibility;
use ra_ap_syntax::{AstNode, SyntaxKind, SyntaxNode, SyntaxToken, TextRange, ast};
use std::collections::{HashMap, HashSet};

const LINT: Lint = Lint::DisallowedTypes;

/// What a path has of a type.
enum Named {
    /// This many of its last names are of something else, and what is before them is this type.
    Type(ModuleDefId, usize),
    /// None that clippy asks for.
    Nothing,
    /// rust-analyzer can't tell.
    NoAnswer,
}

/// Puts what the lint has to say of the types and paths of `of` in `out`.
pub(super) fn read(of: &Of<'_>, items: &Items, wanted: &Wanted, out: &mut Found) {
    if wanted.types.names.is_empty() {
        return;
    }
    // A `use` in a block may give a type any name, for what is in the items of the block too.
    let has_items = of.body.blocks(of.db).next().is_some() || of.def.module(of.db).block(of.db).is_some();
    let may_name = |path: &HirPath| has_items || path.segments().iter().any(|segment| wanted.types.names.contains(segment.name.as_str()));
    let reader = Reader { of, items, wanted, scopes: Scopes::of(of.body) };
    for (id, ty) in of.body.types.iter() {
        let TypeRef::Path(path) = ty else { continue };
        if !may_name(path) {
            continue;
        }
        // What lowering made up has no syntax.
        let Ok(source) = of.map.type_syntax(id) else { continue };
        let node = source.map(|ptr| ptr.to_node(&source.file_id.parse_or_expand(of.db)).syntax().clone());
        if node.value.kind() == SyntaxKind::PATH_TYPE && !is_trait_of(&node.value) {
            reader.path(path, &node, reader.scopes.types.get(&id).copied(), Reader::of_type, out);
        }
    }
    if of.body.expr_roots().next().is_none() {
        return;
    }
    for (id, expr) in of.body.exprs() {
        let (Expr::Path(path) | Expr::RecordLit { path, .. }) = expr else { continue };
        let Some(source) = of.map.expr_syntax(id).ok().filter(|_| may_name(path)) else { continue };
        match expr {
            Expr::Path(_) => {
                let hygiene = of.body.expr_path_hygiene(id);
                reader.path(path, &reader.node(&source), Some(id), |r, at, path| r.of_value(at, path, hygiene), out);
            }
            _ => reader.path(path, &reader.node(&source), Some(id), Reader::of_struct, out),
        }
    }
    for (id, pat) in of.body.pats() {
        let (Pat::Path(path) | Pat::TupleStruct { path, .. } | Pat::Record { path, .. }) = pat else { continue };
        let Some(source) = of.map.pat_syntax(id).ok().filter(|_| may_name(path)) else { continue };
        let scope = reader.scopes.pats.get(&id).copied();
        match pat {
            Pat::Path(_) | Pat::TupleStruct { .. } => {
                let hygiene = of.body.pat_path_hygiene(id);
                reader.path(path, &reader.node(&source), scope, |r, at, path| r.of_value(at, path, hygiene), out);
            }
            _ => reader.path(path, &reader.node(&source), scope, Reader::of_struct, out),
        }
    }
}

struct Reader<'a> {
    of: &'a Of<'a>,
    items: &'a Items,
    wanted: &'a Wanted,
    scopes: Scopes,
}

impl Reader<'_> {
    fn node(&self, source: &ExprOrPatSource) -> InFile<SyntaxNode> {
        source.map(|ptr| ptr.syntax_node_ptr().to_node(&source.file_id.parse_or_expand(self.of.db)))
    }

    /// Looks at `path`, which `node` is or has, with what `named` says of it where `scope` is.
    fn path(
        &self,
        path: &HirPath,
        node: &InFile<SyntaxNode>,
        scope: Option<ExprId>,
        named: impl Fn(&Self, &Resolver<'_>, &HirPath) -> Named,
        out: &mut Found,
    ) {
        let Some(written_path) = node.value.children().find_map(ast::Path::cast) else { return };
        let (db, names) = (self.of.db, &self.wanted.types.names);
        let mut resolver = self.of.def.resolver(db);
        if let Some(expr) = scope {
            let _ = resolver.update_to_inner_scope(db, self.of.def, expr);
        }
        let krate = self.of.def.krate(db);
        // The names from the last to the first, each with the path that ends in it.
        let parts: Vec<_> = std::iter::successors(Some(written_path), ast::Path::qualifier).collect();
        let is_whole_a_type = node.value.kind() == SyntaxKind::PATH_TYPE;
        let (found, paths, verdict) = match named(self, &resolver, path) {
            Named::Type(item, after) => (Some(after), self.items.of_type(krate, item), Verdict::Fires("")),
            Named::Nothing => (None, None, Verdict::Quiet),
            Named::NoAnswer => {
                // What is before a value's name may be a type.
                let at = usize::from(!is_whole_a_type);
                let name = parts.get(at).and_then(name_of).filter(|name| names.contains(bare(name)));
                (Some(at), name.map(|name| self.wanted.types.ending_in(bare(&name))), Verdict::Unknown)
            }
        };
        for (at, part) in parts.iter().enumerate() {
            let Some(token) = name_of(part) else { continue };
            let is_it = found == Some(at) && paths.is_some();
            if !is_it && !names.contains(bare(&token)) {
                continue;
            }
            // All of a type, with the `for<'a>` that a path has not.
            let part = if at == 0 && is_whole_a_type { &node.value } else { part.syntax() };
            let node = InFile::new(node.file_id, part.clone());
            let paths = paths.clone().filter(|_| is_it).unwrap_or_default();
            let is_before = at > 0 || !is_whole_a_type;
            self.say((node, is_before), &token, if is_it { verdict } else { Verdict::Quiet }, paths, out);
        }
    }

    /// `is_before` says that more of a path is after `node`.
    fn say(&self, (node, is_before): (InFile<SyntaxNode>, bool), token: &SyntaxToken, verdict: Verdict, paths: Paths, out: &mut Found) {
        let (db, spans) = (self.of.db, self.of.spans);
        let key = written(db, spans, &node, token).0.1.start();
        let within = if node.file_id.is_macro() { None } else { parameters_around(&node.value) };
        let made = node.file_id.macro_file().map(|call| Expansion { db, spans, call });
        let place = match made.filter(|made| made.is_an_ident(token)) {
            Some(made) => made.named_type(&node.value, token, is_before).map(|at| (at, true)),
            None => place(db, spans, &node, token, true),
        };
        Said { lint: LINT, node, place, key, verdict, within, paths }.put(db, out);
    }

    /// What a path has that names a type.
    fn of_type(&self, resolver: &Resolver<'_>, path: &HirPath) -> Named {
        let count = path.segments().len();
        let Some((item, rest, _)) = resolver.resolve_path_in_type_ns(self.of.db, path) else {
            // An argument of a type may be a constant.
            let is_value = resolver.resolve_path_in_value_ns(self.of.db, path, HygieneId::ROOT).is_some();
            return if is_value || path.mod_path().is_none() { Named::Nothing } else { Named::NoAnswer };
        };
        match (item, rest) {
            (TypeNs::TraitId(of), Some(rest)) if rest < count => self.of_trait(of, path, rest),
            (item, rest) => before(item, count, rest.unwrap_or(count)),
        }
    }

    /// What a path has whose first `rest` names are of the trait `of`: the type of that trait that the next one names.
    fn of_trait(&self, of: TraitId, path: &HirPath, rest: usize) -> Named {
        let name = path.segments().get(rest).map(|segment| segment.name);
        let items = &of.trait_items(self.of.db).items;
        let named = items.iter().find_map(|(of, item)| match item {
            AssocItemId::TypeAliasId(t) if Some(of) == name => Some((*t).into()),
            _ => None,
        });
        named.map_or(Named::Nothing, |named| Named::Type(named, path.segments().len().saturating_sub(rest + 1)))
    }

    /// What the path of a `Struct { .. }` has: all of it is no type to clippy.
    fn of_struct(&self, resolver: &Resolver<'_>, path: &HirPath) -> Named {
        match self.of_type(resolver, path) {
            Named::Type(_, 0) => Named::Nothing,
            named => named,
        }
    }

    /// What a path has that names a value.
    fn of_value(&self, resolver: &Resolver<'_>, path: &HirPath, hygiene: HygieneId) -> Named {
        // Of a name alone nothing is before it.
        if path.segments().len() < 2 {
            return Named::Nothing;
        }
        match resolver.resolve_path_in_value_ns(self.of.db, path, hygiene) {
            Some(ResolveValueResult::ValueNs(_)) => Named::Nothing,
            // The type in `<T as Trait>::Name::function`. A function of the trait itself is none.
            Some(ResolveValueResult::Partial(TypeNs::TraitId(of), rest)) => self.of_trait(of, path, rest),
            Some(ResolveValueResult::Partial(item, rest)) => before(item, path.segments().len(), rest),
            None => Named::NoAnswer,
        }
    }
}

/// The type `item`, that the first `rest` of the `count` names of a path name.
fn before(item: TypeNs, count: usize, rest: usize) -> Named {
    let item = match item {
        TypeNs::AdtId(of) => of.into(),
        TypeNs::BuiltinType(of) => of.into(),
        TypeNs::TraitId(of) => of.into(),
        TypeNs::TypeAliasId(of) => of.into(),
        // `Self` is no path to the type for clippy.
        TypeNs::SelfType(_) | TypeNs::AdtSelfType(_) | TypeNs::GenericParam(_) | TypeNs::EnumVariantId(_) | TypeNs::ModuleId(_) => {
            return Named::Nothing;
        }
    };
    Named::Type(item, count.saturating_sub(rest))
}

fn name_of(path: &ast::Path) -> Option<SyntaxToken> {
    path.segment()?.name_ref()?.syntax().first_token()
}

fn bare(name: &SyntaxToken) -> &str {
    name.text().trim_start_matches("r#")
}

/// The parameters of a function or a closure that have `node`: rustc has their types beside them, so an attribute on one has no say.
fn parameters_around(node: &SyntaxNode) -> Option<TextRange> {
    let is_param = |n: &SyntaxNode| matches!(n.kind(), SyntaxKind::PARAM | SyntaxKind::SELF_PARAM);
    // Those of a `fn(..)` type are in the type of another, maybe.
    let is_of_code =
        |n: &SyntaxNode| n.kind() == SyntaxKind::PARAM_LIST && n.parent().is_some_and(|of| of.kind() != SyntaxKind::FN_PTR_TYPE);
    // A block in a type has code of its own.
    let around = node.ancestors().take_while(|n| n.kind() != SyntaxKind::STMT_LIST && !is_of_code(n));
    around.filter(is_param).last()?.parent().map(|all| all.text_range())
}

/// The expression that has each type and pattern of a body: its scope is theirs.
#[derive(Default)]
struct Scopes {
    types: HashMap<TypeRefId, ExprId>,
    pats: HashMap<PatId, ExprId>,
}

impl Scopes {
    fn of(store: &ExpressionStore) -> Scopes {
        let mut out = Scopes::default();
        if store.expr_roots().next().is_none() {
            return out;
        }
        for (id, _) in store.exprs() {
            // A block's own scope has its items.
            store.visit_expr_children(id, Within { store, scope: id, out: &mut out });
        }
        out
    }
}

/// Puts the types and patterns that are in an expression, and in no other in it, in `out`.
struct Within<'a> {
    store: &'a ExpressionStore,
    scope: ExprId,
    out: &'a mut Scopes,
}

impl StoreVisitor for Within<'_> {
    fn on_type(&mut self, ty: TypeRefId) {
        self.out.types.insert(ty, self.scope);
        self.store.visit_type_ref_children(ty, self);
    }

    fn on_pat(&mut self, pat: PatId) {
        self.out.pats.insert(pat, self.scope);
        self.store.visit_pat_children(pat, self);
    }
}

/// Puts what the lint has to say of the `use`s in the modules of `map` in `out`.
pub(super) fn uses(db: &RootDatabase, map: &DefMap, items: &Items, wanted: &Wanted, spans: &Spans, out: &mut Found) {
    let names = &wanted.types.names;
    if names.is_empty() {
        return;
    }
    let krate: Crate = map.krate();
    for (module, data) in map.modules() {
        for InFile { file_id, value: node } in uses_of(db, krate, data) {
            let Some(path) = one_item(&node) else { continue };
            let Some(token) = name_of(&path) else { continue };
            // One in a block may be of what another there gives a name.
            if !names.contains(bare(&token)) && module.block(db).is_none() {
                continue;
            }
            let span_map = file_id.span_map(db);
            let Some(path) = ModPath::from_src(db, path, &mut |range| span_map.span_for_range(range).ctx) else { continue };
            let named = module.resolver(db).resolve_module_path_in_items(db, &path);
            let is_other = named.values.is_some() || named.macros.is_some();
            let paths = named.types.map(|item| items.of_type(krate, item.def));
            let (verdict, paths) = match paths {
                Some(Some(paths)) => (Verdict::Fires(""), paths),
                None if !is_other => (Verdict::Unknown, wanted.types.ending_in(bare(&token))),
                _ => (Verdict::Quiet, Paths::default()),
            };
            let node = InFile::new(file_id, node.syntax().clone());
            let key = written(db, spans, &node, &token).0.1.start();
            let place = place_of_use(db, spans, &node);
            Said { lint: LINT, node, place, key, verdict, within: None, paths }.put(db, out);
        }
    }
}

/// The `use`s of a module of `krate`. rust-analyzer keeps those that give a name, and no `use .. as _`: those are read off its source, and
/// off what the macros called there make.
fn uses_of(db: &RootDatabase, krate: Crate, module: &ModuleData) -> Vec<InFile<ast::Use>> {
    let place = |of: &InFile<ast::Use>| (of.file_id, of.value.syntax().text_range());
    let known = module.scope.imports().map(|import| {
        let id = import.use_.lookup(db).id;
        InFile::new(id.file_id, id.to_node(db))
    });
    let mut known: Vec<_> = known.collect();
    known.dedup_by_key(|of| place(of));
    let mut seen: HashSet<_> = known.iter().map(place).collect();
    let source = module.definition_source(db);
    let of_source = match &source.value {
        ModuleSource::SourceFile(file) => Some(file.syntax().clone()),
        ModuleSource::Module(of) => of.item_list().map(|list| list.syntax().clone()),
        ModuleSource::BlockExpr(block) => block.stmt_list().map(|list| list.syntax().clone()),
    };
    let made = module.scope.iter_macro_invoc().map(|(_, call)| {
        let file = HirFileId::from(*call);
        InFile::new(file, file.parse_or_expand(db))
    });
    let options = krate.cfg_options(db);
    // An attribute that gives a `cfg` isn't read here: such a `use` has no answer.
    let is_built = |of: &ast::Use| {
        cfgs_on(of.syntax()).iter().all(|cfg| options.check(cfg) != Some(false))
            && !source::own_attr_nodes(of.syntax()).any(|attr| attr_text(&attr).starts_with("cfg_attr"))
    };
    for InFile { file_id, value } in of_source.map(|node| InFile::new(source.file_id, node)).into_iter().chain(made) {
        let more = value.children().filter_map(ast::Use::cast).filter(is_built).map(|of| InFile::new(file_id, of));
        known.extend(more.filter(|of| seen.insert(place(of))));
    }
    known
}

/// Where rustc says that a `use` is, which is from its `pub` to its `;`, and whether a macro has it.
fn place_of_use(db: &RootDatabase, spans: &Spans, node: &InFile<SyntaxNode>) -> Option<(At, bool)> {
    let item = ast::Use::cast(node.value.clone())?;
    let visibility = item.visibility().and_then(|v| tokens(v.syntax()).next());
    let (first, last) = (visibility.or_else(|| item.use_token())?, tokens(&node.value).last()?);
    let Some(call) = node.file_id.macro_file() else {
        let range = TextRange::new(first.text_range().start(), last.text_range().end());
        return Some(((node.file_id.original_file(db).file_id(db), range), false));
    };
    let within = Expansion { db, spans, call };
    if let Some(from) = within.by_proc_macro(&first) {
        let to = within.by_proc_macro(&last).unwrap_or_else(|| within.written(&last));
        let at = if from.0 == to.0 && from.1.start() <= to.1.end() { (from.0, from.1.cover(to.1)) } else { from };
        return Some((with_dollar(db, at), true));
    }
    within.between(&first, &last)
}
