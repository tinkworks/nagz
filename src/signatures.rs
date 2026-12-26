//! What the signatures of a crate's items say: `extra_unused_type_parameters`, `box_collection`, `rc_buffer` and `rc_mutex`, ported
//! from clippy 1.100.1's `extra_unused_type_parameters.rs` and the files of the others in `types/` (and the pass of `types/mod.rs` that runs
//! them). They leave an exported item alone (`avoid-breaking-exported-api`), so an item makes [`Candidate`]s and
//! [`crate::gated`] says when they are findings.

use crate::Lint;
use crate::complexity;
use crate::gated::{Candidate, Via, When};
use crate::outline::type_path;
use crate::source::head_start;
use crate::syntax::scan::any_ident;
use crate::syntax::{Name, Std, resolve, segments, which};
use ra_ap_syntax::ast::{self, HasGenericArgs, HasGenericParams, HasName, HasTypeBounds};
use ra_ap_syntax::{AstNode, NodeOrToken, SyntaxKind, SyntaxNode, TextRange, TextSize};
use std::collections::HashSet;

pub(crate) fn candidates(item: &SyntaxNode, out: &mut Vec<Candidate>) {
    types(item, out);
    match item.kind() {
        SyntaxKind::FN if item.parent().is_none_or(|p| p.kind() != SyntaxKind::ASSOC_ITEM_LIST) => {
            if let Some(f) = ast::Fn::cast(item.clone()) {
                extra_unused_type_parameters(&f, Via::Item, out);
            }
        }
        SyntaxKind::IMPL => {
            let Some(imp) = ast::Impl::cast(item.clone()).filter(|i| i.trait_().is_none()) else { return };
            let of = type_path(imp.self_ty());
            for assoc in imp.assoc_item_list().into_iter().flat_map(|l| l.assoc_items()) {
                if let ast::AssocItem::Fn(f) = assoc {
                    extra_unused_type_parameters(&f, Via::Method(of.clone()), out);
                }
            }
        }
        _ => {}
    }
}

/// Where a generic parameter starts, and where it ends with the bounds written beside it.
struct Span {
    lo: TextSize,
    /// Where it ends, with the bounds written beside it in the list of generics, which clippy's span for it takes in.
    hi_with_bounds: TextSize,
}

fn span_of(param: &ast::GenericParam) -> Option<Span> {
    match param {
        ast::GenericParam::TypeParam(p) => {
            let name = p.name()?;
            let name_hi = name.syntax().text_range().end();
            let with_bounds = p.type_bound_list().map_or(name_hi, |b| b.syntax().text_range().end());
            Some(Span { lo: name.syntax().text_range().start(), hi_with_bounds: with_bounds })
        }
        ast::GenericParam::LifetimeParam(p) => {
            let l = p.lifetime()?;
            let r = l.syntax().text_range();
            Some(Span { lo: r.start(), hi_with_bounds: r.end() })
        }
        ast::GenericParam::ConstParam(p) => {
            let r = p.syntax().text_range();
            Some(Span { lo: head_start(p.syntax()), hi_with_bounds: r.end() })
        }
    }
}

/// The macros of std that expand to something in a body.
const EXPANDING: &[&str] = &[
    "assert",
    "assert_eq",
    "assert_ne",
    "dbg",
    "debug_assert",
    "debug_assert_eq",
    "debug_assert_ne",
    "eprint",
    "eprintln",
    "format",
    "panic",
    "print",
    "println",
    "todo",
    "try",
    "unimplemented",
    "unreachable",
    "vec",
    "write",
    "writeln",
];

/// `{}`, or a body of macros alone, one of which may expand to nothing.
fn is_empty_body(body: &ast::BlockExpr) -> bool {
    let Some(list) = body.stmt_list() else { return true };
    let mut statements: Vec<SyntaxNode> = list.syntax().children().filter(|c| ast::Stmt::can_cast(c.kind())).collect();
    statements.extend(list.tail_expr().map(|e| e.syntax().clone()));
    let call_of = |node: &SyntaxNode| -> Option<ast::MacroCall> {
        ast::MacroCall::cast(node.clone())
            .or_else(|| node.descendants().find(|n| n.kind() == SyntaxKind::MACRO_CALL).and_then(ast::MacroCall::cast))
    };
    let only_macros = statements
        .iter()
        .all(|s| matches!(s.kind(), SyntaxKind::MACRO_CALL | SyntaxKind::MACRO_EXPR | SyntaxKind::EXPR_STMT) && call_of(s).is_some());
    if statements.is_empty() {
        return true;
    }
    only_macros
        && statements
            .iter()
            .filter_map(call_of)
            .any(|m| !m.path().and_then(|p| p.segment()).and_then(|s| s.name_ref()).is_some_and(|n| EXPANDING.contains(&n.text())))
}

/// The first segment of a path that has no qualifier: the name that a mention is of.
fn mentioned(node: &SyntaxNode) -> Option<String> {
    let segment = ast::PathSegment::cast(node.parent()?)?;
    let path = ast::Path::cast(segment.syntax().parent()?)?;
    if path.qualifier().is_some() {
        return None;
    }
    ast::NameRef::cast(node.clone()).map(|n| n.text().strip_prefix("r#").unwrap_or(n.text()).to_string())
}

/// The names a function's signature and body mention, as clippy's walk has it: what a where-clause says of a parameter
/// by itself is no mention, a nested item is another body, and a macro's tokens may be anything.
fn mentions(f: &ast::Fn, params: &HashSet<String>) -> HashSet<String> {
    let mut out = HashSet::new();
    let mut todo = vec![f.syntax().clone()];
    while let Some(node) = todo.pop() {
        for child in node.children() {
            match child.kind() {
                SyntaxKind::MACRO_CALL | SyntaxKind::MACRO_EXPR | SyntaxKind::MACRO_PAT | SyntaxKind::MACRO_TYPE => {
                    out.extend(
                        child
                            .descendants_with_tokens()
                            .filter_map(NodeOrToken::into_token)
                            .filter(|t| t.kind() == SyntaxKind::IDENT)
                            .map(|t| t.text().strip_prefix("r#").unwrap_or(t.text()).to_string()),
                    );
                    continue;
                }
                // A function inside it has its own generics and its own body.
                kind if ast::Item::can_cast(kind) => continue,
                SyntaxKind::WHERE_PRED => {
                    if let Some(pred) = ast::WherePred::cast(child.clone()) {
                        // `where T: Trait`, or `&T: Trait`: only a bound on a parameter, whose bounds are what is read.
                        let bare = pred.ty().and_then(|t| bare_parameter(&t, params));
                        for part in child.children() {
                            if bare.is_some() && pred.ty().is_some_and(|t| t.syntax() == &part) {
                                continue;
                            }
                            todo.push(part);
                        }
                        continue;
                    }
                }
                SyntaxKind::NAME_REF => {
                    if let Some(name) = mentioned(&child) {
                        out.insert(name);
                    }
                }
                _ => {}
            }
            todo.push(child);
        }
    }
    out
}

/// The parameter that `ty` is, behind references.
fn bare_parameter(ty: &ast::Type, params: &HashSet<String>) -> Option<String> {
    match ty {
        ast::Type::RefType(r) => bare_parameter(&r.ty()?, params),
        ast::Type::ParenType(p) => bare_parameter(&p.ty()?, params),
        ast::Type::PathType(p) => {
            let path = p.path()?;
            let segments = segments(&path)?;
            match segments.as_slice() {
                [name] if params.contains(name) && path.segment()?.generic_arg_list().is_none() => Some(name.clone()),
                _ => None,
            }
        }
        _ => None,
    }
}

/// The traits that bound `name`, in the list of its generics and in a where-clause, by what they may be of the crate.
fn bound_traits(f: &ast::Fn, name: &str, params: &HashSet<String>) -> (Vec<Vec<String>>, bool) {
    let mut paths = Vec::new();
    let mut in_where = false;
    let mut add = |bounds: Option<ast::TypeBoundList>| {
        for bound in bounds.into_iter().flat_map(|b| b.bounds()) {
            let Some(ast::Type::PathType(ty)) = bound.ty() else { continue };
            let Some(path) = ty.path() else { continue };
            if !matches!(resolve(&path), Name::Foreign(_)) {
                paths.extend(segments(&path));
            }
        }
    };
    for param in f.generic_param_list().into_iter().flat_map(|l| l.generic_params()) {
        if let ast::GenericParam::TypeParam(p) = param
            && p.name().is_some_and(|n| n.text() == name)
        {
            add(p.type_bound_list());
        }
    }
    for pred in f.where_clause().into_iter().flat_map(|w| w.predicates()) {
        if pred.ty().and_then(|t| bare_parameter(&t, params)).is_some_and(|n| n == name) {
            in_where = true;
            add(pred.type_bound_list());
        }
    }
    (paths, in_where)
}

fn extra_unused_type_parameters(f: &ast::Fn, via: Via, out: &mut Vec<Candidate>) {
    let Some(list) = f.generic_param_list() else { return };
    let params: Vec<ast::GenericParam> = list.generic_params().collect();
    let Some(body) = f.body() else { return };
    if params.is_empty() || is_empty_body(&body) {
        return;
    }
    let type_params: HashSet<String> = params
        .iter()
        .filter_map(|p| if let ast::GenericParam::TypeParam(p) = p { p.name().map(|n| n.text().to_string()) } else { None })
        .collect();
    if type_params.is_empty() {
        return;
    }
    let used = mentions(f, &type_params);
    // The extra parameters: their place in the list, the traits that may be the crate's that bound them, and whether a
    // where-clause bounds them.
    let mut extra: Vec<(usize, Vec<Vec<String>>, bool)> = Vec::new();
    for (i, param) in params.iter().enumerate() {
        let ast::GenericParam::TypeParam(p) = param else { continue };
        let Some(name) = p.name().map(|n| n.text().to_string()) else { continue };
        if used.contains(&name) {
            continue;
        }
        let (bounds, in_where) = bound_traits(f, &name, &type_params);
        extra.push((i, bounds, in_where));
    }
    if extra.is_empty() {
        return;
    }
    let spans: Vec<Option<Span>> = params.iter().map(span_of).collect();
    // Clippy leaves out a parameter that a private trait bounds, and reports the others. Which are private only the crate
    // knows, so each way that the parameters with traits may split is a candidate (a few ways; past them, all or none).
    let with_traits: Vec<usize> = (0..extra.len()).filter(|&k| !extra[k].1.is_empty()).collect();
    let splits: Vec<usize> = if with_traits.len() <= MOST_WITH_TRAITS { (0..1 << with_traits.len()).collect() } else { vec![0] };
    for split in splits {
        let hidden = |k: usize| with_traits.iter().position(|&w| w == k).is_some_and(|bit| split >> bit & 1 == 1);
        let (left, kept): (Vec<usize>, Vec<usize>) = (0..extra.len()).partition(|&k| hidden(k));
        if kept.is_empty() {
            continue;
        }
        let reported: Vec<usize> = kept.iter().map(|&k| extra[k].0).collect();
        let traits = kept.iter().flat_map(|&k| extra[k].1.iter().cloned()).collect();
        let hides = left.iter().map(|&k| extra[k].1.clone()).collect();
        let with_where_bound = kept.iter().any(|&k| extra[k].2);
        let Some(start) = report_start(&list, &params, &spans, &reported, with_where_bound) else { continue };
        let names: Vec<String> = reported
            .iter()
            .filter_map(|&i| if let ast::GenericParam::TypeParam(p) = &params[i] { p.name().map(|n| n.text().to_string()) } else { None })
            .collect();
        let message = if let [name] = names.as_slice() {
            format!("type parameter `{name}` goes unused in function definition")
        } else {
            format!("type parameters go unused in function definition: {}", names.join(", "))
        };
        out.push(Candidate {
            lint: Lint::ExtraUnusedTypeParameters,
            node: f.syntax().clone(),
            start,
            message,
            when: When::Always,
            via: via.clone(),
            traits,
            hides,
            asks: None,
            unbuilt: None,
            spare: true,
        });
    }
}

/// Where the parameters `names` of `f` are, as clippy takes them out: `None` where a where-clause bounds one of them.
pub(crate) fn places_of_unused(f: &ast::Fn, names: &[&str]) -> Option<Vec<TextRange>> {
    let list = f.generic_param_list()?;
    let params: Vec<ast::GenericParam> = list.generic_params().collect();
    let named = |p: &ast::GenericParam| matches!(p, ast::GenericParam::TypeParam(p) if p.name().is_some_and(|n| names.contains(&n.text())));
    let extra: Vec<usize> = (0..params.len()).filter(|&i| named(&params[i])).collect();
    let all: HashSet<String> = names.iter().map(|n| (*n).to_string()).collect();
    if extra.len() != names.len() || names.iter().any(|name| bound_traits(f, name, &all).1) {
        return None;
    }
    if extra.len() == params.len() {
        return Some(vec![list.syntax().text_range()]);
    }
    // As in [`report_start`].
    let mut end: Option<usize> = None;
    let place = |&i: &usize| {
        let this = span_of(&params[i])?;
        let (from, to) = match params.get(i + 1) {
            Some(next) if end != Some(i + 1) => (this.lo, span_of(next)?.lo),
            _ => {
                end = Some(i);
                (span_of(params.get(i.checked_sub(1)?)?)?.hi_with_bounds, this.hi_with_bounds)
            }
        };
        (from <= to).then(|| TextRange::new(from, to))
    };
    extra.iter().rev().map(place).collect()
}

/// Does a where-clause of `f` bound one of its parameters `names`?
pub(crate) fn is_bound_in_a_where(f: &ast::Fn, names: &[&str]) -> bool {
    let all: HashSet<String> = names.iter().map(|n| (*n).to_string()).collect();
    names.iter().any(|name| bound_traits(f, name, &all).1)
}

/// How many of a function's extra parameters with traits are split between reported and left out, each way a candidate.
const MOST_WITH_TRAITS: usize = 8;

/// Where clippy points for the extra parameters `extra`, by their place in the list `params`.
fn report_start(
    list: &ast::GenericParamList,
    params: &[ast::GenericParam],
    spans: &[Option<Span>],
    extra: &[usize],
    with_where_bound: bool,
) -> Option<TextSize> {
    let span = |i: usize| spans[i].as_ref();
    if with_where_bound {
        span(extra[0]).map(|s| s.lo)
    } else if params.len() == extra.len() {
        Some(list.syntax().text_range().start())
    } else {
        // One span for each, from the last: forward to the next parameter, unless that one is the end of a chain, and then
        // back to the end of the one before. The first of them is the one that clippy points at.
        let mut end: Option<usize> = None;
        let mut starts = Vec::new();
        for &i in extra.iter().rev() {
            if i + 1 < params.len() && end != Some(i + 1) {
                starts.extend(span(i).map(|s| s.lo));
            } else {
                end = Some(i);
                starts.extend(i.checked_sub(1).and_then(span).map(|s| s.hi_with_bounds));
            }
        }
        starts.into_iter().min()
    }
}

// --- box_collection, rc_buffer and rc_mutex ---

/// The collections whose `Box` is a finding, as clippy names them.
fn collection(name: &Name) -> Option<(&'static str, bool)> {
    Some(match which(name)? {
        Std::String => ("String", false),
        Std::HashMap => ("HashMap", true),
        Std::Vec => ("Vec", true),
        Std::HashSet => ("HashSet", true),
        Std::VecDeque => ("VecDeque", true),
        Std::LinkedList => ("LinkedList", true),
        Std::BTreeMap => ("BTreeMap", true),
        Std::BTreeSet => ("BTreeSet", true),
        Std::BinaryHeap => ("BinaryHeap", true),
        _ => return None,
    })
}

/// The types in the generic arguments of a path, of all its segments.
fn type_args(path: &ast::Path) -> Vec<ast::Type> {
    let mut out = Vec::new();
    for p in std::iter::successors(Some(path.clone()), ast::Path::qualifier).collect::<Vec<_>>().into_iter().rev() {
        let args = p.segment().and_then(|s| s.generic_arg_list());
        for arg in args.into_iter().flat_map(|l| l.generic_args()) {
            if let ast::GenericArg::TypeArg(t) = arg {
                out.extend(t.ty());
            }
        }
    }
    out
}

/// What the first type argument of a path is, to the lints that look at a type with another in it.
#[derive(PartialEq)]
enum Argument {
    /// A reference, whatever it is to.
    Reference,
    Std(Std),
    /// A path that is another crate's or is defined here, or a type that no lint looks into.
    Other,
    /// A path that may be any of std's.
    Unknown,
    None,
}

fn argument(path: &ast::Path) -> Argument {
    match type_args(path).first() {
        None => Argument::None,
        Some(ast::Type::RefType(_)) => Argument::Reference,
        Some(ast::Type::PathType(p)) => match p.path().map(|p| resolve(&p)) {
            Some(name @ Name::Foreign(_)) => which(&name).map_or(Argument::Other, Argument::Std),
            Some(Name::Here) => Argument::Other,
            _ => Argument::Unknown,
        },
        Some(_) => Argument::Other,
    }
}

/// Whether the other lints of clippy's pass over types, which each look at one outer type with a certain one in it, may
/// stop the walk at this path: `Vec<Box<T>>`, `Rc<Box<T>>`, `Option<Option<T>>`, `Rc<String>` and the like. What can't be
/// told stops it, and what is no type of std's (or one of its that no such lint looks at) doesn't.
fn stops_the_walk(name: &Name, path: &ast::Path) -> bool {
    match name {
        Name::Here => false,
        Name::Unknown => true,
        Name::Foreign(_) => {
            let arg = argument(path);
            let unknown = arg == Argument::Unknown;
            let pointer = matches!(arg, Argument::Reference | Argument::Std(Std::Box | Std::Rc | Std::Arc));
            let buffer = matches!(arg, Argument::Std(Std::String | Std::Vec | Std::CString | Std::OsString | Std::PathBuf));
            match which(name) {
                Some(Std::Option) => unknown || arg == Argument::Std(Std::Option),
                Some(Std::Box) => unknown || pointer,
                Some(Std::Rc) => unknown || pointer || buffer || arg == Argument::Std(Std::Mutex),
                Some(Std::Arc) => unknown || pointer || buffer,
                Some(Std::Vec) => unknown || arg == Argument::Std(Std::Box),
                Some(Std::LinkedList) => true,
                Some(Std::Cow) => unknown || buffer,
                // Another type of std's, which no such lint looks into.
                _ => false,
            }
        }
    }
}

/// What `rc_buffer` or `rc_mutex` says of `path`, a type that `name` names.
fn shared(name: &Name, path: &ast::Path) -> Option<(Lint, String)> {
    let rc = match which(name)? {
        Std::Rc => "Rc",
        Std::Arc => "Arc",
        _ => return None,
    };
    let Some(ast::Type::PathType(arg)) = type_args(path).into_iter().next() else { return None };
    let arg = arg.path()?;
    match which(&resolve(&arg))? {
        Std::Mutex if rc == "Rc" => Some((Lint::RcMutex, "usage of `Rc<Mutex<_>>`".into())),
        // What is in the `Vec` is in what clippy writes instead.
        Std::Vec if type_args(&arg).is_empty() => None,
        Std::OsString | Std::PathBuf | Std::String | Std::Vec => {
            Some((Lint::RcBuffer, format!("usage of `{rc}<T>` when `T` is a buffer type")))
        }
        _ => None,
    }
}

/// The `Box`es of collections in `ty`, and the `Rc`s and `Arc`s of what [`shared`] finds, by where each starts and what is said of it, as clippy's
/// walk of a type finds them.
fn pointers_in(ty: &ast::Type, found: &mut Vec<(Lint, TextSize, String)>) {
    match ty {
        ast::Type::PathType(p) => {
            let Some(path) = p.path() else { return };
            let name = resolve(&path);
            if which(&name) == Some(Std::Box) {
                let first = type_args(&path).into_iter().next();
                if let Some(ast::Type::PathType(arg)) = first
                    && let Some(arg_path) = arg.path()
                    && let Some((collection, generic)) = collection(&resolve(&arg_path))
                {
                    let content = if generic { format!("{collection}<..>") } else { collection.to_string() };
                    let message = format!("you seem to be trying to use `Box<{content}>`. Consider using just `{content}`");
                    found.push((Lint::BoxCollection, head_start(p.syntax()), message));
                }
                // The other lints of the pass may look at what is in it.
                return;
            }
            if let Some((lint, message)) = shared(&name, &path) {
                found.push((lint, head_start(p.syntax()), message));
                return;
            }
            if !stops_the_walk(&name, &path) {
                for arg in type_args(&path) {
                    pointers_in(&arg, found);
                }
            }
        }
        ast::Type::RefType(r) => {
            let Some(inner) = r.ty() else { return };
            // `&Box<T>` is `borrowed_box`'s, which stops the walk.
            let shared_box = r.mut_token().is_none()
                && matches!(&inner, ast::Type::PathType(p) if p.path().is_some_and(|p| {
                    p.qualifier().is_none() && p.segment().and_then(|s| s.name_ref()).is_some_and(|n| n.text() == "Box") && which(&resolve(&p)) == Some(Std::Box)
                }));
            if !shared_box {
                pointers_in(&inner, found);
            }
        }
        ast::Type::SliceType(t) => t.ty().iter().for_each(|t| pointers_in(t, found)),
        ast::Type::ArrayType(t) => t.ty().iter().for_each(|t| pointers_in(t, found)),
        ast::Type::PtrType(t) => t.ty().iter().for_each(|t| pointers_in(t, found)),
        ast::Type::ParenType(t) => t.ty().iter().for_each(|t| pointers_in(t, found)),
        ast::Type::TupleType(t) => t.fields().for_each(|t| pointers_in(&t, found)),
        _ => {}
    }
}

/// Whether a type may have a `Box`, an `Rc` or an `Arc` in it: a path with that name.
fn may_have_a_pointer(ty: &ast::Type) -> bool {
    any_ident(ty.syntax(), |name| matches!(name, "Arc" | "Box" | "Rc"))
}

/// One type of a signature, a field or a constant: `node` is what sets the level, `parameter` whether it is a parameter's.
fn position(ty: Option<ast::Type>, parameter: bool, node: &SyntaxNode, via: &Via, out: &mut Vec<Candidate>) {
    let Some(ty) = ty.filter(may_have_a_pointer) else { return };
    let mut found = Vec::new();
    pointers_in(&ty, &mut found);
    if found.is_empty() {
        return;
    }
    // A type that is too complex is a `type_complexity` finding, and clippy goes no further with it.
    let score = complexity::score(&ty, parameter);
    for (lint, start, message) in found {
        // A type that scores too much is looked at no further, in whatever place its pointer is.
        let when = When::ScoreAtMost(score);
        out.push(Candidate {
            lint,
            node: node.clone(),
            start,
            message,
            when,
            via: via.clone(),
            traits: Vec::new(),
            hides: Vec::new(),
            asks: None,
            unbuilt: None,
            spare: true,
        });
    }
}

/// The parameters and the result of a function.
fn signature(f: &ast::Fn, via: &Via, out: &mut Vec<Candidate>) {
    let node = f.syntax();
    if let Some(list) = f.param_list() {
        position(list.self_param().and_then(|p| p.ty()), true, node, via, out);
        for param in list.params() {
            position(param.ty(), true, node, via, out);
        }
    }
    position(f.ret_type().and_then(|r| r.ty()), false, node, via, out);
}

/// The fields of a struct, a union or a variant: a private one is not exported, whatever its type's item is.
fn fields(list: Option<ast::FieldList>, always_exported: bool, out: &mut Vec<Candidate>) {
    let via = |field_is_pub: bool| if always_exported || field_is_pub { Via::Item } else { Via::Never };
    match list {
        Some(ast::FieldList::RecordFieldList(l)) => {
            for field in l.fields() {
                position(field.ty(), false, field.syntax(), &via(is_pub(&field)), out);
            }
        }
        Some(ast::FieldList::TupleFieldList(l)) => {
            for field in l.fields() {
                position(field.ty(), false, field.syntax(), &via(is_pub(&field)), out);
            }
        }
        None => {}
    }
}

fn is_pub(item: &impl ast::HasVisibility) -> bool {
    matches!(item.visibility().map(|v| v.kind()), Some(ast::VisibilityKind::Pub))
}

fn types(item: &SyntaxNode, out: &mut Vec<Candidate>) {
    let in_list = item.parent().is_some_and(|p| matches!(p.kind(), SyntaxKind::ASSOC_ITEM_LIST | SyntaxKind::EXTERN_ITEM_LIST));
    match item.kind() {
        SyntaxKind::FN if !in_list => {
            if let Some(f) = ast::Fn::cast(item.clone()) {
                signature(&f, &Via::Item, out);
            }
        }
        SyntaxKind::CONST if !in_list => position(ast::Const::cast(item.clone()).and_then(|c| c.ty()), false, item, &Via::Item, out),
        SyntaxKind::STATIC if !in_list => position(ast::Static::cast(item.clone()).and_then(|c| c.ty()), false, item, &Via::Item, out),
        SyntaxKind::STRUCT => fields(ast::Struct::cast(item.clone()).and_then(|s| s.field_list()), false, out),
        SyntaxKind::UNION => {
            let list = ast::Union::cast(item.clone()).and_then(|u| u.record_field_list()).map(ast::FieldList::RecordFieldList);
            fields(list, false, out);
        }
        SyntaxKind::ENUM => {
            for variant in ast::Enum::cast(item.clone()).and_then(|e| e.variant_list()).into_iter().flat_map(|l| l.variants()) {
                fields(variant.field_list(), true, out);
            }
        }
        SyntaxKind::TRAIT => {
            let Some(t) = ast::Trait::cast(item.clone()) else { return };
            for assoc in t.assoc_item_list().into_iter().flat_map(|l| l.assoc_items()) {
                match assoc {
                    ast::AssocItem::Fn(f) => signature(&f, &Via::Item, out),
                    ast::AssocItem::Const(c) => position(c.ty(), false, c.syntax(), &Via::Item, out),
                    ast::AssocItem::TypeAlias(t) => position(t.ty(), false, t.syntax(), &Via::Item, out),
                    ast::AssocItem::MacroCall(_) => {}
                }
            }
        }
        SyntaxKind::IMPL => {
            let Some(imp) = ast::Impl::cast(item.clone()).filter(|i| i.trait_().is_none()) else { return };
            let of = type_path(imp.self_ty());
            for assoc in imp.assoc_item_list().into_iter().flat_map(|l| l.assoc_items()) {
                match assoc {
                    ast::AssocItem::Fn(f) => signature(&f, &Via::Method(of.clone()), out),
                    // Nothing exports an associated constant: clippy asks only whether the `impl` is a trait's.
                    ast::AssocItem::Const(c) => position(c.ty(), false, c.syntax(), &Via::Never, out),
                    ast::AssocItem::TypeAlias(_) | ast::AssocItem::MacroCall(_) => {}
                }
            }
        }
        _ => {}
    }
}
