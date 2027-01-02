//! `needless_lifetimes` and `elidable_lifetime_names` on a function, and its `extra_unused_lifetimes`.

use super::decls::Decls;
use super::refs::{Mode, Name, Refs, Scope};
use super::{Sink, is_item, msrv_allows};
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, HasGenericParams, HasTypeBounds};
use ra_ap_syntax::{NodeOrToken, SyntaxKind, SyntaxNode, TextSize};

/// Where the bounds of a predicate are written.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Origin {
    /// `<T: A>`.
    Param,
    /// `where T: A`.
    Where,
    /// `x: impl A`.
    ImplTrait,
}

/// A bound predicate of the function's generics, or a region predicate.
struct Pred {
    bounded: Option<ast::Type>,
    region: bool,
    bounds: Vec<ast::TypeBound>,
    /// The lifetimes that `for<..>` brings.
    binder: Vec<String>,
    origin: Origin,
}

enum Input {
    SelfParam(ast::SelfParam),
    Param(ast::Type),
}

struct Signature {
    /// The lifetimes the function declares, and where.
    lifetimes: Vec<(String, TextSize)>,
    preds: Vec<Pred>,
    inputs: Vec<Input>,
    output: Option<ast::Type>,
}

impl Signature {
    fn of(f: &ast::Fn) -> Signature {
        let mut sig = Signature { lifetimes: Vec::new(), preds: Vec::new(), inputs: Vec::new(), output: None };
        let bounds = |list: Option<ast::TypeBoundList>| list.iter().flat_map(ast::TypeBoundList::bounds).collect::<Vec<_>>();
        for param in f.generic_param_list().iter().flat_map(ast::GenericParamList::generic_params) {
            match param {
                ast::GenericParam::LifetimeParam(p) => {
                    if let Some(lifetime) = p.lifetime() {
                        sig.lifetimes.push((lifetime.text().to_string(), lifetime.syntax().text_range().start()));
                    }
                    let own = bounds(p.type_bound_list());
                    if !own.is_empty() {
                        sig.preds.push(Pred { bounded: None, region: true, bounds: own, binder: Vec::new(), origin: Origin::Param });
                    }
                }
                ast::GenericParam::TypeParam(p) => {
                    let pred = Pred {
                        bounded: None,
                        region: false,
                        bounds: bounds(p.type_bound_list()),
                        binder: Vec::new(),
                        origin: Origin::Param,
                    };
                    sig.preds.push(pred);
                }
                ast::GenericParam::ConstParam(_) => {}
            }
        }
        for pred in f.where_clause().iter().flat_map(ast::WhereClause::predicates) {
            let binder = pred
                .for_binder()
                .and_then(|b| b.generic_param_list())
                .iter()
                .flat_map(ast::GenericParamList::lifetime_params)
                .filter_map(|p| p.lifetime().map(|l| l.text().to_string()))
                .collect();
            sig.preds.push(Pred {
                bounded: pred.ty(),
                region: pred.lifetime().is_some(),
                bounds: bounds(pred.type_bound_list()),
                binder,
                origin: Origin::Where,
            });
        }
        if let Some(params) = f.param_list() {
            sig.inputs.extend(params.self_param().map(Input::SelfParam));
            for ty in params.params().filter_map(|p| p.ty()) {
                for synthetic in ty.syntax().descendants().filter_map(ast::ImplTraitType::cast) {
                    let own = bounds(synthetic.type_bound_list());
                    sig.preds.push(Pred { bounded: None, region: false, bounds: own, binder: Vec::new(), origin: Origin::ImplTrait });
                }
                sig.inputs.push(Input::Param(ty));
            }
        }
        sig.output = f.ret_type().and_then(|r| r.ty());
        sig
    }
}

/// What clippy says of a function: the lifetimes it could elide, which it says in one finding, and the lifetimes it declares and
/// doesn't use.
#[derive(Default)]
struct Outcome {
    elide: Option<Elision>,
    extra: Vec<(String, TextSize)>,
    /// A path that may hide lifetimes was met.
    uncertain: bool,
}

#[derive(PartialEq)]
struct Elision {
    lint: Lint,
    names: Vec<String>,
    at: TextSize,
}

impl Outcome {
    /// What both outcomes say.
    fn agree(self, other: Outcome) -> Outcome {
        Outcome {
            elide: if self.elide == other.elide { self.elide } else { None },
            extra: if self.extra == other.extra { self.extra } else { Vec::new() },
            uncertain: false,
        }
    }
}

pub(super) fn check(node: &SyntaxNode, config: &Config, sink: &mut Sink<'_>) {
    let Some(f) = ast::Fn::cast(node.clone()) else { return };
    let parent = node.parent();
    // A function of an `extern` block is no item of clippy's here.
    if parent.as_ref().is_some_and(|p| p.kind() == SyntaxKind::EXTERN_ITEM_LIST) {
        return;
    }
    let of_trait = parent
        .filter(|p| p.kind() == SyntaxKind::ASSOC_ITEM_LIST)
        .and_then(|p| p.parent())
        .and_then(ast::Impl::cast)
        .is_some_and(|i| i.trait_().is_some());
    let first = analyze(&f, !of_trait, config, &Scope::new(node, false));
    let outcome = if first.uncertain { first.agree(analyze(&f, !of_trait, config, &Scope::new(node, true))) } else { first };
    if let Some(Elision { lint, names, at }) = outcome.elide {
        sink(lint, node, at, format!("the following explicit lifetimes could be elided: {}", names.join(", ")).into());
    }
    for (_, at) in outcome.extra {
        sink(Lint::ExtraUnusedLifetimes, node, at, "this lifetime isn't used in the function definition".into());
    }
}

/// `check_fn_inner`. `report_extra` is that the function isn't a method of a trait's implementation.
fn analyze(f: &ast::Fn, report_extra: bool, config: &Config, scope: &Scope) -> Outcome {
    let mut out = Outcome::default();
    let sig = Signature::of(f);
    if has_where_lifetimes(&sig, scope) {
        return out;
    }
    // A bound with a lifetime of its own, the `'_` of `impl Iterator<Item = &T>` included, ends it.
    for pred in sig.preds.iter().filter(|p| p.origin != Origin::Where) {
        let mut refs = Refs::new(scope, Mode::Hir);
        if pred.origin == Origin::Param {
            refs = refs.lenient();
        }
        pred.bounds.iter().for_each(|b| refs.bound(b));
        out.uncertain |= refs.uncertain;
        if refs.exotic || refs.lts.iter().any(|l| l.name != Name::Static) {
            return out;
        }
    }
    out.elide = elide(f, &sig, config, scope, &mut out.uncertain);
    if report_extra {
        out.extra = sig.lifetimes.iter().filter(|(name, _)| !is_used(f, name)).cloned().collect();
    }
    out
}

/// Does the signature say anything of lifetimes in its generics that this has no reasoning for?
fn has_where_lifetimes(sig: &Signature, scope: &Scope) -> bool {
    for pred in &sig.preds {
        if pred.region {
            return true;
        }
        let mut refs = Refs::new(scope, Mode::Hir).lenient();
        if let Some(bounded) = &pred.bounded {
            refs.ty(bounded);
            // The lifetime of a trait object is there, if only elided.
            if matches!(bounded, ast::Type::DynTraitType(_)) || !refs.all().is_empty() {
                return true;
            }
        }
        pred.bounds.iter().for_each(|b| refs.bound(b));
        if refs.unelided_dyn || refs.all().iter().any(|lt| matches!(&lt.name, Name::Named(n) if !pred.binder.contains(n))) {
            return true;
        }
    }
    false
}

/// `could_use_elision`, and the lint it picks.
fn elide(f: &ast::Fn, sig: &Signature, config: &Config, scope: &Scope, uncertain: &mut bool) -> Option<Elision> {
    let mut input = Refs::new(scope, Mode::Hir);
    for each in &sig.inputs {
        match each {
            Input::SelfParam(param) => input.self_param(param),
            Input::Param(ty) => input.ty(ty),
        }
    }
    let mut output = Refs::new(scope, Mode::Hir).output();
    if let Some(ty) = &sig.output {
        output.ty(ty);
    }
    *uncertain |= input.uncertain | output.uncertain;
    if input.unelided_dyn || output.unelided_dyn || input.exotic || output.exotic {
        return None;
    }
    if non_elidable_self_type(f, config, scope, uncertain) || f.body().is_some_and(|b| names_a_lifetime(b.syntax(), &scope.decls)) {
        return None;
    }
    let declared = |name: &str| sig.lifetimes.iter().any(|(d, _)| d == name);
    // A lifetime of the impl or of a `for<..>` is no one's to elide.
    if input.lts.iter().chain(&output.lts).any(|lt| matches!(&lt.name, Name::Named(n) if !declared(n))) {
        return None;
    }
    // The lifetimes that the inputs have, elided or not, are among the generics too, and are named `'_`.
    let anonymous = input.lts.iter().any(|lt| lt.name == Name::Anonymous);
    let nested = input.nested.iter().chain(&output.nested);
    if nested.into_iter().any(|lt| match &lt.name {
        Name::Named(n) => declared(n),
        Name::Anonymous => anonymous,
        Name::Static => false,
    }) {
        return None;
    }
    let mut occurrences: Vec<(&str, usize)> = Vec::new();
    for lt in &input.lts {
        if let Name::Named(n) = &lt.name {
            match occurrences.iter_mut().find(|(o, _)| o == n) {
                Some(seen) => seen.1 += 1,
                None => occurrences.push((n, 1)),
            }
        }
    }
    let in_output = |name: &str| output.lts.iter().any(|lt| matches!(&lt.name, Name::Named(n) if n == name));
    let names: Vec<&str> =
        occurrences.iter().filter(|(n, count)| *count == 1 && (input.lts.len() == 1 || !in_output(n))).map(|(n, _)| *n).collect();
    names.first()?;
    // A lifetime that something else than a `&` has can't just be taken out.
    let other =
        input.lts.iter().chain(&output.lts).any(|lt| !lt.in_ref && matches!(&lt.name, Name::Named(n) if names.contains(&n.as_str())));
    // clippy's spans are sorted: its first is the declaration that comes first, which isn't always the first one used.
    let at = sig.lifetimes.iter().filter(|(n, _)| names.contains(&n.as_str())).map(|(_, at)| *at).min()?;
    let lint = if other { Lint::ElidableLifetimeNames } else { Lint::NeedlessLifetimes };
    Some(Elision { lint, names: names.iter().map(|n| (*n).to_string()).collect(), at })
}

/// elision doesn't work for explicit self types before Rust 1.81.
fn non_elidable_self_type(f: &ast::Fn, config: &Config, scope: &Scope, uncertain: &mut bool) -> bool {
    let Some(params) = f.param_list() else { return false };
    let Some(ty) = params.self_param().and_then(|p| p.ty()) else { return false };
    // clippy looks at the first parameter of the body, or at the one of a signature that has no other.
    if f.body().is_none() && params.params().next().is_some() || msrv_allows(f.syntax(), config, 81) {
        return false;
    }
    let mut refs = Refs::new(scope, Mode::Hir);
    refs.ty(&ty);
    *uncertain |= refs.uncertain;
    !refs.all().is_empty()
}

/// Is a lifetime written in the body, the labels aside? clippy sees the code of macros too: this sees the arguments of a call
/// and what the file's own `macro_rules!` write.
fn names_a_lifetime(node: &SyntaxNode, decls: &Decls) -> bool {
    node.children_with_tokens().any(|element| match element {
        NodeOrToken::Token(t) => {
            let label = t
                .parent()
                .and_then(|l| l.parent())
                .is_some_and(|p| matches!(p.kind(), SyntaxKind::LABEL | SyntaxKind::BREAK_EXPR | SyntaxKind::CONTINUE_EXPR));
            t.kind() == SyntaxKind::LIFETIME_IDENT && !matches!(t.text(), "'_" | "'static") && !label
        }
        NodeOrToken::Node(n) => {
            if is_item(&n) {
                return false;
            }
            let written = ast::MacroCall::cast(n.clone()).and_then(|call| {
                let name = call.path()?.segment()?.name_ref()?;
                decls.lifetimes_written(name.text()).map(|l| l.iter().any(|l| !matches!(l.as_str(), "'_" | "'static")))
            });
            written == Some(true) || names_a_lifetime(&n, decls)
        }
    })
}

/// Does the signature use the lifetime `name`, which it declares?
fn is_used(f: &ast::Fn, name: &str) -> bool {
    let parts = [SyntaxKind::GENERIC_PARAM_LIST, SyntaxKind::PARAM_LIST, SyntaxKind::RET_TYPE, SyntaxKind::WHERE_CLAUSE];
    f.syntax().children().filter(|c| parts.contains(&c.kind())).flat_map(|c| c.descendants_with_tokens()).any(|element| {
        let NodeOrToken::Token(t) = element else { return false };
        let declares = t.parent().and_then(|l| l.parent()).is_some_and(|p| p.kind() == SyntaxKind::LIFETIME_PARAM);
        t.kind() == SyntaxKind::LIFETIME_IDENT && t.text() == name && !declares
    })
}
