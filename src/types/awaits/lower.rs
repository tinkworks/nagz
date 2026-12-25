//! The control flow of an `async` body, as rustc's MIR building has it (`rustc_mir_build/src/builder`, 1.100.1), with what happens to the
//! locals that a lint asks for and to nothing else.
//!
//! rust-analyzer lowers bodies to a MIR of its own, but none with an `.await`, and its MIR has no temporaries' scopes of rustc's
//! precision. What matters here is where each value is, how long its scope is, and what moves or borrows it. Expressions are read as
//! rustc reads them: a value goes to a destination ([`Lowering::put`]), to a new temporary that is then moved
//! ([`Lowering::operand`]), or is a place that is looked at where it is ([`Lowering::place`]).

use super::flow::{BlockId, Event, Flow, Local};
use super::scopes::ScopeId;
use ra_ap_hir_def::expr_store::{ExpressionStore, ExpressionStoreSourceMap};
use ra_ap_hir_def::hir::{
    Array, AsmOperand, BinaryOp, BindingAnnotation, BindingId, Expr, ExprId, InlineAsm, LabelId, LogicOp, MatchArm, Pat, PatId,
    RecordSpread, Statement, UnaryOp,
};
use ra_ap_hir_def::resolver::{HasResolver, Resolver, ValueNs};
use ra_ap_hir_def::{ExpressionStoreOwnerId, ModuleId};
use ra_ap_hir_ty::closure_analysis::{ProjectionKind, UpvarCapture};
use ra_ap_hir_ty::inhabitedness::is_ty_uninhabited_from;
use ra_ap_hir_ty::next_solver::infer::InferCtxt;
use ra_ap_hir_ty::next_solver::{ParamEnv, Ty, TyKind};
use ra_ap_hir_ty::{Adjust, BindingMode, ByRef, InferenceResult};
use ra_ap_ide_db::RootDatabase;
use ra_ap_syntax::Edition;
use std::collections::HashMap;

/// Where a followed local is written: rustc's span of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Origin {
    Variable(PatId),
    Temporary(ExprId),
}

/// What a body is lowered with.
#[derive(Clone, Copy)]
pub(super) struct Context<'a> {
    pub(super) db: &'a RootDatabase,
    pub(super) def: ExpressionStoreOwnerId,
    pub(super) body: &'a ExpressionStore,
    pub(super) map: &'a ExpressionStoreSourceMap,
    pub(super) infer: &'a InferenceResult<'a>,
    pub(super) types: &'a InferCtxt<'a>,
    pub(super) env: ParamEnv<'a>,
    pub(super) module: ModuleId,
    /// The crate's own. What a macro makes has that of its definition.
    pub(super) edition: Edition,
    /// Whether a local of this type is followed.
    pub(super) follows: &'a dyn Fn(Ty<'a>) -> bool,
}

struct Scope {
    id: ScopeId,
    /// The temporaries of the expressions in it end with it, unless a scope in it ends them.
    ends: bool,
    locals: Vec<Local>,
}

/// Where a `break` or a `continue` goes.
struct Target {
    label: Option<LabelId>,
    /// The scopes around it.
    depth: usize,
    dest: Option<Local>,
    out: BlockId,
    /// None for a block.
    again: Option<BlockId>,
}

/// Where a condition goes that doesn't hold.
#[derive(Clone, Copy)]
struct Otherwise {
    depth: usize,
    to: BlockId,
}

/// A place: a followed local, or a part of it, or anything else.
#[derive(Clone, Copy, Default)]
struct Place {
    local: Option<Local>,
    is_whole: bool,
}

impl Place {
    const OTHER: Place = Place { local: None, is_whole: false };

    fn part(self) -> Place {
        Place { is_whole: false, ..self }
    }
}

pub(super) struct Lowering<'a> {
    context: Context<'a>,
    pub(super) flow: Flow,
    /// The followed locals: where each is from, and its type.
    pub(super) locals: Vec<(Origin, Ty<'a>)>,
    /// The followed variables that can be named.
    variables: HashMap<BindingId, Local>,
    resolver: Resolver<'a>,
    at: BlockId,
    scopes: Vec<Scope>,
    made: ScopeId,
    /// The scope that a variable declared here has.
    declares: ScopeId,
    /// The temporaries that live longer than their statement.
    pub(super) extended: HashMap<ExprId, ScopeId>,
    pub(super) extended_lets: HashMap<PatId, ScopeId>,
    targets: Vec<Target>,
}

impl<'a> std::ops::Deref for Lowering<'a> {
    type Target = Context<'a>;

    fn deref(&self) -> &Context<'a> {
        &self.context
    }
}

impl<'a> Lowering<'a> {
    /// Lowers the block `root`, all of an `async` body. The statements of one that `is_lowered` are the parameters', and its last
    /// expression is what is written.
    pub(super) fn of(context: Context<'a>, root: ExprId, is_lowered: bool) -> Lowering<'a> {
        let mut flow = Flow::default();
        let at = flow.block();
        let mut this = Lowering {
            context,
            flow,
            locals: Vec::new(),
            variables: HashMap::new(),
            resolver: context.def.resolver(context.db),
            at,
            scopes: Vec::new(),
            made: 0,
            declares: 0,
            extended: HashMap::new(),
            extended_lets: HashMap::new(),
            targets: Vec::new(),
        };
        match &context.body[root] {
            Expr::Block { statements, tail, .. } if is_lowered => {
                this.enter(true);
                this.block(root, statements, *tail, None, true);
                this.leave();
            }
            _ => this.put_alone(None, root),
        }
        this
    }

    fn emit(&mut self, event: Event) {
        self.flow.event(self.at, event);
    }

    fn goto(&mut self, to: BlockId) {
        self.flow.edge(self.at, to);
    }

    /// Goes on in a new block, which the one before leads to.
    fn fork(&mut self) -> BlockId {
        let next = self.flow.block();
        self.goto(next);
        std::mem::replace(&mut self.at, next)
    }

    /// Nothing after this runs.
    fn stop(&mut self) {
        self.at = self.flow.block();
    }

    fn enter(&mut self, ends: bool) -> ScopeId {
        self.made += 1;
        self.scopes.push(Scope { id: self.made, ends, locals: Vec::new() });
        self.made
    }

    fn leave(&mut self) {
        let Some(scope) = self.scopes.pop() else { return };
        for local in scope.locals {
            self.emit(Event::Dead(local));
        }
    }

    /// Goes `to` a place that only the first `depth` scopes are around, and nothing after this runs.
    fn exit(&mut self, depth: usize, to: Option<BlockId>) {
        let ended: Vec<Local> = self.scopes[depth..].iter().flat_map(|s| s.locals.iter().copied()).collect();
        for local in ended {
            self.emit(Event::Dead(local));
        }
        if let Some(to) = to {
            self.goto(to);
        }
        self.stop();
    }

    /// The condition that was just read may not hold.
    fn branch(&mut self, otherwise: Otherwise) {
        let before = self.fork();
        let holds = std::mem::replace(&mut self.at, before);
        self.fork();
        self.exit(otherwise.depth, Some(otherwise.to));
        self.at = holds;
    }

    fn innermost(&self) -> ScopeId {
        self.scopes.last().map_or(0, |s| s.id)
    }

    /// The scope of a temporary of `expr`, whose own scope is the innermost one.
    fn scope_of(&self, expr: ExprId) -> ScopeId {
        self.extended.get(&expr).copied().unwrap_or_else(|| self.ending())
    }

    /// The scope that temporaries made here end with.
    fn ending(&self) -> ScopeId {
        self.scopes.iter().rev().find(|s| s.ends).map_or(0, |s| s.id)
    }

    fn local(&mut self, origin: Origin, ty: Ty<'a>, scope: ScopeId) -> Local {
        self.locals.push((origin, ty));
        let local = self.locals.len() - 1;
        if let Some(scope) = self.scopes.iter_mut().rev().find(|s| s.id == scope) {
            scope.locals.push(local);
        }
        local
    }

    fn assign(&mut self, dest: Option<Local>) {
        if let Some(local) = dest {
            self.emit(Event::Assign(local));
        }
    }

    fn borrow(&mut self, place: Place) {
        if let Some(local) = place.local {
            self.emit(Event::Borrow(local));
        }
    }

    /// Takes the value of `place`.
    fn take(&mut self, place: Place) {
        if let Some(local) = place.local.filter(|_| place.is_whole) {
            self.emit(Event::Move(local));
        }
    }

    fn ty(&self, expr: ExprId, adjusted: usize) -> Ty<'a> {
        let infer = self.infer;
        let last = adjusted.checked_sub(1).and_then(|last| infer.expr_adjustment(expr)?.get(last));
        last.map_or_else(|| infer.expr_ty(expr), |a| a.target.as_ref())
    }

    /// Whether an operator on `expr` may be the language's own: rust-analyzer names a trait's method for those too.
    fn is_scalar(&self, expr: ExprId) -> bool {
        use TyKind as K;
        matches!(self.infer.expr_ty(expr).inner().internee, K::Bool | K::Char | K::Int(_) | K::Uint(_) | K::Float(_) | K::Infer(_))
    }

    /// From edition 2024 on, the temporaries of a block's last expression and of an `if let` end sooner. `expr` is the block or the `if`.
    fn ends_sooner(&self, expr: ExprId) -> bool {
        let of_macro = || {
            let source = self.map.expr_syntax(expr).ok()?;
            let call = source.file_id.macro_file()?;
            let start = source.value.syntax_node_ptr().text_range().start();
            Some(call.expansion_span_map(self.db).span_at(start).ctx.edition(self.db))
        };
        of_macro().unwrap_or(self.edition) >= Edition::Edition2024
    }

    fn adjustments(&self, expr: ExprId) -> usize {
        self.infer.expr_adjustment(expr).map_or(0, <[_]>::len)
    }

    /// Puts the value of `expr` in `dest`.
    fn put(&mut self, dest: Option<Local>, expr: ExprId) {
        self.enter(false);
        self.put_adjusted(dest, expr, self.adjustments(expr));
        self.leave();
    }

    /// [`Lowering::put`] for an expression whose temporaries end with it.
    fn put_alone(&mut self, dest: Option<Local>, expr: ExprId) {
        self.enter(true);
        self.put_adjusted(dest, expr, self.adjustments(expr));
        self.leave();
    }

    /// The value of `expr` in a new local with this `scope`, if one of its type is followed.
    fn temporary(&mut self, expr: ExprId, scope: ScopeId) -> Option<Local> {
        self.enter(false);
        let local = self.temporary_adjusted(expr, self.adjustments(expr), scope);
        self.leave();
        local
    }

    fn temporary_adjusted(&mut self, expr: ExprId, adjusted: usize, scope: ScopeId) -> Option<Local> {
        let ty = self.ty(expr, adjusted);
        let local = (self.follows)(ty).then(|| self.local(Origin::Temporary(expr), ty, scope));
        self.put_adjusted(local, expr, adjusted);
        local
    }

    /// An operand of what is read now, for [`Lowering::consume`].
    fn operand(&mut self, expr: ExprId) -> Option<Local> {
        self.temporary(expr, self.innermost())
    }

    fn operands(&mut self, of: impl IntoIterator<Item = ExprId>) {
        let read: Vec<Local> = of.into_iter().filter_map(|expr| self.operand(expr)).collect();
        self.consume(read);
    }

    fn consume(&mut self, operands: impl IntoIterator<Item = Local>) {
        for local in operands {
            self.emit(Event::Move(local));
        }
    }

    fn place(&mut self, expr: ExprId) -> Place {
        self.enter(false);
        let place = self.place_adjusted(expr, self.adjustments(expr));
        self.leave();
        place
    }

    fn adjust(&self, expr: ExprId, adjusted: usize) -> Option<Adjust> {
        Some(self.infer.expr_adjustment(expr)?.get(adjusted.checked_sub(1)?)?.kind.clone())
    }

    fn place_adjusted(&mut self, expr: ExprId, adjusted: usize) -> Place {
        let body = self.body;
        match (self.adjust(expr, adjusted), &body[expr]) {
            (Some(Adjust::Deref(overloaded)), _) => {
                let place = self.place_adjusted(expr, adjusted - 1);
                if overloaded.is_some() {
                    self.borrow(place);
                }
                Place::OTHER
            }
            (None, Expr::Path(path)) => {
                let outer = self.resolver.update_to_inner_scope(self.context.db, self.context.def, expr);
                let value = self.resolver.resolve_path_in_value_ns_fully(self.db, path, body.expr_path_hygiene(expr));
                self.resolver.reset_to_guard(outer);
                match value {
                    Some(ValueNs::LocalBinding(id)) => Place { local: self.variables.get(&id).copied(), is_whole: true },
                    _ => Place::OTHER,
                }
            }
            (None, Expr::Field { expr, .. }) => self.place(*expr).part(),
            (None, Expr::UnaryOp { expr: of, op: UnaryOp::Deref }) => {
                if self.infer.method_resolution(expr).is_some() {
                    self.operands([*of]);
                } else {
                    self.place(*of);
                }
                Place::OTHER
            }
            (None, Expr::Index { base, index }) => {
                if self.infer.method_resolution(expr).is_some() {
                    self.operands([*base, *index]);
                    return Place::OTHER;
                }
                let place = self.place(*base);
                self.operands([*index]);
                place.part()
            }
            _ => Place { local: self.temporary_adjusted(expr, adjusted, self.scope_of(expr)), is_whole: true },
        }
    }

    fn put_adjusted(&mut self, dest: Option<Local>, expr: ExprId, adjusted: usize) {
        match self.adjust(expr, adjusted) {
            None => self.put_plain(dest, expr),
            Some(Adjust::NeverToAny) => {
                self.temporary_adjusted(expr, adjusted - 1, self.innermost());
                self.stop();
            }
            Some(Adjust::Deref(_)) => {
                self.place_adjusted(expr, adjusted);
                self.assign(dest);
            }
            Some(Adjust::Borrow(_)) => {
                let place = self.place_adjusted(expr, adjusted - 1);
                self.borrow(place);
                self.assign(dest);
            }
            Some(Adjust::Pointer(_)) => {
                let operand = self.temporary_adjusted(expr, adjusted - 1, self.innermost());
                self.consume(operand);
                self.assign(dest);
            }
        }
    }

    /// Goes on after a call that gives `expr`: nowhere when that has no value.
    fn call(&mut self, dest: Option<Local>, expr: ExprId) {
        let ty = self.infer.expr_ty(expr);
        let is_none = match ty.inner().internee {
            TyKind::Never => true,
            TyKind::Adt(..) | TyKind::Tuple(..) | TyKind::Array(..) => is_ty_uninhabited_from(self.types, ty, self.module, self.env),
            _ => false,
        };
        if is_none {
            self.stop();
        }
        self.assign(dest);
    }

    fn put_plain(&mut self, dest: Option<Local>, expr: ExprId) {
        let body = self.body;
        match &body[expr] {
            Expr::Missing | Expr::Literal(_) | Expr::Const(_) | Expr::Underscore | Expr::OffsetOf(_) | Expr::IncludeBytes => {
                self.assign(dest);
            }
            Expr::Path(_) | Expr::Field { .. } | Expr::Index { .. } | Expr::UnaryOp { op: UnaryOp::Deref, .. } => {
                let place = self.place_adjusted(expr, 0);
                self.take(place);
                self.assign(dest);
            }
            Expr::If { condition, then_branch, else_branch } => self.choose((expr, dest), *condition, *then_branch, *else_branch),
            Expr::Match { expr, arms } => self.matches(dest, *expr, arms),
            // Only a condition has one.
            Expr::Let { pat, expr } => {
                let place = self.place(*expr);
                self.bind(*pat, place);
            }
            Expr::Block { statements, tail, label, .. } => match label {
                Some(label) => {
                    let out = self.flow.block();
                    self.targets.push(Target { label: Some(*label), depth: self.scopes.len(), dest, out, again: None });
                    self.block(expr, statements, *tail, dest, self.ends_sooner(expr));
                    self.targets.pop();
                    self.goto(out);
                    self.at = out;
                }
                None => self.block(expr, statements, *tail, dest, self.ends_sooner(expr)),
            },
            Expr::Loop { body, label, .. } => {
                self.fork();
                let (head, out) = (self.at, self.flow.block());
                self.targets.push(Target { label: *label, depth: self.scopes.len(), dest, out, again: Some(head) });
                self.put_alone(None, *body);
                self.targets.pop();
                self.goto(head);
                self.at = out;
            }
            Expr::Call { callee, args } => {
                self.operands(std::iter::once(*callee).chain(args.iter().copied()));
                if self.is_constructor(*callee) { self.assign(dest) } else { self.call(dest, expr) }
            }
            Expr::MethodCall { receiver, args, .. } => {
                self.operands(std::iter::once(*receiver).chain(args.iter().copied()));
                self.call(dest, expr);
            }
            Expr::Break { .. } | Expr::Continue { .. } | Expr::Return { .. } | Expr::Yeet { .. } | Expr::Become { .. } => self.jump(expr),
            Expr::Yield { expr } => {
                self.operands(*expr);
                self.wait();
                self.assign(dest);
            }
            Expr::Await { expr } => {
                self.operands([*expr]);
                self.wait();
                self.assign(dest);
            }
            Expr::RecordLit { fields, spread, .. } => {
                let read: Vec<Local> = fields.iter().filter_map(|field| self.operand(field.expr)).collect();
                if let RecordSpread::Expr(base) = spread {
                    self.place(*base);
                }
                self.consume(read);
                self.assign(dest);
            }
            Expr::Cast { expr, .. } | Expr::UnaryOp { expr, .. } => {
                self.operands([*expr]);
                self.assign(dest);
            }
            Expr::Ref { expr, .. } => {
                let place = self.place(*expr);
                self.borrow(place);
                self.assign(dest);
            }
            Expr::BinaryOp { .. } | Expr::Assignment { .. } => self.operator(dest, expr),
            Expr::InlineAsm(asm) => {
                self.asm(asm);
                self.call(dest, expr);
            }
            Expr::Closure { .. } => {
                self.capture(expr);
                self.assign(dest);
            }
            Expr::Tuple { exprs } | Expr::Array(Array::ElementList { elements: exprs }) => {
                self.operands(exprs.iter().copied());
                self.assign(dest);
            }
            Expr::Array(Array::Repeat { initializer, .. }) => {
                self.operands([*initializer]);
                self.assign(dest);
            }
        }
    }

    fn jump(&mut self, expr: ExprId) {
        match &self.context.body[expr] {
            Expr::Break { expr: value, label } => {
                let target = self.targets.iter().rposition(|t| if label.is_some() { t.label == *label } else { t.again.is_some() });
                self.leave_to(target, *value, |target| Some(target.out));
            }
            Expr::Continue { label } => {
                let target = self.targets.iter().rposition(|t| t.again.is_some() && (label.is_none() || t.label == *label));
                self.leave_to(target, None, |target| target.again);
            }
            Expr::Return { expr: value } | Expr::Yeet { expr: value } => self.leave_to(None, *value, |_| None),
            Expr::Become { expr } => self.leave_to(None, Some(*expr), |_| None),
            _ => {}
        }
    }

    fn operator(&mut self, dest: Option<Local>, expr: ExprId) {
        let body = self.body;
        match &body[expr] {
            Expr::BinaryOp { lhs, rhs, op: Some(BinaryOp::LogicOp(op)) } => {
                let (depth, out, other) = (self.scopes.len(), self.flow.block(), self.flow.block());
                self.condition(*lhs, !is_logic(&body[*lhs]), Otherwise { depth, to: other });
                match op {
                    LogicOp::And => self.put_alone(dest, *rhs),
                    LogicOp::Or => {
                        self.goto(out);
                        self.at = other;
                        self.put_alone(dest, *rhs);
                    }
                }
                self.goto(out);
                if *op == LogicOp::And {
                    self.flow.edge(other, out);
                }
                self.at = out;
                self.assign(dest);
            }
            Expr::BinaryOp { lhs, rhs, op } => {
                // Those of numbers read the place last.
                if matches!(op, Some(BinaryOp::Assignment { .. })) && self.is_scalar(*lhs) && self.is_scalar(*rhs) {
                    self.operands([*rhs]);
                    self.place(*lhs);
                } else {
                    self.operands([*lhs, *rhs]);
                }
                self.assign(dest);
            }
            Expr::Assignment { target, value } => {
                if let Pat::Expr(target) = body[*target] {
                    let value = self.operand(*value);
                    self.consume(value);
                    let place = self.place(target);
                    self.replace(place);
                } else {
                    // A `let` with new variables, and an assignment of each.
                    self.enter(true);
                    let value = self.place(*value);
                    self.bind(*target, value);
                    self.leave();
                }
                self.assign(dest);
            }
            _ => {}
        }
    }

    fn asm(&mut self, asm: &InlineAsm) {
        for (_, operand) in &asm.operands {
            match operand {
                AsmOperand::In { expr, .. } | AsmOperand::InOut { expr, .. } | AsmOperand::Out { expr: Some(expr), .. } => {
                    self.place(*expr);
                }
                AsmOperand::SplitInOut { in_expr, out_expr, .. } => {
                    self.place(*in_expr);
                    if let Some(expr) = out_expr {
                        self.place(*expr);
                    }
                }
                AsmOperand::Label(block) => self.put_alone(None, *block),
                AsmOperand::Out { expr: None, .. } | AsmOperand::Const(_) | AsmOperand::Sym(_) => {}
            }
        }
    }

    /// The future waits here, any number of times.
    fn wait(&mut self) {
        self.fork();
        self.flow.wait(self.at);
        self.fork();
    }

    /// `break`, `continue` or `return`, the last with no `target`.
    fn leave_to(&mut self, target: Option<usize>, value: Option<ExprId>, to: impl Fn(&Target) -> Option<BlockId>) {
        let (depth, dest, to) = target.map_or((0, None, None), |at| {
            let target = &self.targets[at];
            (target.depth, target.dest, to(target))
        });
        match value {
            Some(value) => self.put(dest, value),
            None => self.assign(dest.filter(|_| to.is_some())),
        }
        self.exit(depth, to);
    }

    /// Another value takes the place of the one in `place`, which is dropped.
    fn replace(&mut self, place: Place) {
        self.borrow(place);
        self.assign(place.local.filter(|_| place.is_whole));
    }

    fn capture(&mut self, closure: ExprId) {
        let Some(data) = self.infer.closures_data.get(&closure) else { return };
        for (id, places) in &data.min_captures {
            let Some(local) = self.variables.get(id).copied() else { continue };
            for captured in places {
                let projections = &captured.place.projections;
                if projections.iter().any(|p| p.kind == ProjectionKind::Deref) {
                    continue;
                }
                let place = Place { local: Some(local), is_whole: projections.is_empty() };
                match captured.info.capture_kind {
                    UpvarCapture::ByValue => self.take(place),
                    UpvarCapture::ByRef(_) | UpvarCapture::ByUse => self.borrow(place),
                }
            }
        }
    }

    /// An `if`.
    fn choose(&mut self, (expr, dest): (ExprId, Option<Local>), condition: ExprId, then: ExprId, or: Option<ExprId>) {
        let (depth, other, out) = (self.scopes.len(), self.flow.block(), self.flow.block());
        let scope = self.enter(self.ends_sooner(expr));
        let declares = std::mem::replace(&mut self.declares, scope);
        self.condition(condition, ends_a_condition(&self.context.body[condition]), Otherwise { depth, to: other });
        self.put_alone(dest, then);
        self.declares = declares;
        self.leave();
        self.goto(out);
        self.at = other;
        match or {
            Some(or) => self.put_alone(dest, or),
            None => self.assign(dest),
        }
        self.goto(out);
        self.at = out;
    }

    /// Reads a condition and goes on where it holds. Its temporaries end with it if `ends`.
    fn condition(&mut self, expr: ExprId, ends: bool, otherwise: Otherwise) {
        let body = self.body;
        self.enter(ends);
        match &body[expr] {
            _ if self.adjustments(expr) > 0 => {
                self.put_adjusted(None, expr, self.adjustments(expr));
                self.branch(otherwise);
            }
            Expr::BinaryOp { lhs, rhs, op: Some(BinaryOp::LogicOp(op)) } => {
                let ends = (ends_a_condition(&body[*lhs]), !matches!(body[*rhs], Expr::Let { .. }));
                match op {
                    LogicOp::And => {
                        self.condition(*lhs, ends.0, otherwise);
                        self.condition(*rhs, ends.1, otherwise);
                    }
                    LogicOp::Or => {
                        let (holds, other) = (self.flow.block(), self.flow.block());
                        self.condition(*lhs, ends.0, Otherwise { depth: self.scopes.len(), to: other });
                        self.goto(holds);
                        self.at = other;
                        self.condition(*rhs, ends.1, otherwise);
                        self.goto(holds);
                        self.at = holds;
                    }
                }
            }
            Expr::UnaryOp { expr: of, op: UnaryOp::Not } if self.is_scalar(*of) => {
                let other = self.flow.block();
                self.condition(*of, false, Otherwise { depth: self.scopes.len(), to: other });
                self.exit(otherwise.depth, Some(otherwise.to));
                self.at = other;
            }
            Expr::Let { pat, expr } => {
                let place = self.place(*expr);
                self.branch(otherwise);
                self.bind(*pat, place);
            }
            _ => {
                self.put_plain(None, expr);
                self.branch(otherwise);
            }
        }
        self.leave();
    }

    fn matches(&mut self, dest: Option<Local>, expr: ExprId, arms: &[MatchArm]) {
        let place = self.place(expr);
        let (depth, out) = (self.scopes.len(), self.flow.block());
        for arm in arms {
            // This arm, or one of those after it.
            let before = self.at;
            let next = self.flow.block();
            self.goto(next);
            self.at = before;
            self.fork();
            let of_arm = self.enter(true);
            let declares = std::mem::replace(&mut self.declares, of_arm);
            if let Some(guard) = arm.guard {
                self.look_at(arm.pat, place);
                self.declares = self.enter(true);
                self.condition(guard, ends_a_condition(&self.context.body[guard]), Otherwise { depth, to: next });
                let of_guard = std::mem::replace(&mut self.declares, of_arm);
                self.bind(arm.pat, place);
                self.declares = of_guard;
            } else {
                self.bind(arm.pat, place);
            }
            self.put(dest, arm.expr);
            if arm.guard.is_some() {
                self.leave();
            }
            self.declares = declares;
            self.leave();
            self.goto(out);
            self.at = next;
        }
        // One of them runs.
        self.at = out;
    }

    /// A guard sees the variables of `pat` by references to what they will be.
    fn look_at(&mut self, pat: PatId, place: Place) {
        let body = self.body;
        if matches!(body[pat], Pat::Bind { .. }) && !self.is_behind(pat) {
            self.borrow(place);
        }
        if !self.is_behind(pat) && !matches!(body[pat], Pat::Ref { .. } | Pat::Deref { .. }) {
            body[pat].walk_child_pats(|p| self.look_at(p, if matches!(body[pat], Pat::Bind { .. }) { place } else { place.part() }));
        }
    }

    /// Whether `pat` matches what a reference points to.
    fn is_behind(&self, pat: PatId) -> bool {
        self.infer.pat_adjustment(pat).is_some_and(|adjustments| !adjustments.is_empty())
    }

    /// Matches `pat` against `place`, and gives its variables their values.
    fn bind(&mut self, pat: PatId, mut place: Place) {
        let body = self.body;
        if self.is_behind(pat) {
            place = Place::OTHER;
        }
        match &body[pat] {
            Pat::Bind { id, subpat } => {
                let by_reference = match self.infer.binding_mode(pat) {
                    Some(BindingMode(by, _)) => matches!(by, ByRef::Yes(_)),
                    None => matches!(body[*id].mode, BindingAnnotation::Ref | BindingAnnotation::RefMut),
                };
                if by_reference {
                    self.borrow(place);
                } else {
                    self.take(place);
                }
                let local = self.declare(*id, pat);
                self.assign(local);
                if let Some(subpat) = subpat {
                    self.bind(*subpat, place);
                }
            }
            Pat::Or(pats) => pats.iter().for_each(|p| self.bind(*p, place)),
            Pat::Expr(target) => {
                self.take(place);
                let target = self.place(*target);
                self.replace(target);
            }
            Pat::Ref { pat, .. } | Pat::Deref { inner: pat } => self.bind(*pat, Place::OTHER),
            other => other.walk_child_pats(|p| self.bind(p, place.part())),
        }
    }

    /// The local of the variable `id`, if one of its type is followed. The alternatives of a pattern have one together.
    fn declare(&mut self, id: BindingId, pat: PatId) -> Option<Local> {
        if let Some(known) = self.variables.get(&id) {
            return Some(*known);
        }
        let local = self.declare_later(id, pat)?;
        self.variables.insert(id, local);
        Some(local)
    }

    /// The statements of the block `expr`. The temporaries of its last expression end with that if `ends`.
    fn block(&mut self, expr: ExprId, statements: &'a [Statement], tail: Option<ExprId>, dest: Option<Local>, ends: bool) {
        let (depth, declares) = (self.scopes.len(), self.declares);
        self.declares = self.enter(false);
        for statement in statements {
            match statement {
                Statement::Item(_) => {}
                Statement::Expr { expr, .. } => {
                    let scope = self.enter(true);
                    let local = self.temporary(*expr, scope);
                    // rustc has the value of a block where its last expression is.
                    if let Some(local) = local {
                        self.locals[local].0 = Origin::Temporary(last_of(self.context.body, *expr));
                    }
                    self.leave();
                }
                Statement::Let { pat, initializer, else_branch, .. } => {
                    let around = self.scopes.len();
                    self.declares = self.enter(false);
                    if self.is_super(expr, *pat) {
                        self.declare_super(*pat, *initializer);
                    } else {
                        self.enter(true);
                        self.declare_all(*pat, *initializer, *else_branch, around);
                        self.leave();
                    }
                }
            }
        }
        match tail {
            Some(tail) if ends => self.put_alone(dest, tail),
            Some(tail) => self.put(dest, tail),
            None => self.assign(dest),
        }
        while self.scopes.len() > depth {
            self.leave();
        }
        self.declares = declares;
    }

    /// A `let`. The scopes `around` it are those of an `else`.
    fn declare_all(&mut self, pat: PatId, init: Option<ExprId>, or: Option<ExprId>, around: usize) {
        let Some(init) = init else {
            self.body.walk_pats(pat, &mut |p| {
                if let Pat::Bind { id, .. } = self.context.body[p] {
                    self.declare(id, p);
                }
            });
            return;
        };
        self.extend_borrowed(init, self.declares);
        if self.borrows(pat) {
            self.extend_all(init, self.declares);
        }
        let Some(or) = or else {
            return self.initialize(pat, init);
        };
        let other = self.flow.block();
        let place = self.place(init);
        self.branch(Otherwise { depth: around, to: other });
        self.bind(pat, place);
        let goes_on = std::mem::replace(&mut self.at, other);
        let inner = self.scopes.split_off(around);
        self.put_alone(None, or);
        self.scopes.extend(inner);
        self.at = goes_on;
    }

    /// `let pat = init;`
    fn initialize(&mut self, pat: PatId, init: ExprId) {
        if let Pat::Bind { id, subpat: None } = self.context.body[pat]
            && !matches!(self.infer.binding_mode(pat), Some(BindingMode(ByRef::Yes(_), _)))
        {
            // The value goes to the variable itself.
            let local = self.declare_later(id, pat);
            self.put(local, init);
            self.variables.extend(local.map(|local| (id, local)));
        } else {
            let place = self.place(init);
            self.bind(pat, place);
        }
    }

    /// [`Lowering::declare`] for a variable that its own initializer doesn't see.
    fn declare_later(&mut self, id: BindingId, pat: PatId) -> Option<Local> {
        let ty = self.infer.binding_ty(id);
        (self.follows)(ty).then(|| self.local(Origin::Variable(pat), ty, self.declares))
    }

    /// A `super let`: it lives as long as the value of the block that it is in.
    fn declare_super(&mut self, pat: PatId, init: Option<ExprId>) {
        let extended = self.extended_lets.get(&pat).copied();
        self.declares = extended.unwrap_or_else(|| self.ending());
        let Some(init) = init else { return };
        if extended.is_some() {
            self.extend_borrowed(init, self.declares);
            if self.borrows(pat) {
                self.extend_all(init, self.declares);
            }
        }
        self.initialize(pat, init);
    }
}

/// The last expression of the block `expr`, and of the blocks that this is.
fn last_of(body: &ExpressionStore, mut expr: ExprId) -> ExprId {
    while let Expr::Block { tail: Some(tail), .. } = &body[expr] {
        expr = *tail;
    }
    expr
}

fn is_logic(expr: &Expr) -> bool {
    matches!(expr, Expr::BinaryOp { op: Some(BinaryOp::LogicOp(_)), .. })
}

/// Whether the temporaries of the condition `expr` end with it: those of a `let` live on where it holds.
fn ends_a_condition(expr: &Expr) -> bool {
    !is_logic(expr) && !matches!(expr, Expr::Let { .. })
}
