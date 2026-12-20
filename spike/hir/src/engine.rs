//! The warm engine (tinkworks/nagz#19): the two lints as salsa queries over HIR bodies, so that a check after an edit
//! asks salsa what the edit changed and lints only that.
//!
//! - [`candidates`] lints one body of one crate. It reads the lowered body and its inferred types, never a position,
//!   so an edit elsewhere in the file leaves it alone.
//! - [`findings`] puts a candidate at its file, line and column and applies the `allow`s around it. A body without
//!   candidates, nearly all of them, never reads its source map here: rust-analyzer keeps only 512 of those across a
//!   change, and making them again is what a whole second pass spent its time on.
//! - [`crate_bodies`] names the bodies of a crate. A file that two crates include has bodies in both.
//!
//! [`Engine::check`] walks every body of every workspace crate on N threads, a clone of the database on each. After an
//! edit the same call is the re-check: salsa finds what the edit reaches. That is only right with the two patched crates
//! of `patches/`: as published, rust-analyzer's trait solver hands one query's answers to another without salsa seeing it.
//!
//! A body that rust-analyzer panics on is named ([`Engine::failures`]) and doesn't end the run.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::ops::Range;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicUsize, Ordering};

use hir_def::attrs::AttrFlags;
use hir_def::expr_store::{Body, ExpressionStore, StoreVisitor, path::Path as HirPath};
use hir_def::hir::{BinaryOp, Expr, ExprId, PatId, Statement, UnaryOp};
use hir_def::nameres::diagnostics::DefDiagnosticKind;
use hir_def::nameres::{DefMap, crate_def_map};
use hir_def::resolver::{ResolveValueResult, ValueNs, resolver_for_scope};
use hir_def::{AdtId, AssocItemId, DefWithBodyId, EnumId, FunctionId, HasModule, ItemContainerId, Lookup, ModuleDefId, TraitId};
use hir_ty::InferenceResult;
use hir_ty::db::HirDatabase;
use hir_ty::next_solver::{ClauseKind, Ty, TyKind};
use ide_db::RootDatabase;
use ide_db::base_db::{Crate, FileChange, LibraryRoots, LocalRoots, SourceDatabase, SourceRoot, SourceRootId, all_crates};
use ra_ap_hir_def as hir_def;
use ra_ap_hir_expand as hir_expand;
use ra_ap_hir_ty as hir_ty;
use ra_ap_ide_db as ide_db;
use ra_ap_rustc_type_ir::inherent::IntoKind;
use ra_ap_syntax::ast::{self, HasAttrs, HasName};
use ra_ap_syntax::{AstNode, SyntaxKind, SyntaxNode, TextRange};
use ra_ap_vfs::FileId;
use ra_ap_vfs::file_set::FileSet;

#[cfg(test)]
mod props;

/// A finding as nagz prints it: path, line, column, lint, message.
pub type Finding = (String, u32, u32, &'static str, String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Lint {
    UnwrapUsed,
    UnusedMustUse,
}

impl Lint {
    const ALL: [Lint; 2] = [Lint::UnwrapUsed, Lint::UnusedMustUse];

    pub fn name(self) -> &'static str {
        match self {
            Lint::UnwrapUsed => "clippy::unwrap_used",
            Lint::UnusedMustUse => "unused_must_use",
        }
    }

    /// The lint group an attribute can name instead.
    fn group(self) -> &'static str {
        match self {
            Lint::UnwrapUsed => "clippy::restriction",
            Lint::UnusedMustUse => "unused",
        }
    }
}

/// An expression a lint fires on, before its position and the `allow`s around it are known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    expr: ExprId,
    lint: Lint,
    message: String,
}

/// What one body gives: its candidates, and the bodies of the items declared inside it.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct BodyLint {
    candidates: Vec<Candidate>,
    nested: Vec<DefWithBodyId>,
}

/// A candidate that no `allow` covers, at its place in a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placed {
    file: FileId,
    line: u32,
    col: u32,
    lint: Lint,
    message: String,
}

/// How many bodies [`candidates`] linted since the process started: what an edit cost, apart from time.
static LINTED: AtomicUsize = AtomicUsize::new(0);

pub fn linted() -> usize {
    LINTED.load(Ordering::Relaxed)
}

/// Lints one body, in the crate its definition belongs to.
#[salsa::tracked(returns(ref))]
pub fn candidates(db: &dyn HirDatabase, def: DefWithBodyId) -> BodyLint {
    LINTED.fetch_add(1, Ordering::Relaxed);
    let body = Body::of(db, def);
    let mut out = BodyLint::default();
    for (_, scope) in body.blocks(db) {
        bodies_of(db, scope, &mut out.nested);
    }
    let infer = InferenceResult::of(db, def);
    let cx = Cx { db, def, body, infer };
    for (id, expr) in body.exprs() {
        match expr {
            Expr::MethodCall { receiver, .. } => {
                if let Some((f, _)) = infer.method_resolution(id) {
                    cx.unwrap_used(f, *receiver, id, &mut out.candidates);
                }
            }
            Expr::Call { callee, args } => {
                if let (Some(f), Some(receiver)) = (cx.called(*callee), args.first()) {
                    cx.unwrap_used(f, *receiver, id, &mut out.candidates);
                }
            }
            Expr::Block { statements, .. } => {
                for statement in statements {
                    // rustc checks `expr;`; a block-like statement without `;` has type `()` or doesn't compile.
                    if let Statement::Expr { expr, has_semi: true } = statement
                        && let Some(what) = cx.must_use(*expr)
                    {
                        let message = format!("unused {what} that must be used");
                        out.candidates.push(Candidate { expr: *expr, lint: Lint::UnusedMustUse, message });
                    }
                }
            }
            _ => {}
        }
    }
    if out.candidates.iter().any(|c| c.lint == Lint::UnwrapUsed) {
        let runs = outside_constants(def, body);
        out.candidates.retain(|c| c.lint != Lint::UnwrapUsed || runs.contains(&c.expr));
    }
    out
}

/// The expressions clippy's `unwrap_used` looks at: by default (`allow-unwrap-in-consts`) not those that only run at
/// compile time, in a constant, a static, a discriminant, `const { .. }`, an array's length or a const argument. A
/// closure in one of those runs later, so it counts; so does a `const fn`.
fn outside_constants(def: DefWithBodyId, body: &Body) -> HashSet<ExprId> {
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
    // What the walk doesn't reach is in a type: an array's length or a const argument.
    let mut todo = vec![(body.root_expr(), !matches!(def, DefWithBodyId::FunctionId(_)))];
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

struct Cx<'db> {
    db: &'db dyn HirDatabase,
    def: DefWithBodyId,
    body: &'db Body,
    infer: &'db InferenceResult<'db>,
}

impl<'db> Cx<'db> {
    /// The function a call's callee names. Not a local variable that holds one: rustc doesn't follow those.
    fn called(&self, callee: ExprId) -> Option<FunctionId> {
        let Expr::Path(path) = &self.body[callee] else { return None };
        let TyKind::FnDef(id, _) = self.infer.expr_ty(callee).kind() else { return None };
        let hir_def::CallableDefId::FunctionId(f) = id.0 else { return None };
        (!self.is_local(callee, path)).then_some(f)
    }

    fn is_local(&self, expr: ExprId, path: &HirPath) -> bool {
        if path.segments().len() != 1 {
            return false;
        }
        let scopes = hir_def::expr_store::scope::ExprScopes::of(self.db, self.def);
        let resolver = resolver_for_scope(self.db, self.def, scopes.scope_for(expr));
        matches!(
            resolver.resolve_path_in_value_ns(self.db, path, self.body.expr_path_hygiene(expr)),
            Some(ResolveValueResult::ValueNs(ValueNs::LocalBinding(_)))
        )
    }

    /// `clippy::unwrap_used`: the inherent `unwrap` of `Option` and `Result`, and `Result`'s `unwrap_err`.
    fn unwrap_used(&self, f: FunctionId, receiver: ExprId, at: ExprId, out: &mut Vec<Candidate>) {
        let db = self.db;
        let ItemContainerId::ImplId(impl_) = f.lookup(db).container else { return };
        let signature = hir_def::signatures::FunctionSignature::of(db, f);
        let is_err = match signature.name.as_str() {
            "unwrap" => false,
            "unwrap_err" => true,
            _ => return,
        };
        // Only the inherent methods, never a trait's.
        if hir_def::signatures::ImplSignature::of(db, impl_).target_trait.is_some() {
            return;
        }
        let Some((AdtId::EnumId(e), args)) = self.infer.expr_ty(receiver).strip_references().as_adt() else { return };
        let kind = if Some(e) == self.lang_option() && !is_err {
            "an `Option`"
        } else if Some(e) == self.lang_result() {
            // Not when the other side can't happen: `Result<T, !>`.
            let other = args.types().nth(usize::from(!is_err));
            if other.is_some_and(|t| matches!(t.kind(), TyKind::Never) || is_empty_enum(db, t)) {
                return;
            }
            "a `Result`"
        } else {
            return;
        };
        let message = format!("used `{}()` on {kind} value", signature.name.as_str());
        out.push(Candidate { expr: at, lint: Lint::UnwrapUsed, message });
    }

    fn lang_items(&self) -> &'db hir_def::lang_item::LangItems {
        hir_def::lang_item::lang_items(self.db, self.def.krate(self.db))
    }

    fn lang_option(&self) -> Option<EnumId> {
        self.lang_items().Option
    }

    fn lang_result(&self) -> Option<EnumId> {
        // `Result` itself is no lang item, its variants are.
        self.lang_items().ResultOk.map(|v| v.lookup(self.db).parent)
    }

    /// `unused_must_use`: what about the dropped value of `expr` must be used.
    fn must_use(&self, expr: ExprId) -> Option<String> {
        let callee = match &self.body[expr] {
            // rustc's "unused comparison / arithmetic / logical / unary operation" and "unused borrow".
            Expr::BinaryOp { op: Some(BinaryOp::LogicOp(_)), .. } => return Some("logical operation".into()),
            Expr::BinaryOp { op: Some(BinaryOp::CmpOp(_)), .. } => return Some("comparison".into()),
            Expr::BinaryOp { op: Some(BinaryOp::ArithOp(_)), .. } => return Some("arithmetic operation".into()),
            Expr::BinaryOp { .. } => return None,
            Expr::UnaryOp { op: UnaryOp::Not | UnaryOp::Neg, .. } => return Some("unary operation".into()),
            Expr::Ref { .. } => return Some("borrow".into()),
            Expr::MethodCall { .. } => self.infer.method_resolution(expr).map(|(f, _)| f),
            Expr::Call { callee, .. } => self.called(*callee),
            _ => None,
        };
        // A function or method marked #[must_use]; for a trait's method, the trait's declaration.
        if let Some(f) = callee
            && is_must_use(self.db, f.into())
        {
            let name = &hir_def::signatures::FunctionSignature::of(self.db, f).name;
            return Some(format!("return value of `{}`", name.as_str()));
        }
        self.ty_must_use(self.infer.expr_ty(expr), 0)
    }

    fn ty_must_use(&self, ty: Ty<'db>, depth: u32) -> Option<String> {
        let db = self.db;
        if depth > 8 {
            return None;
        }
        match ty.kind() {
            TyKind::Adt(adt, args) => {
                let adt = adt.def_id();
                // Box<T> is must-use when T is.
                if let AdtId::StructId(s) = adt
                    && Some(s) == self.lang_items().OwnedBox
                {
                    return self.ty_must_use(args.types().next()?, depth + 1).map(|w| format!("boxed {w}"));
                }
                is_must_use(db, adt.into()).then(|| format!("`{}`", adt_name(db, adt)))
            }
            TyKind::Tuple(fields) => fields.iter().find_map(|f| self.ty_must_use(f, depth + 1)),
            TyKind::Array(elem, len) => {
                let n = hir_ty::consteval::try_const_usize(db, len)?;
                if n == 0 {
                    return None;
                }
                self.ty_must_use(elem, depth + 1).map(|w| format!("array of {w}"))
            }
            TyKind::Dynamic(..) => {
                let t = ty.dyn_trait().filter(|t| is_must_use(db, (*t).into()))?;
                Some(format!("boxed `{}` trait object", trait_name(db, t)))
            }
            _ => ty.impl_trait_bounds(db)?.into_iter().find_map(|bound| {
                let ClauseKind::Trait(bound) = bound.kind().skip_binder() else { return None };
                let t = bound.def_id().0;
                is_must_use(db, t.into()).then(|| format!("implementer of `{}`", trait_name(db, t)))
            }),
        }
    }
}

fn is_must_use(db: &dyn HirDatabase, owner: hir_def::AttrDefId) -> bool {
    AttrFlags::query(db, owner).contains(AttrFlags::IS_MUST_USE)
}

fn is_empty_enum(db: &dyn HirDatabase, ty: Ty<'_>) -> bool {
    matches!(ty.as_adt(), Some((AdtId::EnumId(e), _)) if e.enum_variants(db).variants.is_empty())
}

fn trait_name(db: &dyn HirDatabase, t: TraitId) -> String {
    hir_def::signatures::TraitSignature::of(db, t).name.as_str().to_owned()
}

fn adt_name(db: &dyn HirDatabase, adt: AdtId) -> String {
    use hir_def::signatures::{EnumSignature, StructSignature, UnionSignature};
    match adt {
        AdtId::StructId(s) => StructSignature::of(db, s).name.as_str().to_owned(),
        AdtId::EnumId(e) => EnumSignature::of(db, e).name.as_str().to_owned(),
        AdtId::UnionId(u) => UnionSignature::of(db, u).name.as_str().to_owned(),
    }
}

/// The bodies declared in a crate's modules, or in those of one block expression.
#[salsa::tracked(returns(deref))]
pub fn crate_bodies(db: &dyn HirDatabase, krate: Crate) -> Vec<DefWithBodyId> {
    let mut out = Vec::new();
    bodies_of(db, crate_def_map(db, krate), &mut out);
    out
}

fn bodies_of(db: &dyn HirDatabase, map: &DefMap, out: &mut Vec<DefWithBodyId>) {
    let assoc = |item: &AssocItemId, out: &mut Vec<DefWithBodyId>| match *item {
        AssocItemId::FunctionId(f) => out.push(f.into()),
        AssocItemId::ConstId(c) => out.push(c.into()),
        AssocItemId::TypeAliasId(_) => {}
    };
    for (_, module) in map.modules() {
        for item in module.scope.declarations() {
            match item {
                ModuleDefId::FunctionId(f) => out.push(f.into()),
                ModuleDefId::ConstId(c) => out.push(c.into()),
                ModuleDefId::StaticId(s) => out.push(s.into()),
                ModuleDefId::AdtId(AdtId::EnumId(e)) => {
                    out.extend(e.enum_variants(db).variants.values().map(|(v, _)| DefWithBodyId::VariantId(*v)));
                }
                ModuleDefId::TraitId(t) => t.trait_items(db).items.iter().for_each(|(_, i)| assoc(i, out)),
                _ => {}
            }
        }
        out.extend(module.scope.unnamed_consts().map(DefWithBodyId::from));
        for i in module.scope.impls() {
            i.impl_items(db).items.iter().for_each(|(_, i)| assoc(i, out));
        }
    }
}

/// What the attributes on the `mod` declarations that reach a module say about the lints, innermost first.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Levels {
    in_test: bool,
    said: Vec<Said>,
}

/// One attribute that names a lint: whether it allows it, and whether only under `cfg_attr(test, ..)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Said {
    lint: Lint,
    allow: bool,
    test_only: bool,
}

impl Levels {
    /// Reads the attributes of each node in `chain`, innermost first. Of those on one node the last counts, as in rustc.
    fn read(&mut self, chain: impl Iterator<Item = SyntaxNode>) {
        for owner in chain.filter_map(ast::AnyHasAttrs::cast) {
            let before = self.said.len();
            for meta in owner.attrs().filter_map(|at| at.meta()) {
                self.read_meta(&meta, false);
            }
            self.said[before..].reverse();
        }
    }

    fn read_meta(&mut self, meta: &ast::Meta, test_only: bool) {
        let squeezed = |node: &SyntaxNode| node.text().to_string().split_whitespace().collect::<String>();
        let (path, list) = match meta {
            ast::Meta::CfgAttrMeta(cfg) if cfg.cfg_predicate().is_some_and(|p| squeezed(p.syntax()) == "test") => {
                return cfg.metas().for_each(|meta| self.read_meta(&meta, true));
            }
            ast::Meta::CfgMeta(cfg) => {
                self.in_test |= squeezed(cfg.syntax()).contains("cfg(test)");
                return;
            }
            ast::Meta::PathMeta(meta) => (meta.path(), None),
            ast::Meta::TokenTreeMeta(meta) => (meta.path(), meta.token_tree()),
            _ => return,
        };
        let Some(path) = path.map(|p| squeezed(p.syntax())) else { return };
        self.in_test |= path == "test" || path.ends_with("::test");
        let allow = matches!(&*path, "allow" | "expect");
        if !allow && !matches!(&*path, "warn" | "deny" | "forbid") {
            return;
        }
        // The names between the commas. `reason = ".."` is one of the parts too, and equal to no name.
        let mut parts = vec![String::new()];
        for token in list.iter().flat_map(|l| l.syntax().children_with_tokens()).filter_map(|e| e.into_token()) {
            match token.kind() {
                SyntaxKind::COMMA => parts.push(String::new()),
                SyntaxKind::WHITESPACE | SyntaxKind::COMMENT | SyntaxKind::L_PAREN | SyntaxKind::R_PAREN => {}
                _ => parts.last_mut().expect("never empty").push_str(token.text()),
            }
        }
        let named = Lint::ALL.into_iter().filter(|l| parts.iter().any(|p| p == l.name() || p == l.group()));
        self.said.extend(named.map(|lint| Said { lint, allow, test_only }));
    }
}

/// A firewall: an edit in `lib.rs` reaches the files below it only when it changes these.
#[salsa::tracked(returns(ref))]
fn module_levels<'db>(db: &'db dyn HirDatabase, module: hir_def::ModuleIdLt<'db>) -> Levels {
    let mut levels = Levels::default();
    let mut next = Some(module);
    while let Some(m) = next {
        let map = m.def_map(db);
        let data = map.modules().find(|(id, _)| *id == m).map(|(_, data)| data);
        if let Some(decl) = data.and_then(|d| d.declaration_source(db)) {
            levels.read(decl.value.syntax().ancestors());
        }
        next = m.containing_module(db);
    }
    levels
}

/// The candidates of one body that no `allow` covers, at their places.
#[salsa::tracked(returns(deref))]
pub fn findings(db: &dyn HirDatabase, def: DefWithBodyId) -> Vec<Placed> {
    let found = &candidates(db, def).candidates;
    if found.is_empty() {
        return Vec::new();
    }
    let (_, source_map) = Body::with_source_map(db, def);
    let mut out = Vec::new();
    for c in found {
        // An expression lowering made up (a desugaring's) has no syntax: nothing the user wrote.
        let Ok(source) = source_map.expr_syntax(c.expr) else { continue };
        if in_derive(db, source.file_id) {
            continue;
        }
        let node = source.map(|ptr| ptr.syntax_node_ptr().to_node(&source.file_id.parse_or_expand(db)));
        let node = node.as_ref();
        // rustc reports a must-use value a local macro's own definition drops at the macro call; clippy skips what a
        // macro produces.
        let range = match c.lint {
            Lint::UnusedMustUse => node.original_file_range_rooted(db),
            Lint::UnwrapUsed => match node.original_file_range_opt(db) {
                Some((range, context)) if context.is_root() => range,
                _ => continue,
            },
        };
        let text = after_attributes(node.value, range.range);
        let tree = range.file_id.parse(db);
        let mut levels = Levels::default();
        levels.read(tree.syntax_node().covering_element(text).ancestors());
        let outer = module_levels(db, def.module(db));
        let in_test = levels.in_test || outer.in_test;
        let mut said = levels.said.iter().chain(&outer.said).filter(|s| s.lint == c.lint && (in_test || !s.test_only));
        if said.next().is_some_and(|s| s.allow) {
            continue;
        }
        let file = range.file_id.file_id(db);
        let at = ide_db::line_index(db, file).line_col(text.start());
        out.push(Placed { file, line: at.line + 1, col: at.col + 1, lint: c.lint, message: c.message.clone() });
    }
    out
}

/// An expression's outer attributes (`#[cfg(unix)] call();`) are part of its node; rustc's span starts after them.
fn after_attributes(node: &SyntaxNode, range: TextRange) -> TextRange {
    let skip = |k| matches!(k, SyntaxKind::ATTR | SyntaxKind::WHITESPACE | SyntaxKind::COMMENT);
    match node.children_with_tokens().find(|e| !skip(e.kind())) {
        Some(first) if range == node.text_range() => TextRange::new(first.text_range().start(), range.end()),
        _ => range,
    }
}

/// Whether the code came out of a derive: no lint of these two looks there.
fn in_derive(db: &dyn HirDatabase, mut file: hir_expand::HirFileId) -> bool {
    while let Some(call) = file.macro_file() {
        let loc = call.loc(db);
        if loc.def.is_derive() {
            return true;
        }
        file = loc.kind.file_id();
    }
    false
}

/// Type inference can recurse deeply; the main thread of a Linux or macOS process gets 8 MiB, others 2.
const STACK: usize = 64 << 20;

pub struct Engine {
    db: RootDatabase,
    /// The workspace's files by the name findings use. A finding in any other file (a dependency's, a generated one's)
    /// is dropped.
    names: HashMap<FileId, String>,
    threads: usize,
    /// What the last check couldn't lint: see [`Engine::failures`].
    failed: Vec<String>,
    /// The `include!`s that can't be expanded, by file: kept until the file changes. A file that is new or deleted needs a
    /// load anyway.
    includes: HashMap<FileId, Vec<(u32, String)>>,
    /// See [`Engine::prune_over`].
    prune: Prune,
}

/// When the engine frees what the database keeps for the process (rust-analyzer's interned types, constants and generic
/// arguments, which only a collection frees).
#[derive(Debug, Default)]
struct Prune {
    /// Live bytes above the level after the first pass (or the last prune) at which the next check prunes first. `None`: never.
    slack: Option<usize>,
    /// The live bytes at which the next check prunes first: the lowest level plus `slack` since the first check or the last prune.
    limit: Option<usize>,
    count: usize,
}

/// Held for reading by every call that runs queries on any database of the process, and for writing by a prune: a
/// collection of interned types is only sound when no query is running (`collect_garbage`'s precondition), and its
/// state is the process's, not one database's.
static QUERIES: std::sync::RwLock<()> = std::sync::RwLock::new(());

/// How far live bytes may rise above their level after the first pass, or after the last prune, before the next check
/// prunes. On nagz's workspace a prune frees 20 to 70 MB and takes 0.04 to 0.2 s; the memory of an edit that differs in
/// its types is some KB.
pub const SLACK: usize = 32 << 20;

impl Engine {
    pub fn new(mut db: RootDatabase, names: impl IntoIterator<Item = (FileId, String)>, threads: usize) -> Engine {
        // As `load_workspace_at` does.
        db.enable_proc_attr_macros();
        let names: HashMap<_, _> = names.into_iter().collect();
        one_source_root(&mut db, |file| names.contains_key(&file));
        Engine {
            db,
            names,
            threads: threads.max(1),
            failed: Vec::new(),
            includes: HashMap::new(),
            prune: Prune { slack: Some(SLACK), ..Prune::default() },
        }
    }

    /// New contents for files the workspace already has. A new or deleted file, or a changed `Cargo.toml`, needs a load.
    pub fn change(&mut self, files: impl IntoIterator<Item = (FileId, String)>) {
        let mut change = ra_ap_hir::ChangeWithProcMacros::default();
        for (file, text) in files {
            self.includes.remove(&file);
            change.change_file(file, Some(text));
        }
        self.db.apply_change(change);
    }

    /// Prunes before a check when the live bytes are over what they were after the first pass (or the last prune) by more
    /// than `slack`; `None` never does. A limit by bytes, not by a count of edits: an edit that adds no types adds no bytes.
    pub fn prune_over(&mut self, slack: Option<usize>) {
        self.prune = Prune { slack, ..Prune::default() };
    }

    /// How many times a check pruned first.
    pub fn pruned(&self) -> usize {
        self.prune.count
    }

    /// Frees what no memo of the database reaches (see `collect_garbage` in the patched `ra_ap_hir_ty`). Between a change
    /// and a check, when `self` is the only handle: no thread of [`Engine::each`] outlives its call.
    fn prune_if_over(&mut self) {
        let (Some(_), Some(limit)) = (self.prune.slack, self.prune.limit) else { return };
        if crate::live_bytes() > limit {
            let _alone = QUERIES.write().unwrap_or_else(std::sync::PoisonError::into_inner);
            hir_ty::next_solver::collect_garbage(&mut self.db);
            self.prune.count += 1;
            self.prune.limit = None;
        }
    }

    pub fn crates(&self) -> Vec<Crate> {
        let ours = |k: &Crate| self.names.contains_key(&k.data(&self.db).root_file_id);
        all_crates(&self.db).iter().copied().filter(ours).collect()
    }

    /// Every finding of the workspace, but for what [`Engine::failures`] names. The first call computes everything; after
    /// [`Engine::change`], what salsa finds the edit reaches.
    pub fn check(&mut self) -> BTreeSet<Finding> {
        self.prune_if_over();
        let (bodies, no_map) =
            self.each(&self.crates(), |db, krate, out| out.extend(crate_bodies(db, krate).iter().map(|&def| (krate, def))));
        let (placed, no_lint) = self.each(&bodies, |db, (_, def), out| lint_body(db, def, out));
        let mut failed = Vec::new();
        for (krate, why) in no_map {
            let root = krate.data(&self.db).root_file_id;
            let root = self.names.get(&root).cloned().unwrap_or_default();
            failed.push(format!("the crate at {root}: {why}"));
        }
        for ((_, def), why) in no_lint {
            let place = self.on_a_thread(|db| written(db, def)).ok().flatten();
            let place = place.and_then(|(file, line)| Some(format!("{}:{line}", self.names.get(&file)?)));
            failed.push(format!("the body at {}: {why}", place.unwrap_or_else(|| format!("{def:?}"))));
        }
        for krate in self.crates() {
            for (place, module) in self.on_a_thread(|db| unread_modules(db, krate)).unwrap_or_default() {
                let place = place.and_then(|(file, line)| Some(format!("{}:{line}", self.names.get(&file)?)));
                let place = place.unwrap_or_else(|| "a module".to_owned());
                failed.push(format!("the file of `mod {module};` at {place} is missing, can't be read or isn't UTF-8"));
            }
        }
        failed.extend(self.unexpanded_includes());
        failed.sort();
        failed.dedup();
        self.failed = failed;
        // Only down: what a first pass holds in passing is freed after it, and the level is then lower.
        if let Some(slack) = self.prune.slack {
            let level = crate::live_bytes() + slack;
            self.prune.limit = Some(self.prune.limit.map_or(level, |limit| limit.min(level)));
        }
        let name = |p: Placed| Some((self.names.get(&p.file)?.clone(), p.line, p.col, p.lint.name(), p.message));
        placed.into_iter().filter_map(name).collect()
    }

    /// What the last [`Engine::check`] couldn't lint, because rust-analyzer panicked on it. Its findings aren't known.
    pub fn failures(&self) -> BTreeSet<&str> {
        self.failed.iter().map(String::as_str).collect()
    }

    /// Runs `f` on a thread with the stack that inference can need. The error is a panic's.
    /// The `include!`s of workspace files whose file rust-analyzer doesn't have (missing, unreadable, not UTF-8) or that
    /// can't be expanded otherwise: what they would put in is not linted. `include_str!` and `include_bytes!` have the
    /// types `&str` and `&[u8; N]` whatever the file holds, so no lint reads them.
    fn unexpanded_includes(&mut self) -> Vec<String> {
        let new: Vec<FileId> = self.names.keys().copied().filter(|f| !self.includes.contains_key(f)).collect();
        let found = self.on_a_thread(|db| new.into_iter().map(|file| (file, includes_of(db, file))).collect::<Vec<_>>());
        self.includes.extend(found.unwrap_or_default());
        let place = |file: &FileId, line: &u32| format!("{}:{line}", self.names[file]);
        self.includes
            .iter()
            .flat_map(|(f, found)| found.iter().map(move |(line, why)| (f, line, why)))
            .map(|(f, line, why)| format!("the `include!` at {}: {why}", place(f, line)))
            .collect()
    }

    fn on_a_thread<R: Send>(&self, f: impl FnOnce(&RootDatabase) -> R + Send) -> std::thread::Result<R> {
        let _querying = QUERIES.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        let db = self.db.clone();
        std::thread::scope(|s| {
            let thread = std::thread::Builder::new().stack_size(STACK);
            let thread = thread.spawn_scoped(s, move || hir_ty::attach_db(&db, || f(&db))).expect("a thread");
            thread.join()
        })
    }

    /// Runs `f` on every item, on `threads` threads that each have their own handle on the database. The second list is
    /// the items that `f` panicked on, and why.
    fn each<T: Copy + Send + Sync, R: Send>(
        &self,
        items: &[T],
        f: impl Fn(&RootDatabase, T, &mut Vec<R>) + Sync,
    ) -> (Vec<R>, Vec<(T, String)>) {
        let _querying = QUERIES.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        let next = AtomicUsize::new(0);
        // A run of neighbors at a time: they share their file's parse.
        const RUN: usize = 8;
        let work = |db: &RootDatabase| {
            let (mut out, mut failed) = (Vec::new(), Vec::new());
            hir_ty::attach_db(db, || {
                loop {
                    let start = next.fetch_add(RUN, Ordering::Relaxed);
                    let run: Range<usize> = start.min(items.len())..(start + RUN).min(items.len());
                    if run.is_empty() {
                        break;
                    }
                    for &item in &items[run] {
                        let before = out.len();
                        if let Err(why) = catch_unwind(AssertUnwindSafe(|| f(db, item, &mut out))) {
                            out.truncate(before);
                            failed.push((item, said(&*why)));
                        }
                    }
                }
            });
            (out, failed)
        };
        let (mut out, mut failed) = (Vec::new(), Vec::new());
        std::thread::scope(|s| {
            let spawn = |_| {
                let db = self.db.clone();
                let thread = std::thread::Builder::new().stack_size(STACK);
                thread.spawn_scoped(s, || work(&{ db })).expect("a thread")
            };
            let threads: Vec<_> = (0..self.threads).map(spawn).collect();
            for thread in threads {
                let (found, why) = thread.join().unwrap_or_else(|e| std::panic::resume_unwind(e));
                out.extend(found);
                failed.extend(why);
            }
        });
        (out, failed)
    }
}

/// The first line of a panic's message. A query that waited for one that panicked has none.
fn said(why: &(dyn std::any::Any + Send)) -> String {
    let text = why.downcast_ref::<String>().map(String::as_str).or_else(|| why.downcast_ref::<&str>().copied());
    text.and_then(|t| t.lines().next()).unwrap_or("rust-analyzer panicked").to_owned()
}

/// The file and line a body's item is written at.
fn written(db: &RootDatabase, def: DefWithBodyId) -> Option<(FileId, u32)> {
    let (file, range) = match def {
        DefWithBodyId::FunctionId(f) => (f.lookup(db).id.file_id, f.lookup(db).id.to_range(db)),
        DefWithBodyId::ConstId(c) => (c.lookup(db).id.file_id, c.lookup(db).id.to_range(db)),
        DefWithBodyId::StaticId(s) => (s.lookup(db).id.file_id, s.lookup(db).id.to_range(db)),
        DefWithBodyId::VariantId(v) => (v.lookup(db).id.file_id, v.lookup(db).id.to_range(db)),
    };
    line_of(db, file, range)
}

fn line_of(db: &RootDatabase, file: hir_expand::HirFileId, range: TextRange) -> Option<(FileId, u32)> {
    let at = hir_expand::InFile::new(file, range).original_node_file_range_rooted(db);
    let file = at.file_id.file_id(db);
    Some((file, ide_db::line_index(db, file).line_col(at.range.start()).line + 1))
}

/// The `mod name;` declarations of a crate that name no file rust-analyzer has: the file is missing, can't be read or
/// isn't UTF-8, and rust-analyzer goes on without it. What it holds is then not linted.
fn unread_modules(db: &RootDatabase, krate: Crate) -> Vec<(Option<(FileId, u32)>, String)> {
    let diagnostics = crate_def_map(db, krate).diagnostics().iter();
    let unresolved = diagnostics.filter_map(|d| match &d.kind {
        DefDiagnosticKind::UnresolvedModule { ast, .. } => Some(ast),
        _ => None,
    });
    unresolved
        .map(|ast| {
            let name = ast.to_node(db).name().map_or_else(String::new, |n| n.text().to_string());
            (line_of(db, ast.file_id, ast.to_range(db)), name)
        })
        .collect()
}

/// The `include!` calls of one file that expand to an error, with their lines.
fn includes_of(db: &RootDatabase, file: FileId) -> Vec<(u32, String)> {
    if !db.file_text(file).text(db).contains("include!") {
        return Vec::new();
    }
    let sema = ra_ap_hir::Semantics::new(db);
    let tree = sema.parse_guess_edition(file);
    let lines = ide_db::line_index(db, file);
    let calls = tree.syntax().descendants().filter_map(ast::MacroCall::cast);
    let includes = calls.filter(|c| c.path().and_then(|p| p.segment()).and_then(|s| s.name_ref()).is_some_and(|n| n.text() == "include"));
    includes
        .filter_map(|call| {
            let why = sema.expand_allowed_builtins(&call)?.err?;
            let line = lines.line_col(call.syntax().text_range().start()).line + 1;
            Some((line, why.render_to_string(db).message))
        })
        .collect()
}

/// Puts the packages whose files are `ours` into one source root. rust-analyzer makes one for each package and doesn't
/// follow a path out of it, so a `#[path]` or an `include!` of another package's file would be no file.
fn one_source_root(db: &mut RootDatabase, ours: impl Fn(FileId) -> bool) {
    let roots = LocalRoots::get(db).roots(db).len() + LibraryRoots::get(db).roots(db).len();
    let roots = (0..roots).map(|i| SourceRoot::clone(&db.source_root(SourceRootId(i.try_into().expect("a root's id"))).source_root(db)));
    let (ours, mut roots): (Vec<_>, Vec<_>) = roots.partition(|r| !r.is_library && r.iter().any(&ours));
    let mut files = FileSet::default();
    for root in &ours {
        for file in root.iter() {
            files.insert(file, root.path_for_file(&file).expect("a file of the root").clone());
        }
    }
    roots.push(SourceRoot::new_local(files));
    let mut change = FileChange::default();
    change.set_roots(roots);
    change.apply(db);
}

fn lint_body(db: &RootDatabase, def: DefWithBodyId, out: &mut Vec<Placed>) {
    out.extend(findings(db, def).iter().cloned());
    for &def in &candidates(db, def).nested {
        lint_body(db, def, out);
    }
}
