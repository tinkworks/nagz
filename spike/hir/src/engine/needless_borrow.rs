//! `clippy::needless_borrow` over a body's expressions and adjustments, as clippy 1.100.1's `dereference.rs` finds it.
//!
//! clippy walks an expression's chain of `&` and `*` from the outside in with a state ([`State`]), so that one chain gives one
//! finding for each part that isn't needed. A `&` starts one by how often the compiler dereferences it where its value is
//! used ([`Use`]), and by whether a method call or a field access there would borrow by itself. A `ref` in a pattern is one
//! too, of what is a reference already ([`Cx::patterns`]).
//!
//! clippy leaves a borrow whose value crosses the edge of a macro. No position is read here, so a [`Candidate`] names the
//! expressions between the borrow and its use, and [`super::spots`] asks where each was written.

use std::collections::HashMap;

use hir_def::expr_store::path::{GenericArg, Path as HirPath};
use hir_def::expr_store::scope::ExprScopes;
use hir_def::expr_store::{ExpressionStore, StoreVisitor};
use hir_def::hir::{
    BindingAnnotation, BindingId, ClosureKind, Expr, ExprId, ExprOrPatId, LabelId, LoopSource, Pat, PatId, Statement, UnaryOp,
};
use hir_def::resolver::{ResolveValueResult, ValueNs, resolver_for_scope};
use hir_def::type_ref::{Rawness, TypeRef, TypeRefId};
use hir_def::{AdtId, CallableDefId, DefWithBodyId, FunctionId, HasModule, ItemContainerId, Lookup, TraitId, VariantId};
use hir_expand::name::Name;
use hir_ty::method_resolution::{InherentImpls, TraitImpls};
use hir_ty::next_solver::{ClauseKind, DbInterner, GenericArgs, Ty, TyKind};
use hir_ty::{Adjust, Adjustment, AutoBorrow, ParamEnvAndCrate};
use ra_ap_hir_def as hir_def;
use ra_ap_hir_expand as hir_expand;
use ra_ap_hir_ty as hir_ty;
use ra_ap_rustc_type_ir::fast_reject::{TreatParams, simplify_type};
use ra_ap_rustc_type_ir::inherent::{BoundExistentialPredicates as _, GenericArgs as _, IntoKind};
use ra_ap_rustc_type_ir::{AliasTy, AliasTyKind, TypeVisitableExt};

use super::{Candidate, Cx, Lint};

const DEREFERENCED: &str = "this expression creates a reference which is immediately dereferenced by the compiler";
const BORROWED: &str = "this expression borrows a value the compiler would automatically borrow";

/// Whether a coercion to a type stays what it is when the expression is another: clippy's `TyCoercionStability`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stability {
    Deref,
    Reborrow,
    None,
}

/// What clippy has seen of a chain of reference operations. Without `explicit_deref_methods`, which is `pedantic`: where that is
/// on, a `Deref::deref(&x)` is one of its findings.
#[derive(Debug, Clone)]
enum State {
    /// A finding is said of the chain's start, and `count` more borrows belong to it.
    Said {
        count: usize,
        stability: Stability,
        field: Option<Name>,
    },
    Borrow,
    Reborrow,
    Deref,
    DerefField(Name),
}

/// Where a value is used: past the blocks, branches and `break`s that only hand it on.
struct Use {
    /// The expression that uses it, or none: a statement, or what the body is of.
    node: Node,
    /// The expression whose adjustments the value gets: itself, or the first around it that has any.
    adjusted: ExprId,
    moved: bool,
    /// The expressions from the value to its use.
    through: Vec<ExprId>,
}

#[derive(Debug, Clone, Copy)]
enum Node {
    /// This expression, and which of its children has the value.
    Expr(ExprId, ExprId),
    Let(Option<TypeRefId>),
    /// The value of the whole body.
    Body,
    Other,
}

/// Each expression's parent.
struct Parents {
    of: Vec<Option<ExprId>>,
}

impl Parents {
    fn get(&self, expr: ExprId) -> Option<ExprId> {
        self.of[index(expr)]
    }
}

fn index(expr: ExprId) -> usize {
    u32::from(expr.into_raw()) as usize
}

struct Children<'a> {
    store: &'a ExpressionStore,
    found: Vec<ExprId>,
}

impl StoreVisitor for Children<'_> {
    fn on_expr(&mut self, expr: ExprId) {
        self.found.push(expr);
    }
    fn on_anon_const_expr(&mut self, expr: ExprId) {
        self.found.push(expr);
    }
    fn on_pat(&mut self, pat: PatId) {
        self.store.visit_pat_children(pat, self);
    }
}

impl<'db> Cx<'db> {
    pub(super) fn needless_borrows(&self, out: &mut Vec<Candidate>) {
        // Most bodies have no borrow that the compiler dereferences, where it is written or as the value of a block.
        let dereferenced = |(id, expr): (ExprId, &Expr)| {
            matches!(expr, Expr::Ref { .. } | Expr::Block { .. } | Expr::If { .. } | Expr::Match { .. } | Expr::Break { .. })
                && matches!(self.adjustments(id), [Adjustment { kind: Adjust::Deref(_), .. }, ..])
        };
        let borrows = self.body.exprs().any(|(_, e)| matches!(e, Expr::Ref { .. })) && self.body.exprs().any(dereferenced);
        let doubled = self.doubled();
        if !borrows && doubled.is_empty() {
            return;
        }
        let mut parents = Parents { of: vec![None; self.body.exprs().map(|(id, _)| index(id) + 1).max().unwrap_or(0)] };
        let mut order = Vec::new();
        let mut todo = vec![self.body.root_expr()];
        while let Some(expr) = todo.pop() {
            order.push(expr);
            let mut children = Children { store: self.body, found: Vec::new() };
            self.body.visit_expr_children(expr, &mut children);
            children.found.iter().for_each(|c| parents.of[index(*c)] = Some(expr));
            todo.append(&mut children.found);
        }
        // An expression comes after its parent, whose state it takes.
        let mut states: Vec<Option<State>> = vec![None; parents.of.len()];
        for expr in order {
            let state = states[index(expr)].take();
            if let Some((inner, state)) = self.step(expr, state, &parents, out) {
                states[index(inner)] = state;
            }
        }
        self.patterns(doubled, &parents, out);
    }

    /// The bindings by `ref` of what is a shared reference already.
    fn doubled(&self) -> Vec<BindingId> {
        let is_shared = |ty: Ty<'db>| matches!(ty.as_reference(), Some((_, _, m)) if m.is_not());
        let doubled = |id: BindingId| self.infer.binding_ty(id).as_reference().is_some_and(|(inner, ..)| is_shared(inner));
        let by_ref = self.body.bindings().filter(|(_, b)| b.mode == BindingAnnotation::Ref);
        by_ref.map(|(id, _)| id).filter(|id| doubled(*id)).collect()
    }

    /// A `ref` that gives a reference to a reference, where each use is dereferenced twice. With another use it is
    /// `ref_binding_to_reference`'s.
    fn patterns(&self, bindings: Vec<BindingId>, parents: &Parents, out: &mut Vec<Candidate>) {
        if bindings.is_empty() {
            return;
        }
        let scopes = ExprScopes::of(self.db, self.def);
        // `None` once a use needs both references. The others are what has to be written where it stands.
        let mut found: HashMap<BindingId, Option<Vec<ExprOrPatId>>> = bindings.iter().map(|b| (*b, Some(Vec::new()))).collect();
        for (expr, path) in self.body.exprs() {
            let Expr::Path(path) = path else { continue };
            if !matches!(path.segments().iter().next(), Some(s) if bindings.iter().any(|b| self.body[*b].name == *s.name)) {
                continue;
            }
            let resolver = resolver_for_scope(self.db, self.def, scopes.scope_for(expr));
            let named = resolver.resolve_path_in_value_ns(self.db, path, self.body.expr_path_hygiene(expr));
            let Some(ResolveValueResult::ValueNs(ValueNs::LocalBinding(binding))) = named else { continue };
            let Some(uses) = found.get_mut(&binding) else { continue };
            if matches!(self.adjustments(expr), [Adjustment { kind: Adjust::Deref(_), .. }, Adjustment { kind: Adjust::Deref(_), .. }, ..])
            {
                continue;
            }
            match parents.get(expr).map(|at| (at, &self.body[at])) {
                Some((_, Expr::Field { .. })) => {}
                Some((at, Expr::UnaryOp { op: UnaryOp::Deref, .. })) => {
                    if let Some(uses) = uses {
                        uses.push(at.into());
                    }
                }
                _ => *uses = None,
            }
        }
        for binding in bindings {
            let Some(mut through) = found.remove(&binding).flatten() else { continue };
            // An or-pattern can have more than one of them. clippy's finding is at the first.
            let mut pats = self.body.pats().filter(|(_, p)| matches!(p, Pat::Bind { id, .. } if *id == binding)).map(|(id, _)| id);
            let Some(first) = pats.next() else { continue };
            through.extend(pats.map(ExprOrPatId::from));
            let message = "this pattern creates a reference to a reference".to_owned();
            out.push(Candidate { at: first.into(), lint: Lint::NeedlessBorrow, message, through });
        }
    }

    /// One step of clippy's `check_expr`: the operand of a reference operation, and the state that it gets.
    fn step(&self, expr: ExprId, state: Option<State>, parents: &Parents, out: &mut Vec<Candidate>) -> Option<(ExprId, Option<State>)> {
        let (inner, is_borrow) = match self.body[expr] {
            Expr::Ref { expr: inner, rawness: Rawness::Ref, .. } => (inner, true),
            Expr::UnaryOp { expr: inner, op: UnaryOp::Deref } if !self.infer.expr_ty(inner).is_raw_ptr() => (inner, false),
            _ => return None,
        };
        let inner_ty = self.infer.expr_ty(inner);
        let next = match (state, is_borrow) {
            (None, true) => self.borrow(expr, inner, parents, out),
            (None, false) => self.deref(expr, inner_ty, parents),
            (Some(State::Said { count, stability, field }), true) if count != 0 => Some(State::Said { count: count - 1, stability, field }),
            (Some(State::Said { stability, .. }), true) => (stability == Stability::Deref).then_some(State::Borrow),
            (Some(State::Said { stability, field, .. }), false) => match field {
                Some(name) if !has_field(self, inner_ty, &name) => Some(State::DerefField(name)),
                _ => (stability == Stability::Deref).then_some(State::Deref),
            },
            (Some(State::Borrow), false) if inner_ty.is_ref() => Some(State::Reborrow),
            (Some(State::Borrow | State::Reborrow | State::Deref), false) => Some(State::Deref),
            (Some(State::DerefField(name)), false) if !has_field(self, inner_ty, &name) => Some(State::DerefField(name)),
            // The chain ends here, and this operation with it.
            (Some(_), _) => None,
        };
        Some((inner, next))
    }

    /// The state that a `*` starts: it takes the operations in it, which then start nothing.
    fn deref(&self, expr: ExprId, inner_ty: Ty<'db>, parents: &Parents) -> Option<State> {
        let site = self.use_of(expr, parents);
        if let Node::Expr(at, _) = site.node
            && let Expr::Field { name, .. } = &self.body[at]
            && !site.moved
            && !has_field(self, inner_ty, name)
        {
            return Some(State::DerefField(name.clone()));
        }
        let receiver =
            matches!(site.node, Node::Expr(at, child) if matches!(self.body[at], Expr::MethodCall { receiver, .. } if receiver == child));
        (inner_ty.is_ref() && !receiver && self.stability(&site, parents) == Stability::Deref).then_some(State::Deref)
    }

    /// The state that a `&` starts, and the finding if it isn't needed.
    fn borrow(&self, expr: ExprId, inner: ExprId, parents: &Parents, out: &mut Vec<Candidate>) -> Option<State> {
        let site = self.use_of(expr, parents);
        let adjustments = self.adjustments(site.adjusted);
        // How often the borrow is dereferenced, and what happens to it then.
        let mut rest = adjustments.iter();
        let mut derefs = 0;
        let next = loop {
            match rest.next() {
                Some(a) if matches!(a.kind, Adjust::Deref(_)) => {
                    derefs += 1;
                    if !a.target.as_ref().is_ref() {
                        break rest.next();
                    }
                }
                other => break other,
            }
        };
        let stability = self.stability(&site, parents);
        let field = match site.node {
            Node::Expr(at, _) if !site.moved => match &self.body[at] {
                Expr::Field { name, .. } => Some(name.clone()),
                _ => None,
            },
            _ => None,
        };
        let (required, message) = if derefs > 0 && self.borrows_by_itself(&site, expr, inner, adjustments) {
            (1, if derefs == 1 { BORROWED } else { DEREFERENCED })
        } else if matches!(next, Some(Adjustment { kind: Adjust::Borrow(AutoBorrow::Ref(m)), .. }) if hir_ty::next_solver::Mutability::from(*m).is_mut())
            && stability == Stability::None
        {
            (3, DEREFERENCED)
        } else {
            (2, DEREFERENCED)
        };
        if derefs >= required {
            // Without `&` in `&*pointer` rustc would warn of an implicit reference.
            let of_a_pointer = matches!(self.body[inner], Expr::UnaryOp { expr, op: UnaryOp::Deref } if self.adjusted(expr).is_raw_ptr());
            if !of_a_pointer {
                let message = message.to_owned();
                out.push(Candidate {
                    at: expr.into(),
                    lint: Lint::NeedlessBorrow,
                    message,
                    through: site.through.into_iter().map(Into::into).collect(),
                });
            }
            return Some(State::Said { count: derefs - required, stability, field });
        }
        let plain = |a: &Adjustment| matches!(a.kind, Adjust::Deref(_) | Adjust::Borrow(_));
        (stability == Stability::Deref && next.is_none_or(plain) && rest.all(plain)).then_some(State::Borrow)
    }

    fn adjustments(&self, expr: ExprId) -> &'db [Adjustment] {
        self.infer.expr_adjustment(expr).unwrap_or_default()
    }

    fn adjusted(&self, expr: ExprId) -> Ty<'db> {
        self.adjustments(expr).last().map_or_else(|| self.infer.expr_ty(expr), |a| a.target.as_ref())
    }

    /// clippy's `get_expr_use_site`.
    fn use_of(&self, expr: ExprId, parents: &Parents) -> Use {
        let mut site = Use { node: Node::Body, adjusted: expr, moved: false, through: Vec::new() };
        let mut child = expr;
        while let Some(at) = parents.get(child) {
            site.through.push(at);
            let hands_on = match &self.body[at] {
                Expr::Match { expr, .. } if *expr == child => false,
                Expr::Match { arms, .. } => arms.iter().any(|arm| arm.expr == child),
                Expr::If { condition, .. } => *condition != child,
                Expr::Break { label, .. } => {
                    site.take(at, self);
                    let Some(target) = self.left_by(at, *label, parents) else { break };
                    child = target;
                    continue;
                }
                Expr::Block { statements, tail, .. } => {
                    let init = |s: &Statement| match s {
                        Statement::Let { initializer, type_ref, .. } if *initializer == Some(child) => Some(*type_ref),
                        _ => None,
                    };
                    if let Some(type_ref) = statements.iter().find_map(init) {
                        // The block isn't between the two.
                        site.through.pop();
                        site.node = Node::Let(type_ref);
                        return site;
                    }
                    *tail == Some(child)
                }
                _ => false,
            };
            if !hands_on {
                site.node = match self.body[at] {
                    Expr::Block { .. } | Expr::Match { .. } | Expr::If { .. } => Node::Other,
                    _ => Node::Expr(at, child),
                };
                return site;
            }
            site.take(at, self);
            child = at;
        }
        site
    }

    /// The block or the loop that a `break` leaves.
    fn left_by(&self, at: ExprId, label: Option<LabelId>, parents: &Parents) -> Option<ExprId> {
        let around = std::iter::successors(parents.get(at), |e| parents.get(*e));
        let mut around = around.take_while(|e| !matches!(self.body[*e], Expr::Closure { .. }));
        around.find(|e| match &self.body[*e] {
            Expr::Loop { label: own, source, .. } => match label {
                Some(label) => *own == Some(label),
                None => matches!(source, LoopSource::Loop),
            },
            Expr::Block { label: own, .. } => label.is_some() && *own == label,
            _ => false,
        })
    }

    /// Whether the place would borrow the value without a `&`: a callee, the base of a field, and a receiver whose method
    /// stays the one that is found.
    fn borrows_by_itself(&self, site: &Use, expr: ExprId, inner: ExprId, adjustments: &[Adjustment]) -> bool {
        let Node::Expr(at, child) = site.node else { return false };
        if site.moved {
            return false;
        }
        match &self.body[at] {
            // `DerefMut` isn't applied by itself to a `ManuallyDrop` in a union's field.
            Expr::Field { .. } if matches!(self.body[inner], Expr::Field { .. }) => !self.derefs_manually_drop(adjustments, expr),
            Expr::Field { .. } => true,
            Expr::Call { callee, .. } => *callee == child,
            Expr::MethodCall { receiver, method_name, .. } if *receiver == child => {
                !self.finds_another(at, self.adjusted(site.adjusted), method_name)
            }
            _ => false,
        }
    }

    fn derefs_manually_drop(&self, adjustments: &[Adjustment], expr: ExprId) -> bool {
        let Some(manually_drop) = self.lang_items().ManuallyDrop else { return false };
        let mut ty = self.infer.expr_ty(expr);
        adjustments.iter().any(|a| {
            let from = std::mem::replace(&mut ty, a.target.as_ref());
            matches!(a.kind, Adjust::Deref(Some(by)) if by.0.is_mut())
                && matches!(from.as_adt(), Some((AdtId::StructId(s), _)) if s == manually_drop)
        })
    }

    /// Whether a trait's method, called on a receiver of type `ty`, may be another one without the borrow.
    fn finds_another(&self, call: ExprId, ty: Ty<'db>, name: &Name) -> bool {
        let db = self.db;
        let Some((f, args)) = self.infer.method_resolution(call) else { return false };
        let Some(trait_) = self.trait_of(f) else { return false };
        let TyKind::Ref(_, referent, _) = ty.kind() else { return false };
        let takes = db.callable_item_signature(f.into()).instantiate_identity().skip_norm_wip().skip_binder().inputs().first().copied();
        let on = if takes.is_some_and(Ty::is_ref) { referent } else { ty };
        if on.is_ref() && self.implements(on, trait_, matches!(f.lookup(db).container, ItemContainerId::TraitId(_)).then_some(args)) {
            return true;
        }
        if let Some((adt, _)) = on.as_adt()
            && has_inherent_method(self, adt, on, name)
        {
            return true;
        }
        let scopes = ExprScopes::of(db, self.def);
        let resolver = resolver_for_scope(db, self.def, scopes.scope_for(call));
        let mut others = resolver.traits_in_scope(db).into_iter().filter(|t| *t != trait_ && has_method(self, *t, name)).peekable();
        others.peek().is_some() && others.any(|t| self.may_implement(on, t))
    }

    fn trait_of(&self, f: FunctionId) -> Option<TraitId> {
        match f.lookup(self.db).container {
            ItemContainerId::TraitId(t) => Some(t),
            ItemContainerId::ImplId(i) => self.db.impl_trait(i).map(|t| t.skip_binder().def_id.0),
            _ => None,
        }
    }

    /// Whether the type implements the trait, with the parameters that the call has for it.
    fn implements(&self, ty: Ty<'db>, trait_: TraitId, call: Option<GenericArgs<'db>>) -> bool {
        let db = self.db;
        let env = self.env();
        let interner = DbInterner::new_with(db, env.krate);
        let count = GenericArgs::identity_for_item(interner, trait_.into()).len();
        match call {
            Some(call) if call.len() >= count && count > 0 => {
                let args = std::iter::once(ty.into()).chain(call.iter().take(count).skip(1));
                hir_ty::traits::implements_trait_unique_with_args(db, env, trait_, GenericArgs::new_from_iter(args))
            }
            _ => hir_ty::traits::implements_trait_unique(ty, db, env, trait_),
        }
    }

    /// Whether the trait has an `impl` for a type like this one, or for every type.
    fn may_implement(&self, ty: Ty<'db>, trait_: TraitId) -> bool {
        let (db, krate) = (self.db, self.def.krate(self.db));
        let simple = simplify_type(DbInterner::new_with(db, krate), ty, TreatParams::AsRigid);
        let has = |impls: &TraitImpls<'db>| match &simple {
            Some(simple) => impls.has_impls_for_trait_and_self_ty(trait_, simple),
            None => !impls.blanket_impls(trait_).is_empty(),
        };
        let mut blocks = self.body.blocks(db).map(|(block, _)| block);
        blocks.any(|block| TraitImpls::for_block(db, block).is_some_and(has))
            || krate.transitive_deps(db).into_iter().any(|krate| has(TraitImpls::for_crate(db, krate)))
    }

    pub(super) fn env(&self) -> ParamEnvAndCrate<'db> {
        ParamEnvAndCrate { param_env: self.db.trait_environment(self.def.generic_def(self.db)), krate: self.def.krate(self.db) }
    }

    /// clippy's `for_defined_ty` of the type that the place is written with.
    fn stability(&self, site: &Use, parents: &Parents) -> Stability {
        let db = self.db;
        match site.node {
            Node::Other | Node::Let(None) => Stability::None,
            Node::Let(Some(written)) => self.of_written(written),
            Node::Body => match self.def {
                DefWithBodyId::FunctionId(f) => self.of_output(f),
                DefWithBodyId::ConstId(c) => {
                    db.value_ty(c.into()).map_or(Stability::None, |t| of_ty(t.instantiate_identity().skip_norm_wip(), false))
                }
                DefWithBodyId::StaticId(s) => {
                    db.value_ty(s.into()).map_or(Stability::None, |t| of_ty(t.instantiate_identity().skip_norm_wip(), false))
                }
                DefWithBodyId::VariantId(_) => Stability::None,
            },
            Node::Expr(at, child) => match &self.body[at] {
                Expr::Return { .. } => {
                    let mut around = std::iter::successors(parents.get(at), |e| parents.get(*e));
                    match around.find(|e| matches!(self.body[*e], Expr::Closure { .. })) {
                        Some(closure) => self.of_closure(closure),
                        None => match self.def {
                            DefWithBodyId::FunctionId(f) => self.of_output(f),
                            _ => Stability::None,
                        },
                    }
                }
                Expr::Closure { .. } => self.of_closure(at),
                Expr::RecordLit { fields, .. } => {
                    let field = fields.iter().find(|f| f.expr == child).map(|f| &f.name);
                    let of = field.zip(self.infer.variant_resolution_for_expr(at));
                    of.and_then(|(name, variant)| self.field_ty(variant, name)).map_or(Stability::None, |t| of_ty(t, false))
                }
                Expr::Call { callee, args } => match args.iter().position(|a| *a == child) {
                    Some(n) => self.of_argument(*callee, n),
                    None => Stability::None,
                },
                Expr::MethodCall { args, .. } => {
                    let n = args.iter().position(|a| *a == child).map_or(0, |n| n + 1);
                    let f = self.infer.method_resolution(at).map(|(f, _)| f);
                    f.map_or(Stability::None, |f| self.of_input(f.into(), n))
                }
                _ => Stability::None,
            },
        }
    }

    fn field_ty(&self, variant: VariantId, name: &Name) -> Option<Ty<'db>> {
        let field = variant.fields(self.db).field(name)?;
        Some(self.db.field_types(variant)[field].ty().instantiate_identity().skip_norm_wip())
    }

    fn of_closure(&self, closure: ExprId) -> Stability {
        match self.body[closure] {
            Expr::Closure { ret_type: Some(written), closure_kind: ClosureKind::Closure, .. } => self.of_written(written),
            _ => Stability::None,
        }
    }

    fn of_output(&self, f: FunctionId) -> Stability {
        let signature = self.db.callable_item_signature(f.into()).instantiate_identity().skip_norm_wip().skip_binder();
        of_ty(signature.output(), true)
    }

    fn of_input(&self, f: CallableDefId, n: usize) -> Stability {
        let signature = self.db.callable_item_signature(f).instantiate_identity().skip_norm_wip().skip_binder();
        signature.inputs().get(n).map_or(Stability::None, |t| of_ty(*t, false))
    }

    /// clippy's `expr_sig`: a function that the callee names by its signature, another value by its type's.
    fn of_argument(&self, callee: ExprId, n: usize) -> Stability {
        if let Expr::Path(path) = &self.body[callee]
            && let TyKind::FnDef(id, _) = self.infer.expr_ty(callee).kind()
            && !self.is_local(callee, path)
        {
            return self.of_input(id.0, n);
        }
        let mut ty = self.adjusted(callee).strip_references();
        while let Some(boxed) = ty.boxed_ty() {
            ty = boxed;
        }
        if let TyKind::Closure(id, _) = ty.kind() {
            // A parameter without a type is one that is inferred. Another body's closure can't be named.
            let written = match &self.body[id.0.loc(self.db).expr] {
                Expr::Closure { arg_types, .. } => arg_types.get(n).copied().flatten(),
                _ => None,
            };
            return written.map_or(Stability::None, |t| self.of_written(t));
        }
        let interner = DbInterner::new_with(self.db, self.def.krate(self.db));
        if let Some(signature) = ty.callable_sig(interner) {
            return signature.skip_binder().inputs().get(n).map_or(Stability::None, |t| of_ty(*t, false));
        }
        let inputs = self.inputs_by_bounds(ty).and_then(Ty::as_tuple);
        inputs.and_then(|i| i.iter().nth(n)).map_or(Stability::None, |t| of_ty(t, false))
    }

    /// What a `dyn Fn(..)` or a type with such a bound takes, as a tuple.
    fn inputs_by_bounds(&self, ty: Ty<'db>) -> Option<Ty<'db>> {
        let items = self.lang_items();
        let is_fn = |t: TraitId| [items.Fn, items.FnMut, items.FnOnce].contains(&Some(t));
        if let TyKind::Dynamic(bounds, _) = ty.kind() {
            let bound = bounds.principal()?.skip_binder();
            return is_fn(bound.def_id.0).then(|| bound.args.types().next()).flatten();
        }
        let of = |clause: hir_ty::next_solver::Clause<'db>| {
            let ClauseKind::Trait(bound) = clause.kind().skip_binder() else { return None };
            (is_fn(bound.def_id().0) && bound.self_ty() == ty).then(|| bound.trait_ref.args.types().nth(1)).flatten()
        };
        let own = ty.impl_trait_bounds(self.db).into_iter().flatten().find_map(of);
        own.or_else(|| self.env().param_env.clauses().iter().find_map(of))
    }

    /// clippy's `for_hir_ty`: the stability of a type as it is written.
    fn of_written(&self, written: TypeRefId) -> Stability {
        let TypeRef::Reference(of) = &self.body[written] else { return Stability::None };
        let mut ty = of.ty;
        loop {
            return match &self.body[ty] {
                TypeRef::Reference(of) => {
                    ty = of.ty;
                    continue;
                }
                TypeRef::Path(path) if last_has_infer(self.body, path) => Stability::Reborrow,
                TypeRef::ImplTrait(_) | TypeRef::DynTrait(_) | TypeRef::Placeholder | TypeRef::Error => Stability::Reborrow,
                _ => Stability::Deref,
            };
        }
    }
}

/// Whether an argument of the path's last segment is inferred somewhere in it.
fn last_has_infer(store: &ExpressionStore, path: &HirPath) -> bool {
    let args = path.segments().last().and_then(|s| s.args_and_bindings).into_iter().flat_map(|a| a.args.iter());
    args.into_iter().any(|arg| matches!(arg, GenericArg::Type(ty) if has_infer(store, *ty)))
}

fn has_infer(store: &ExpressionStore, ty: TypeRefId) -> bool {
    let has = |ty: &TypeRefId| has_infer(store, *ty);
    match &store[ty] {
        TypeRef::Placeholder | TypeRef::ImplTrait(_) | TypeRef::Error => true,
        TypeRef::Tuple(of) => of.iter().any(has),
        TypeRef::Path(path) => {
            path.segments().iter().filter_map(|s| s.args_and_bindings).flat_map(|a| a.args.iter()).any(|arg| match arg {
                GenericArg::Type(ty) => has(ty),
                _ => false,
            })
        }
        TypeRef::RawPtr(of, _) | TypeRef::Slice(of) => has(of),
        TypeRef::Reference(of) => has(&of.ty),
        TypeRef::Array(of) => has(&of.ty),
        TypeRef::Fn(of) => of.params.iter().any(|(_, ty)| has(ty)),
        _ => false,
    }
}

/// clippy's `for_mir_ty`: the stability of the type that an item's signature has.
fn of_ty(ty: Ty<'_>, returned: bool) -> Stability {
    let TyKind::Ref(_, mut ty, _) = ty.kind() else { return Stability::None };
    while let TyKind::Ref(_, of, _) = ty.kind() {
        ty = of;
    }
    let inferred = match ty.kind() {
        TyKind::Param(_) => !returned,
        TyKind::Alias(AliasTy { kind: AliasTyKind::Opaque { .. }, .. }) => true,
        TyKind::Alias(_) => !returned && ty.has_non_region_param(),
        TyKind::Infer(_) | TyKind::Error(_) | TyKind::Bound(..) | TyKind::Placeholder(_) | TyKind::Dynamic(..) => true,
        TyKind::Adt(..) => ty.has_placeholders() || ty.has_opaque_types() || (!returned && ty.has_non_region_param()),
        _ => false,
    };
    if inferred { Stability::Reborrow } else { Stability::Deref }
}

/// Whether a struct has a field of this name, so that a `*` before the access chooses which one is meant.
fn has_field(cx: &Cx<'_>, ty: Ty<'_>, name: &Name) -> bool {
    matches!(ty.as_adt(), Some((AdtId::StructId(s), _)) if VariantId::from(s).fields(cx.db).field(name).is_some())
}

fn has_method(cx: &Cx<'_>, trait_: TraitId, name: &Name) -> bool {
    trait_.trait_items(cx.db).items.iter().any(|(n, item)| n == name && matches!(item, hir_def::AssocItemId::FunctionId(_)))
}

fn has_inherent_method<'db>(cx: &Cx<'db>, adt: AdtId, ty: Ty<'db>, name: &Name) -> bool {
    let db = cx.db;
    let krate = adt.krate(db);
    let Some(simple) = simplify_type(DbInterner::new_with(db, krate), ty, TreatParams::AsRigid) else { return false };
    let mut found = false;
    let mut look = |impls: &InherentImpls<'db>| {
        let mut items = impls.for_self_ty(&simple).iter().flat_map(|i| &i.impl_items(db).items);
        found |= items.any(|(n, item)| n == name && matches!(item, hir_def::AssocItemId::FunctionId(_)));
    };
    look(InherentImpls::for_crate(db, krate));
    cx.body.blocks(db).filter_map(|(block, _)| InherentImpls::for_block(db, block).as_deref()).for_each(&mut look);
    found
}

impl Use {
    /// Goes past an expression that hands the value on: its adjustments are the value's if that has none.
    fn take(&mut self, at: ExprId, cx: &Cx<'_>) {
        self.moved = true;
        if cx.adjustments(self.adjusted).is_empty() {
            self.adjusted = at;
        }
    }
}
