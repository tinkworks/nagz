//! `map_unwrap_or`, by the rules of clippy 1.100.1's `methods/map_unwrap_or.rs`, `map_unwrap_or_else.rs` and
//! `map_unwrap_or_default.rs`: `a.map(f).unwrap_or(b)` and its like, on an `Option` or a `Result`.
//!
//! The syntax tier finds one where the text says what the receiver is. Here its type does.

use super::bodies::{Verdict, is_unknown};
use super::manual_map::{Reader, for_each};
use ra_ap_hir_def::expr_store::ExpressionStore;
use ra_ap_hir_def::hir::{BindingId, Expr, ExprId, Literal};
use ra_ap_syntax::TextRange;
use std::collections::HashSet;

/// The Rust that has `Result::map_or` and `Result::map_or_else`.
const RESULT_MAP_OR: u32 = 41;
/// The Rust that has `Option::is_some_and` and `Result::is_ok_and`.
const IS_VARIANT_AND: u32 = 70;
/// The Rust that has `Option::map_or_default` and `Result::map_or_default`.
pub(crate) const MAP_OR_DEFAULT: u32 = 98;

/// Whether `text` may have a finding: the names of both methods.
pub(super) fn may_have(text: &str) -> bool {
    text.contains("unwrap_or") && text.contains("map")
}

/// How the `map` ends.
#[derive(Clone, Copy)]
enum End {
    Or(ExprId),
    OrElse(ExprId),
    OrDefault,
}

/// `receiver.map(f).unwrap_or(..)`, or with one of the other ends.
#[derive(Clone, Copy)]
pub(super) struct Candidate {
    id: ExprId,
    map: ExprId,
    receiver: ExprId,
    f: ExprId,
    end: End,
}

/// What is said of one, where the crate's `msrv` allows `since` and, if there is an `until`, not that: minor versions of Rust 1.
pub(super) struct Answer {
    pub(super) verdict: Verdict,
    pub(super) since: u32,
    pub(super) until: Option<u32>,
}

impl Answer {
    fn since(since: u32, verdict: Verdict) -> Answer {
        Answer { verdict, since, until: None }
    }
}

impl Candidate {
    pub(super) fn of(body: &ExpressionStore, id: ExprId) -> Option<Candidate> {
        let Expr::MethodCall { receiver: map, method_name, args, .. } = &body[id] else { return None };
        let end = match (method_name.as_str(), &**args) {
            ("unwrap_or", [arg]) => End::Or(*arg),
            ("unwrap_or_else", [arg]) => End::OrElse(*arg),
            ("unwrap_or_default", []) => End::OrDefault,
            _ => return None,
        };
        let Expr::MethodCall { receiver, method_name, args, .. } = &body[*map] else { return None };
        match **args {
            [f] if method_name.as_str() == "map" => Some(Candidate { id, map: *map, receiver: *receiver, f, end }),
            _ => None,
        }
    }

    /// The parts that clippy wants to be written there, and not made by a macro.
    pub(super) fn parts(&self) -> impl Iterator<Item = ExprId> {
        let arg = match self.end {
            End::Or(arg) | End::OrElse(arg) => Some(arg),
            End::OrDefault => None,
        };
        [self.map, self.receiver, self.f].into_iter().chain(arg)
    }

    /// What clippy says. `place` is where an expression is in the file, and `is_desugared` whether rustc makes other code of it.
    pub(super) fn answers(
        &self,
        reader: &Reader<'_>,
        place: &dyn Fn(ExprId) -> Option<TextRange>,
        is_desugared: &dyn Fn(ExprId) -> bool,
    ) -> Vec<Answer> {
        let receiver = reader.infer.expr_ty(self.receiver).strip_references();
        let is_option = reader.is_option(receiver);
        if !is_option && !reader.is_result(receiver) {
            if !is_unknown(receiver) {
                return Vec::new();
            }
            let since = if matches!(self.end, End::OrDefault) { MAP_OR_DEFAULT } else { 0 };
            return vec![Answer::since(since, Verdict::Unknown)];
        }
        let since = if is_option { 0 } else { RESULT_MAP_OR };
        let said = |option: &'static str, result: &'static str| Verdict::Fires(if is_option { option } else { result });
        match self.end {
            End::OrDefault => {
                let ty = reader.infer.expr_ty(self.id);
                let verdict = if is_unknown(ty) {
                    Verdict::Unknown
                } else if ty.is_bool() {
                    // Clippy leaves it to `manual_is_variant_and`.
                    Verdict::Quiet
                } else {
                    said(
                        "called `map(_).unwrap_or_default()` on an `Option` value",
                        "called `map(_).unwrap_or_default()` on a `Result` value",
                    )
                };
                vec![Answer::since(MAP_OR_DEFAULT, verdict)]
            }
            End::OrElse(arg) => {
                if !mutated(reader, self.receiver).is_disjoint(&mutated(reader, arg)) {
                    return Vec::new();
                }
                let verdict = said(
                    "called `map(<f>).unwrap_or_else(<g>)` on an `Option` value",
                    "called `map(<f>).unwrap_or_else(<g>)` on a `Result` value",
                );
                vec![Answer::since(since, verdict)]
            }
            End::Or(arg) => {
                if is_desugared(arg) {
                    return Vec::new();
                }
                let ty = reader.infer.expr_ty(arg);
                if !reader.is_copy(ty) && self.uses_before(reader, arg, place) {
                    // Of a type that isn't known, nothing says whether it is `Copy`.
                    let is_open = is_unknown(ty) || ty.references_non_lt_error();
                    return if is_open { vec![Answer::since(since, Verdict::Unknown)] } else { Vec::new() };
                }
                let other =
                    said("called `map(<f>).unwrap_or(<a>)` on an `Option` value", "called `map(<f>).unwrap_or(<a>)` on a `Result` value");
                if is_option && reader.is_none(reader.value(arg)) {
                    return vec![Answer::since(since, Verdict::Fires("called `map(<f>).unwrap_or(None)` on an `Option` value"))];
                }
                if !matches!(reader.body[arg], Expr::Literal(Literal::Bool(false))) {
                    return vec![Answer::since(since, other)];
                }
                let is_false = said(
                    "called `map(<f>).unwrap_or(false)` on an `Option` value",
                    "called `map(<f>).unwrap_or(false)` on a `Result` value",
                );
                vec![Answer { verdict: other, since, until: Some(IS_VARIANT_AND) }, Answer::since(IS_VARIANT_AND, is_false)]
            }
        }
    }

    /// Clippy's `UnwrapVisitor` and `ReferenceVisitor`: whether a variable of `arg` is used in the body before it. `map_or` would move it
    /// before that. As spans compare, one that `arg` starts with is before it (`a` of `a.clone()`).
    fn uses_before(&self, reader: &Reader<'_>, arg: ExprId, place: &dyn Fn(ExprId) -> Option<TextRange>) -> bool {
        let mut names: HashSet<BindingId> = HashSet::new();
        for_each(reader.body, arg, &mut |e| names.extend(reader.local(e)), &mut |_| ());
        if names.is_empty() {
            return false;
        }
        let Some(arg) = place(arg) else { return true };
        let is_before = |e: ExprId| {
            let is_one = reader.local(e).is_some_and(|local| names.contains(&local));
            is_one && place(e).is_none_or(|at| (at.start(), at.end()) < (arg.start(), arg.end()))
        };
        match self.closure(reader) {
            Some(within) => within.into_iter().any(is_before),
            None => reader.body.exprs().any(|(e, _)| is_before(e)),
        }
    }

    /// What is in the innermost closure around this, if there is one: a body of its own for rustc.
    fn closure(&self, reader: &Reader<'_>) -> Option<HashSet<ExprId>> {
        let closures = reader.body.exprs().filter_map(|(_, e)| if let Expr::Closure { body, .. } = e { Some(*body) } else { None });
        let inside = closures.map(|root| {
            let mut all = HashSet::new();
            for_each(reader.body, root, &mut |e| all.extend([e]), &mut |_| ());
            all
        });
        inside.filter(|all| all.contains(&self.id)).min_by_key(HashSet::len)
    }
}

/// Clippy's `mutated_variables`: the variables that `e` assigns to or borrows mutably.
fn mutated(reader: &Reader<'_>, e: ExprId) -> HashSet<BindingId> {
    let mut out = HashSet::new();
    reader.for_each_mutated(e, &mut |local| out.extend([local]));
    out
}
