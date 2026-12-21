//! `is_candidate_for_elision`: whether the lifetimes of a signature's output follow from the elision rules, with the first of
//! the inputs' elided. rustc decides the first part (`lifetime_elision_allowed`) when it resolves the names.

use super::refs::{Lt, Mode, Name, Refs, Scope};
use ra_ap_syntax::ast::{self, AstNode};

#[derive(Clone, Copy)]
enum State {
    None,
    /// One parameter has lifetimes, and one kind of them.
    Param,
    /// A reference as `self`.
    SelfRef,
    Err,
}

/// How many lifetimes elision sees among these: each elided one, and each name.
fn distinct(lts: &[Lt]) -> usize {
    let mut names: Vec<&Name> = Vec::new();
    let mut count = 0;
    for lt in lts {
        match &lt.name {
            Name::Anonymous => count += 1,
            name if !names.contains(&name) => {
                names.push(name);
                count += 1;
            }
            _ => {}
        }
    }
    count
}

fn step(state: State, found: usize) -> State {
    match (state, found) {
        (state, 0) => state,
        (State::None, 1) => State::Param,
        (State::None | State::Param, _) => State::Err,
        (state, _) => state,
    }
}

/// `self: &Self`, and `&mut Self`.
fn is_ref_to_self(ty: &ast::Type) -> bool {
    matches!(ty, ast::Type::RefType(r) if r.ty().is_some_and(|t| t.syntax().text() == "Self"))
}

/// Does a signature, as `params` and `ret`, take its output's lifetimes from its inputs by elision, the first lifetime of
/// the inputs being an elided one? `uncertain` is set when a path in it may hide lifetimes that this can't see.
pub(super) fn possible(params: Option<ast::ParamList>, ret: Option<ast::RetType>, scope: &Scope, uncertain: &mut bool) -> bool {
    let Some(params) = params else { return false };
    let own = params.self_param();
    let types: Vec<ast::Type> = params.params().filter_map(|p| p.ty()).collect();
    let mut state = State::None;
    if let Some(param) = &own {
        let mut refs = Refs::new(scope, Mode::Ast);
        refs.self_param(param);
        *uncertain |= refs.uncertain;
        // `self` takes precedence over the other parameters.
        state = match param.ty() {
            _ if param.amp_token().is_some() => State::SelfRef,
            None => State::None,
            Some(ty) if is_ref_to_self(&ty) => State::SelfRef,
            Some(_) if refs.lts.is_empty() && !refs.uncertain => State::None,
            Some(_) => {
                *uncertain = true;
                if scope.assume_hidden { State::SelfRef } else { State::None }
            }
        };
    }
    for ty in &types {
        let mut refs = Refs::new(scope, Mode::Ast);
        refs.ty(ty);
        *uncertain |= refs.uncertain;
        state = step(state, distinct(&refs.lts));
    }
    if !matches!(state, State::Param | State::SelfRef) {
        return false;
    }
    let mut output = Refs::new(scope, Mode::Walk).output();
    if let Some(ty) = ret.and_then(|r| r.ty()) {
        output.ty(&ty);
    }
    *uncertain |= output.uncertain;
    if output.lts.is_empty() {
        return false;
    }
    let mut inputs = Refs::new(scope, Mode::Walk);
    if let Some(param) = &own {
        inputs.self_param(param);
    }
    for ty in &types {
        inputs.ty(ty);
    }
    *uncertain |= inputs.uncertain;
    inputs.lts.first().is_some_and(|lt| lt.name == Name::Anonymous)
}
