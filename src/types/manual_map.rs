//! `manual_map`, ported from clippy 1.100.1's `matches/manual_map.rs` and `matches/manual_utils.rs`: a `match` or an
//! `if let` that does by hand what `Option::map` does.
//!
//! What clippy asks of rustc's types, rust-analyzer's answer here: whether both sides are an `Option`, whether the mapped value
//! needs a coercion that `map` wouldn't make (`expr_requires_coercion`), and whether it can move into a closure, by how it
//! uses the variables around it (`can_move_expr_to_closure`, `capture_local_usage`). The functions have clippy's rules in
//! clippy's order, and say which of its functions they are.

use super::bodies::{Verdict, is_unknown};
use crate::config::Aside;
use crate::suggest::Told;
use ra_ap_hir::Safety;
use ra_ap_hir_def::expr_store::path::Path;
use ra_ap_hir_def::expr_store::{Body, ExpressionStore, HygieneId, StoreVisitor};
use ra_ap_hir_def::hir::{Array, BinaryOp, BindingAnnotation, BindingId, Expr, ExprId, LabelId, MatchArm, Pat, PatId, Statement, UnaryOp};
use ra_ap_hir_def::lang_item::{LangItems, lang_items};
use ra_ap_hir_def::resolver::{HasResolver, Resolver, ValueNs};
use ra_ap_hir_def::{AdtId, CallableDefId, DefWithBodyId, EnumVariantId, HasModule, Lookup, VariantId};
use ra_ap_hir_ty::closure_analysis::{BorrowKind, UpvarCapture};
use ra_ap_hir_ty::db::HirDatabase;
use ra_ap_hir_ty::next_solver::infer::{DbInternerInferExt, InferCtxt};
use ra_ap_hir_ty::next_solver::{DbInterner, Mutability, ParamEnv, Ty, TyKind, TypingMode};
use ra_ap_hir_ty::{Adjust, AutoBorrow, ByRef, InferenceResult, OverloadedDeref};
use ra_ap_ide_db::RootDatabase;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

const MESSAGE: &str = "manual implementation of `Option::map`";

/// A `match` of two arms without guards, or an `if let` with an `else`.
#[derive(Clone, Copy)]
pub(super) struct Candidate {
    pub(super) id: ExprId,
    scrutinee: ExprId,
    then: (PatId, ExprId),
    /// The other pattern, which an `if let` has none of.
    other: (Option<PatId>, ExprId),
}

impl Candidate {
    pub(super) fn of(body: &ExpressionStore, id: ExprId) -> Option<Candidate> {
        match &body[id] {
            Expr::Match { expr, arms } => {
                let [MatchArm { pat, guard: None, expr: then }, MatchArm { pat: other, guard: None, expr: or }] = **arms else {
                    return None;
                };
                Some(Candidate { id, scrutinee: *expr, then: (pat, then), other: (Some(other), or) })
            }
            Expr::If { condition, then_branch, else_branch: Some(or) } => {
                let Expr::Let { pat, expr } = body[*condition] else { return None };
                Some(Candidate { id, scrutinee: expr, then: (pat, *then_branch), other: (None, *or) })
            }
            _ => None,
        }
    }

    /// Whether it looks like one before anything is resolved: one side calls something with one value, the other is a name.
    pub(super) fn may_fire(&self, body: &ExpressionStore) -> bool {
        let calls = |e: ExprId| matches!(&body[inside(body, e, false)], Expr::Call { args, .. } if args.len() == 1);
        let names = |e: ExprId| matches!(body[inside(body, e, true)], Expr::Path(_));
        let (a, b) = (self.then.1, self.other.1);
        (calls(a) && names(b)) || (calls(b) && names(a))
    }
}

/// The value of `e` when it is a block of nothing else, however deep; an unsafe one is left when `safe`.
fn inside(body: &ExpressionStore, mut e: ExprId, safe: bool) -> ExprId {
    while let Expr::Block { statements, tail: Some(tail), unsafe_, .. } = &body[e] {
        if !statements.is_empty() || (safe && matches!(unsafe_, ra_ap_hir_def::hir::Unsafe::Yes)) {
            break;
        }
        e = *tail;
    }
    e
}

/// Clippy's `CaptureKind`, from the least to the most: what two uses come to is the greater.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Capture {
    Ref,
    Mut,
    Use,
    Value,
}

impl From<Mutability> for Capture {
    fn from(m: Mutability) -> Capture {
        if m.is_mut() { Capture::Mut } else { Capture::Ref }
    }
}

/// Clippy's `OptionPat`.
enum OptionPat {
    Wild,
    None,
    Some { inner: PatId, refs: usize },
}

/// What is directly around an expression, as far as it says how a variable in it is used.
enum Around {
    /// `&` or `&mut`.
    Ref(Mutability),
    Index(ExprId),
    Deref(ExprId),
    Field(ExprId),
    /// It is assigned to.
    Target,
    /// The value of a `let` in a condition.
    Condition(PatId),
    /// The value of a `let` statement.
    Init(PatId),
    /// The value of a `match`, with its patterns.
    Matched(Vec<PatId>),
}

/// The body that candidates are in.
pub(super) struct Reader<'db> {
    db: &'db RootDatabase,
    def: DefWithBodyId,
    pub(super) body: &'db Body,
    pub(super) infer: &'db InferenceResult<'db>,
    known: &'db LangItems,
    around: HashMap<ExprId, Around>,
    resolver: RefCell<Resolver<'db>>,
    env: ParamEnv<'db>,
    context: InferCtxt<'db>,
}

impl<'db> Reader<'db> {
    pub(super) fn new(db: &'db RootDatabase, def: DefWithBodyId, body: &'db Body, infer: &'db InferenceResult<'db>) -> Reader<'db> {
        let krate = def.krate(db);
        Reader {
            db,
            def,
            body,
            infer,
            known: lang_items(db, krate),
            around: around(body),
            resolver: RefCell::new(def.resolver(db)),
            env: db.trait_environment(def.generic_def(db)),
            context: DbInterner::new_with(db, krate).infer_ctxt().build(TypingMode::non_body_analysis()),
        }
    }

    /// Clippy's `check_with`. `written` says of a pattern or a call whether it is in the file and not made by a macro.
    /// The finding waits for the [`Aside`], if there is one, to be allowed.
    pub(super) fn verdict(&self, of: &Candidate, written: &dyn Fn(Result<ExprId, PatId>) -> bool) -> (Verdict, Option<Aside>, Told) {
        self.check(of, written).unwrap_or((Verdict::Quiet, None, Told::Nothing))
    }

    fn check(&self, of: &Candidate, written: &dyn Fn(Result<ExprId, PatId>) -> bool) -> Option<(Verdict, Option<Aside>, Told)> {
        const UNKNOWN: Option<(Verdict, Option<Aside>, Told)> = Some((Verdict::Unknown, None, Told::Nothing));
        let then = self.option_pattern(of.then.0, of.then.1, written)?;
        let other = of.other.0.map_or(Some(OptionPat::Wild), |p| self.option_pattern(p, of.other.1, written))?;
        let ((inner, refs), some, none, wild) = match (then, other) {
            (OptionPat::Some { inner, refs }, other @ (OptionPat::Wild | OptionPat::None)) => {
                ((inner, refs), of.then.1, of.other.1, matches!(other, OptionPat::Wild))
            }
            (other @ (OptionPat::Wild | OptionPat::None), OptionPat::Some { inner, refs }) => {
                ((inner, refs), of.other.1, of.then.1, matches!(other, OptionPat::Wild))
            }
            _ => return None,
        };
        if !self.is_none(self.value(inside(self.body, none, true))) || matches!(self.body[inner], Pat::Or(_)) {
            return None;
        }
        let some = inside(self.body, some, false);
        let mapped = self.wrapped(some).filter(|_| written(Ok(some)))?;

        let (scrutinee, result) = (self.infer.expr_ty(of.scrutinee), self.infer.expr_ty(of.id));
        let (scrutinee, count, mutable) = peel(scrutinee);
        if is_unknown(scrutinee) || is_unknown(result) || is_unknown(self.infer.expr_ty(mapped)) {
            return UNKNOWN;
        }
        if !self.is_option(scrutinee) || !self.is_option(result) {
            return None;
        }
        if self.requires_coercion(of.id) {
            return None;
        }
        let explicit = self.explicit_ref(inner);
        let by_ref = explicit.or_else(|| (count != refs).then_some(mutable));
        let captures = self.captures(mapped)?;
        if let Some(by_ref) = by_ref {
            let mut base = of.scrutinee;
            while let Expr::Field { expr, .. } | Expr::Ref { expr, .. } = &self.body[base] {
                base = *expr;
            }
            let used = self.local(base).and_then(|local| captures.get(&local));
            if used.is_some_and(|&used| used > Capture::Ref || by_ref.is_mut()) {
                return None;
            }
        }
        let mut aside = self.infer.expr_ty(mapped).is_unit().then_some(Aside::OptionMapUnitFn);
        if let Pat::Bind { id, subpat: None } = self.body[inner] {
            if by_ref.is_some() && self.local(mapped) == Some(id) {
                aside = Some(Aside::MatchAsRef);
            }
        } else if wild || explicit.is_some() {
            return None;
        }
        let is_a_function_s = matches!(self.body[inner], Pat::Bind { id, subpat: None } if self.passes_alone(mapped, id));
        let told = Told::Mapped { by_ref: by_ref.map(Mutability::is_mut), is_a_function_s };
        Some((Verdict::Fires(MESSAGE), aside, told))
    }

    /// Clippy's `can_pass_as_func`: whether `e` calls something on the variable `binding` alone, as it is.
    fn passes_alone(&self, e: ExprId, binding: BindingId) -> bool {
        let Expr::Call { callee, args } = &self.body[e] else { return false };
        let [arg] = **args else { return false };
        let safety = || match kind(self.infer.expr_ty(*callee).strip_references()) {
            TyKind::FnDef(def, _) => self.db.callable_item_signature(def.0).skip_binder().skip_binder().safety(),
            TyKind::FnPtr(_, header) => header.safety(),
            _ => Safety::Safe,
        };
        self.local(arg) == Some(binding) && self.infer.expr_adjustment(arg).is_none_or(<[_]>::is_empty) && matches!(safety(), Safety::Safe)
    }

    /// Clippy's `try_parse_pattern`, of the pattern of the arm that gives `value`.
    fn option_pattern(&self, mut pat: PatId, value: ExprId, written: &dyn Fn(Result<ExprId, PatId>) -> bool) -> Option<OptionPat> {
        let mut refs = 0;
        while let Pat::Ref { pat: inner, .. } = &self.body[pat] {
            (pat, refs) = (*inner, refs + 1);
        }
        let is_some = |v: EnumVariantId| self.infer.variant_resolution_for_pat(pat) == Some(VariantId::EnumVariantId(v));
        match &self.body[pat] {
            Pat::Wild => Some(OptionPat::Wild),
            // Clippy doesn't see it through a type (`Alias::None`), as it does see `Some`.
            Pat::Path(path) if self.is_none(self.named(path, value, self.body.pat_path_hygiene(pat))) => Some(OptionPat::None),
            Pat::TupleStruct { args, .. } if self.known.OptionSome.is_some_and(is_some) && written(Err(pat)) => match **args {
                [inner] => Some(OptionPat::Some { inner, refs }),
                _ => None,
            },
            _ => None,
        }
    }

    /// Clippy's `is_none_expr`: what a path names by itself, not through a type.
    pub(super) fn is_none(&self, value: Option<ValueNs>) -> bool {
        matches!(value, Some(ValueNs::EnumVariantId(v)) if Some(v) == self.known.OptionNone)
    }

    /// What `e` has in `Some(..)`, when it is that.
    fn wrapped(&self, e: ExprId) -> Option<ExprId> {
        let Expr::Call { callee, args } = &self.body[e] else { return None };
        let [arg] = **args else { return None };
        (self.callee(*callee) == self.known.OptionSome.map(CallableDefId::from)).then_some(arg)
    }

    /// The function or the constructor that the path `e` names.
    fn callee(&self, e: ExprId) -> Option<CallableDefId> {
        if !matches!(self.body[e], Expr::Path(_)) {
            return None;
        }
        // A constant, a variable or `Self` may have the type of one.
        if matches!(
            self.value(e),
            Some(ValueNs::LocalBinding(_) | ValueNs::ConstId(_) | ValueNs::StaticId(_) | ValueNs::ImplSelf(_) | ValueNs::GenericParam(_))
        ) {
            return None;
        }
        match kind(self.infer.expr_ty(e)) {
            TyKind::FnDef(def, _) => Some(def.0),
            _ => None,
        }
    }

    /// What the path `e` names, unless that is for the types to say.
    pub(super) fn value(&self, e: ExprId) -> Option<ValueNs> {
        let Expr::Path(path) = &self.body[e] else { return None };
        self.named(path, e, self.body.expr_path_hygiene(e))
    }

    /// What `path` names where `at` is.
    fn named(&self, path: &Path, at: ExprId, hygiene: HygieneId) -> Option<ValueNs> {
        let mut resolver = self.resolver.borrow_mut();
        let outer = resolver.update_to_inner_scope(self.db, self.def, at);
        let value = resolver.resolve_path_in_value_ns_fully(self.db, path, hygiene);
        resolver.reset_to_guard(outer);
        value
    }

    pub(super) fn local(&self, e: ExprId) -> Option<BindingId> {
        // A longer path names no variable.
        let Expr::Path(Path::BarePath(path)) = &self.body[e] else { return None };
        match self.value(e) {
            Some(ValueNs::LocalBinding(local)) if path.segments().len() <= 1 => Some(local),
            _ => None,
        }
    }

    pub(super) fn is_option(&self, ty: Ty<'db>) -> bool {
        matches!(ty.as_adt(), Some((AdtId::EnumId(e), _)) if Some(e) == self.known.Option)
    }

    /// `Result` is no lang item, its variants are.
    pub(super) fn is_result(&self, ty: Ty<'db>) -> bool {
        let result = self.known.ResultOk.map(|v| v.lookup(self.db).parent);
        matches!(ty.as_adt(), Some((AdtId::EnumId(e), _)) if Some(e) == result)
    }

    pub(super) fn is_copy(&self, ty: Ty<'db>) -> bool {
        self.context.type_is_copy_modulo_regions(self.env, ty)
    }

    /// The greatest `ref` that `pat` is written with: rustc's `contains_explicit_ref_binding`.
    fn explicit_ref(&self, pat: PatId) -> Option<Mutability> {
        let mut found = None;
        self.body.walk_bindings_in_pat(pat, |binding| {
            let mode = match self.body[binding].mode {
                BindingAnnotation::Ref => Some(Mutability::Not),
                BindingAnnotation::RefMut => Some(Mutability::Mut),
                BindingAnnotation::Unannotated | BindingAnnotation::Mutable => None,
            };
            found = found.max(mode);
        });
        found
    }

    /// Clippy's `expr_requires_coercion`.
    fn requires_coercion(&self, e: ExprId) -> bool {
        if self.infer.expr_adjustment(e).is_some_and(|all| all.iter().any(|a| !matches!(a.kind, Adjust::NeverToAny))) {
            return true;
        }
        let any = |all: &[ExprId]| all.iter().any(|&e| self.requires_coercion(e));
        match &self.body[e] {
            Expr::Call { callee, args } => self.callee(*callee).is_some_and(|def| self.coerces_an_argument(def, 0, args)),
            Expr::MethodCall { args, .. } => {
                self.infer.method_resolution(e).is_some_and(|(def, _)| self.coerces_an_argument(def.into(), 1, args))
            }
            Expr::RecordLit { .. } => {
                let Some(variant) = self.infer.variant_resolution_for_expr(e) else { return false };
                let Some((_, args)) = self.infer.type_of_expr_with_adjust(e).and_then(Ty::as_adt) else { return true };
                let fields = self.db.field_types(variant);
                fields.iter().any(|(_, f)| has_param(f.ty().instantiate(self.context.interner, args).skip_norm_wip()))
            }
            Expr::Block { tail: Some(e), .. } | Expr::Return { expr: Some(e) } | Expr::Array(Array::Repeat { initializer: e, .. }) => {
                self.requires_coercion(*e)
            }
            Expr::Array(Array::ElementList { elements: all }) | Expr::Tuple { exprs: all } => any(all),
            Expr::If { then_branch, else_branch, .. } => {
                self.requires_coercion(*then_branch) || else_branch.is_some_and(|e| self.requires_coercion(e))
            }
            Expr::Match { arms, .. } => arms.iter().any(|arm| self.requires_coercion(arm.expr)),
            _ => false,
        }
    }

    /// Whether one of `args`, which `def` takes after `skipped` others, needs a coercion, and the result's type may depend on it.
    fn coerces_an_argument(&self, def: CallableDefId, skipped: usize, args: &[ExprId]) -> bool {
        let signature = self.db.callable_item_signature(def).instantiate_identity().skip_norm_wip().skip_binder();
        let inputs = signature.inputs_and_output.inputs().iter().skip(skipped);
        has_param(signature.output()) && inputs.zip(args).any(|(ty, &arg)| has_param(*ty) && self.requires_coercion(arg))
    }

    /// Clippy's `can_move_expr_to_closure`: the variables from around `e` that it uses, or nothing when it can't be a closure's.
    fn captures(&self, e: ExprId) -> Option<HashMap<BindingId, Capture>> {
        let mut own = HashSet::new();
        for_each(self.body, e, &mut |_| (), &mut |pat| {
            if let Pat::Bind { id, .. } = self.body[pat] {
                own.insert(id);
            }
        });
        let mut moved = Moved { reader: self, own, loops: Vec::new(), can: true, captures: HashMap::new() };
        moved.on_expr(e);
        moved.can.then_some(moved.captures)
    }

    /// Clippy's `can_partially_move_ty`.
    fn can_partially_move(&self, ty: Ty<'db>) -> bool {
        let adt = ty.as_adt();
        if adt.is_some_and(|(def, _)| self.db.destructor(def).is_some()) || self.is_copy(ty) {
            return false;
        }
        if matches!(kind(ty), TyKind::Param(_)) {
            return false;
        }
        let Some((def, args)) = adt else { return true };
        let variants: Vec<VariantId> = match def {
            AdtId::StructId(s) => vec![s.into()],
            AdtId::UnionId(u) => vec![u.into()],
            AdtId::EnumId(e) => e.enum_variants(self.db).variants.values().map(|(v, _)| (*v).into()).collect(),
        };
        let fields = variants.into_iter().flat_map(|v| self.db.field_types(v).iter());
        fields.map(|(_, f)| f.ty().instantiate(self.context.interner, args).skip_norm_wip()).any(|ty| !self.is_copy(ty))
    }

    /// Clippy's `capture_local_usage`: how a closure would capture the variable that `e` is.
    fn usage(&self, e: ExprId) -> Capture {
        let (mut capture, mut of, mut at) = (Capture::Value, e, e);
        loop {
            if let Some([first, rest @ ..]) = self.infer.expr_adjustment(at)
                && matches!(first.kind, Adjust::Deref(_) | Adjust::Borrow(AutoBorrow::Ref(_)))
                && let TyKind::RawPtr(_, m) | TyKind::Ref(_, _, m) = kind(rest.last().unwrap_or(first).target.as_ref())
            {
                return m.into();
            }
            match self.around.get(&at) {
                None => break,
                Some(Around::Ref(m)) => return (*m).into(),
                Some(Around::Target) => return Capture::Mut,
                Some(Around::Index(next) | Around::Deref(next)) => (capture, at) = (Capture::Ref, *next),
                Some(Around::Field(next)) => {
                    if capture == Capture::Value {
                        of = *next;
                    }
                    at = *next;
                }
                Some(Around::Condition(pat)) => return self.of_pattern(*pat).unwrap_or(Capture::Ref),
                Some(Around::Init(pat)) => match self.of_pattern(*pat) {
                    Some(capture) => return capture,
                    None => break,
                },
                // A pattern that takes the value ends clippy's walk, whatever the next ones do.
                Some(Around::Matched(pats)) => {
                    return pats.iter().map_while(|p| self.of_pattern(*p)).max().unwrap_or(Capture::Ref);
                }
            }
        }
        if capture == Capture::Value && self.is_copy(self.infer.expr_ty(of)) { Capture::Ref } else { capture }
    }

    /// Gives `found` each variable that `e` assigns to or borrows mutably, as rustc's `ExprUseVisitor` tells it: what a closure does
    /// counts by how it captures the variable.
    pub(super) fn for_each_mutated(&self, e: ExprId, found: &mut dyn FnMut(BindingId)) {
        struct Uses<'a, 'db> {
            reader: &'a Reader<'db>,
            found: &'a mut dyn FnMut(BindingId),
        }
        impl StoreVisitor for Uses<'_, '_> {
            fn on_expr(&mut self, e: ExprId) {
                if let Expr::Closure { .. } = self.reader.body[e] {
                    let captured = self.reader.infer.closures_data.get(&e).into_iter().flat_map(|data| data.min_captures.iter());
                    let is_mutable = |kind: UpvarCapture| matches!(kind, UpvarCapture::ByRef(BorrowKind::Mutable));
                    for (local, _) in captured.filter(|(_, places)| places.iter().any(|p| is_mutable(p.info.capture_kind))) {
                        (self.found)(*local);
                    }
                    return;
                }
                if let Some(local) = self.reader.local(e).filter(|_| self.reader.is_mutated(e)) {
                    (self.found)(local);
                }
                self.reader.body.visit_expr_children(e, self);
            }
            /// A body of its own.
            fn on_anon_const_expr(&mut self, _: ExprId) {}
            fn on_pat(&mut self, pat: PatId) {
                self.reader.body.visit_pat_children(pat, self);
            }
        }
        Uses { reader: self, found }.on_expr(e);
    }

    /// Whether the place that the variable `e` is the base of is assigned to or borrowed mutably there.
    fn is_mutated(&self, e: ExprId) -> bool {
        let mut at = e;
        loop {
            for adjustment in self.infer.expr_adjustment(at).unwrap_or_default() {
                match adjustment.kind {
                    // What it gives is another place.
                    Adjust::Deref(Some(OverloadedDeref(m))) | Adjust::Borrow(AutoBorrow::RawPtr(m)) => return m.is_mut(),
                    Adjust::Borrow(AutoBorrow::Ref(m)) => return Mutability::from(m).is_mut(),
                    Adjust::Deref(None) | Adjust::NeverToAny | Adjust::Pointer(_) => {}
                }
            }
            match self.around.get(&at) {
                Some(Around::Ref(m)) => return m.is_mut(),
                Some(Around::Target) => return true,
                Some(Around::Index(next)) if matches!(self.body[*next], Expr::Index { base, .. } if base == at) => at = *next,
                Some(Around::Deref(next) | Around::Field(next)) => at = *next,
                Some(Around::Condition(pat) | Around::Init(pat)) => return self.binds_mutably(*pat),
                Some(Around::Matched(pats)) => return pats.iter().any(|pat| self.binds_mutably(*pat)),
                Some(Around::Index(_)) | None => return false,
            }
        }
    }

    /// Whether `pat` has a variable that is a mutable reference into what it matches.
    fn binds_mutably(&self, pat: PatId) -> bool {
        let mut found = false;
        self.body.walk_pats(pat, &mut |pat| {
            found |= matches!(self.infer.binding_mode(pat).map(|mode| mode.0), Some(ByRef::Yes(m)) if m.is_mut());
        });
        found
    }

    /// Clippy's `pat_capture_kind`: how `pat` takes from what it matches, or nothing when it takes the value.
    fn of_pattern(&self, pat: PatId) -> Option<Capture> {
        match &self.body[pat] {
            Pat::Bind { id, subpat } => {
                let own = match self.infer.binding_mode(pat).map(|mode| mode.0) {
                    Some(ByRef::Yes(m)) => m.into(),
                    _ if self.is_copy(self.infer.binding_ty(*id)) => Capture::Ref,
                    _ => return None,
                };
                Some(own.max(subpat.map_or(Some(Capture::Ref), |p| self.of_pattern(p))?))
            }
            // Each alternative binds the same.
            Pat::Or(all) => all.first().map_or(Some(Capture::Ref), |p| self.of_pattern(*p)),
            _ => {
                let mut all = Some(Capture::Ref);
                self.body.walk_pats_shallow(pat, |p| all = all.and_then(|all| Some(all.max(self.of_pattern(p)?))));
                all
            }
        }
    }
}

/// The walk of [`Reader::captures`].
struct Moved<'a, 'db> {
    reader: &'a Reader<'db>,
    own: HashSet<BindingId>,
    /// The loops around the place, with their labels.
    loops: Vec<Option<LabelId>>,
    can: bool,
    captures: HashMap<BindingId, Capture>,
}

impl Moved<'_, '_> {
    fn uses(&mut self, local: BindingId, how: Capture) {
        if !self.own.contains(&local) {
            let held = self.captures.entry(local).or_insert(how);
            *held = how.max(*held);
        }
    }
}

impl StoreVisitor for Moved<'_, '_> {
    fn on_expr(&mut self, e: ExprId) {
        let body = self.reader.body;
        match &body[e] {
            _ if !self.can => return,
            Expr::Path(_) => {
                if let Some(local) = self.reader.local(e) {
                    self.uses(local, self.reader.usage(e));
                }
                return;
            }
            Expr::Closure { .. } => {
                let captured = self.reader.infer.closures_data.get(&e).into_iter().flat_map(|data| data.min_captures.iter());
                for (local, places) in captured {
                    for place in places {
                        let how = match place.info.capture_kind {
                            UpvarCapture::ByValue => Capture::Value,
                            UpvarCapture::ByUse => Capture::Use,
                            UpvarCapture::ByRef(BorrowKind::Immutable) => Capture::Ref,
                            UpvarCapture::ByRef(BorrowKind::UniqueImmutable | BorrowKind::Mutable) => Capture::Mut,
                        };
                        self.uses(*local, how);
                    }
                }
                return;
            }
            Expr::Loop { body: inner, label, .. } => {
                self.loops.push(*label);
                self.on_expr(*inner);
                self.loops.pop();
                return;
            }
            // Clippy's `can_move_expr_to_closure_no_visit`.
            Expr::Break { label: None, .. } | Expr::Continue { label: None } => self.can = !self.loops.is_empty(),
            Expr::Break { label, .. } | Expr::Continue { label } => self.can = self.loops.contains(label),
            // rustc makes a `yield` of an `await`.
            Expr::Return { .. } | Expr::Yield { .. } | Expr::Yeet { .. } | Expr::Await { .. } | Expr::InlineAsm(_) => self.can = false,
            Expr::Field { expr, .. } => {
                let outer = self.reader.local(*expr).is_some_and(|local| !self.own.contains(&local));
                self.can = !(outer && self.reader.can_partially_move(self.reader.infer.expr_ty(*expr)));
            }
            _ => {}
        }
        if self.can {
            body.visit_expr_children(e, self);
        }
    }

    /// A body of its own.
    fn on_anon_const_expr(&mut self, _: ExprId) {}

    fn on_pat(&mut self, pat: PatId) {
        self.reader.body.visit_pat_children(pat, self);
    }
}

/// Every expression and pattern in `e`, itself too.
pub(super) fn for_each(body: &Body, e: ExprId, expr: &mut dyn FnMut(ExprId), pat: &mut dyn FnMut(PatId)) {
    struct All<'a> {
        body: &'a Body,
        expr: &'a mut dyn FnMut(ExprId),
        pat: &'a mut dyn FnMut(PatId),
    }
    impl StoreVisitor for All<'_> {
        fn on_expr(&mut self, e: ExprId) {
            (self.expr)(e);
            self.body.visit_expr_children(e, self);
        }
        fn on_pat(&mut self, p: PatId) {
            (self.pat)(p);
            self.body.visit_pat_children(p, self);
        }
    }
    All { body, expr, pat }.on_expr(e);
}

/// What is around each expression of `body` that something is.
fn around(body: &Body) -> HashMap<ExprId, Around> {
    let mut out = HashMap::new();
    for (id, expr) in body.exprs() {
        match expr {
            Expr::Ref { expr, mutability, .. } => {
                let m = if mutability.is_mut() { Mutability::Mut } else { Mutability::Not };
                out.insert(*expr, Around::Ref(m));
            }
            Expr::Index { base, index } => out.extend([(*base, Around::Index(id)), (*index, Around::Index(id))]),
            Expr::UnaryOp { expr, op: UnaryOp::Deref } => drop(out.insert(*expr, Around::Deref(id))),
            Expr::Field { expr, .. } => drop(out.insert(*expr, Around::Field(id))),
            Expr::BinaryOp { lhs, op: Some(BinaryOp::Assignment { .. }), .. } => drop(out.insert(*lhs, Around::Target)),
            Expr::Assignment { target, .. } => body.walk_pats(*target, &mut |p| {
                if let Pat::Expr(e) = body[p] {
                    out.insert(e, Around::Target);
                }
            }),
            Expr::Let { pat, expr } => drop(out.insert(*expr, Around::Condition(*pat))),
            Expr::Match { expr, arms } => drop(out.insert(*expr, Around::Matched(arms.iter().map(|arm| arm.pat).collect()))),
            Expr::Block { statements, .. } => {
                for statement in statements {
                    if let Statement::Let { pat, initializer: Some(e), .. } = statement {
                        out.insert(*e, Around::Init(*pat));
                    }
                }
            }
            _ => {}
        }
    }
    out
}

fn kind(ty: Ty<'_>) -> TyKind<'_> {
    ty.inner().internee
}

/// Clippy's `peel_and_count_ty_refs`: what is behind the references, how many they are, and whether each is `&mut`.
fn peel(mut ty: Ty<'_>) -> (Ty<'_>, usize, Mutability) {
    let (mut count, mut mutable) = (0, Mutability::Mut);
    while let TyKind::Ref(_, inner, m) = kind(ty) {
        (ty, count, mutable) = (inner, count + 1, mutable.min(m));
    }
    (ty, count, mutable)
}

/// Whether a type parameter is in `ty`.
fn has_param(ty: Ty<'_>) -> bool {
    ty.walk().any(|arg| arg.ty().is_some_and(|ty| matches!(kind(ty), TyKind::Param(_))))
}
