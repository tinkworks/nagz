//! `use_self` of clippy's `nursery` group: the name of a type in an `impl` for it, or in its own definition, where `Self` says the same.
//!
//! Ported from clippy's `use_self.rs` (rust-clippy at `rust-1.100.0`), a late pass that compares types. Here a path is of the type when it has the name that the
//! head of the `impl` has, or leads to the same item of the file, and is given the same arguments. Where the arguments are left out, the code around the path
//! says the type: `self` that a pattern is for, or what the function returns. A type with a lifetime is never the same in a body to clippy,
//! which has no lifetimes there.

use super::definitions::{type_at, variant};
use super::idioms::{around, msrv_allows};
use super::options::facts::{Facts, facts};
use super::restrictions::is_built;
use super::scan::{any_ident, wanted};
use super::scope::import_of;
use super::trait_names::{Provider, provider_of};
use super::walk::nodes;
use super::{Name, Place, Sink, bare, resolve, segments};
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, HasGenericArgs, HasGenericParams, HasName};
use ra_ap_syntax::{NodeOrToken, SyntaxKind, SyntaxNode};
use std::cell::Cell;
use std::rc::Rc;

/// The lints of this module.
pub(super) const LINTS: &[Lint] = &[Lint::UseSelf];

const MESSAGE: &str = "unnecessary structure name repetition";

/// The version of Rust in which `Self::A` may be a variant.
const SINCE: u32 = 37;

/// The types that are in every scope.
const PRIMITIVES: &[&str] = &[
    "bool", "char", "f128", "f16", "f32", "f64", "i128", "i16", "i32", "i64", "i8", "isize", "str", "u128", "u16", "u32", "u64", "u8",
    "usize",
];

/// Functions of types whose definition isn't in the file, which return `Self` wherever they are.
const MAKERS: &[&str] = &["default", "from", "new", "with_capacity"];

/// The traits of the prelude that have no function with a parameter beside `self`, or few of them in an `impl`.
const OF_THE_PRELUDE: &[&str] = &["AsMut", "AsRef", "Clone", "Default", "DoubleEndedIterator", "Drop", "Iterator", "ToOwned", "ToString"];

/// The kinds of node that [`check`] is for.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    kind == SyntaxKind::SOURCE_FILE
}

/// Is the lint on?
fn is_on() -> bool {
    wanted(Lint::UseSelf)
}

/// Can there be a finding in `tree`, the arguments of a macro: is it in an `impl` for a type, and has it the name of that?
pub(super) fn may_find(tree: &SyntaxNode, outside: Option<&Place<'_>>) -> bool {
    if !is_on() {
        return false;
    }
    let Some(item) = outside.map_or(tree, |p| p.outermost()).ancestors().find(is_outer_item) else { return false };
    let Some(ast::Type::PathType(ty)) = ast::Impl::cast(item).and_then(|imp| imp.self_ty()) else { return false };
    let name = ty.path().and_then(|path| path.segment()).and_then(|segment| segment.name_ref());
    name.is_some_and(|name| any_ident(tree, |ident| bare(ident) == bare(name.text())))
}

/// Run the lint on the file `root`, or on a macro's arguments.
pub(super) fn check(root: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    use SyntaxKind as K;
    if !wants(root.kind()) || !is_on() {
        return;
    }
    if let Some(place) = outside {
        if let Some(owner) = place.outermost().ancestors().find(is_outer_item).and_then(|item| Owner::of(&item, config)) {
            within(root, &owner, config, outside, sink);
        }
        return;
    }
    for item in nodes(root, |kind| matches!(kind, K::ENUM | K::IMPL | K::STRUCT)) {
        if repeats_its_name(&item)
            && let Some(owner) = Owner::of(&item, config)
        {
            within(&item, &owner, config, None, sink);
        }
    }
}

/// Is the name of the type that `Self` is in `item` there more than once? Most have it in the head alone, and the green tree says so.
fn repeats_its_name(item: &SyntaxNode) -> bool {
    let name = match ast::Impl::cast(item.clone()) {
        Some(imp) => match imp.self_ty() {
            Some(ast::Type::PathType(ty)) => ty.path().and_then(|p| p.segment()).and_then(|s| s.name_ref()).map(|n| n.text().to_string()),
            _ => None,
        },
        None => ast::AnyHasName::cast(item.clone()).and_then(|n| n.name()).map(|n| n.text().to_string()),
    };
    let Some(name) = name else { return false };
    let seen = Cell::new(0);
    any_ident(item, |ident| {
        seen.set(seen.get() + u32::from(bare(ident) == bare(&name)));
        seen.get() > 1
    })
}

/// Is `node` an item that isn't one of an `impl` or of a trait? What `Self` is changes at each.
fn is_outer_item(node: &SyntaxNode) -> bool {
    ast::Item::can_cast(node.kind())
        && node.kind() != SyntaxKind::MACRO_CALL
        && node.parent().is_none_or(|p| p.kind() != SyntaxKind::ASSOC_ITEM_LIST)
}

/// The findings in `root`, which is the item of `owner` or the arguments of a macro's call in it.
fn within(root: &SyntaxNode, owner: &Owner, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    use SyntaxKind as K;
    for node in nodes(root, |kind| matches!(kind, K::IDENT_PAT | K::PATH)) {
        if !any_ident(&node, |name| bare(name) == owner.name()) {
            continue;
        }
        let at = match ast::Path::cast(node.clone()) {
            Some(path) => owner.part_of(&path, outside),
            None => owner.is_unit_pattern(&node, outside).then(|| node.clone()),
        };
        let Some(at) = at else { continue };
        // That of an item in a body is another `Self`.
        if around(&node, outside).iter().find(|n| is_outer_item(n)) != Some(&owner.item) {
            continue;
        }
        if msrv_allows(&node, outside, config, SINCE) && is_built(&node, config, outside) {
            sink(Lint::UseSelf, &node, at.text_range().start(), MESSAGE.into());
        }
    }
}

/// The type that `Self` is in an item.
struct Owner {
    item: SyntaxNode,
    /// The names of its path, as the head of the item has them.
    names: Vec<String>,
    /// What is between its `<` and `>`.
    args: Option<String>,
    /// Its definition, where the file has it.
    definition: Option<SyntaxNode>,
    facts: Rc<Facts>,
    /// Has it a lifetime, written or not?
    has_lifetimes: bool,
    /// Has it a parameter that isn't a lifetime?
    is_generic: bool,
    /// Is it one that no expression makes by its name: a primitive type, or an alias?
    has_no_constructor: bool,
    /// Is it known to be one of the crate's own?
    is_own: bool,
}

impl Owner {
    /// What `Self` is in `item`, if it is something that the lint is for.
    fn of(item: &SyntaxNode, config: &Config) -> Option<Owner> {
        let facts = facts(item, None);
        let Some(imp) = ast::Impl::cast(item.clone()) else {
            if !config.items.recursive_self_in_type_definitions || !matches!(item.kind(), SyntaxKind::ENUM | SyntaxKind::STRUCT) {
                return None;
            }
            let name = bare(ast::AnyHasName::cast(item.clone())?.name()?.text()).to_string();
            let params = params_of(item);
            let args = (!params.is_empty()).then(|| params.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>().join(","));
            return Some(Owner {
                item: item.clone(),
                names: vec![name],
                args,
                definition: Some(item.clone()),
                facts,
                has_lifetimes: params.iter().any(|(_, is_lifetime)| *is_lifetime),
                is_generic: params.iter().any(|(_, is_lifetime)| !is_lifetime),
                has_no_constructor: false,
                is_own: true,
            });
        };
        let ast::Type::PathType(ty) = imp.self_ty()? else { return None };
        let path = ty.path()?;
        let names = segments(&path)?;
        let last = names.last()?;
        let is_primitive = names.len() == 1 && PRIMITIVES.contains(&last.as_str());
        // `use std::str;` is a module with the name of the type.
        if last == "Self" || is_primitive && (facts.declares_type(last) || import_of(last, item).is_some()) {
            return None;
        }
        // `impl<T> A for T` has no type with a name.
        if params_of(item).iter().any(|(name, _)| bare(name) == names[0]) {
            return None;
        }
        // One that is in parentheses, `Fn(u8)`, is a trait.
        if path.segment()?.parenthesized_arg_list().is_some() {
            return None;
        }
        let args = args_of(&path);
        let definition = type_at(&names, item);
        let params = definition.as_ref().map_or_default(params_of);
        let is_alias = facts.defs.get(last).is_some_and(|all| all.iter().any(|n| n.kind() == SyntaxKind::TYPE_ALIAS));
        // To clippy the object type of a trait has a lifetime too.
        let says_one = args.as_ref().is_some_and(|args| {
            args.contains(['\'', '&']) || args.split(|c: char| !c.is_alphanumeric() && c != '_').any(|word| word == "dyn")
        });
        Some(Owner {
            item: item.clone(),
            is_generic: args.is_some() || params.iter().any(|(_, is_lifetime)| !is_lifetime),
            has_lifetimes: says_one || params.iter().any(|(_, is_lifetime)| *is_lifetime),
            has_no_constructor: is_primitive || is_alias,
            is_own: !is_primitive && (definition.is_some() || !matches!(resolve(&path), Name::Foreign(_))),
            names,
            args,
            definition,
            facts,
        })
    }

    /// The last name of the type.
    fn name(&self) -> &str {
        self.names.last().map_or("", String::as_str)
    }

    /// Do `names`, those of the path `path`, name the type, whatever its arguments?
    fn is_named(&self, names: &[String], path: &SyntaxNode, outside: Option<&Place<'_>>) -> bool {
        if names != self.names {
            // `crate::A` or `super::A`.
            return self.definition.is_some()
                && names.len() > 1
                && names.last() == self.names.last()
                && type_at(names, outside.map_or(path, |p| p.outermost())) == self.definition;
        }
        // An item or an import of a body may hide it, and for a macro's arguments the body is around the call.
        let first = &names[0];
        let around = around(path, outside);
        let mut blocks = around.iter().take_while(|n| **n != self.item).filter(|n| n.kind() == SyntaxKind::STMT_LIST);
        !blocks.any(|block| {
            block.children().any(|n| match n.kind() {
                SyntaxKind::USE => any_ident(&n, |name| bare(name) == first),
                kind if ast::Item::can_cast(kind) => {
                    ast::AnyHasName::cast(n).and_then(|n| n.name()).is_some_and(|name| bare(name.text()) == first)
                }
                _ => false,
            })
        })
    }

    /// The part of `path` that `Self` can be in the place of.
    fn part_of(&self, path: &ast::Path, outside: Option<&Place<'_>>) -> Option<SyntaxNode> {
        use SyntaxKind as K;
        let parent = path.syntax().parent()?;
        let is_type = parent.kind() == K::PATH_TYPE;
        if !is_type && !matches!(parent.kind(), K::PATH_EXPR | K::PATH_PAT | K::RECORD_EXPR | K::RECORD_PAT | K::TUPLE_STRUCT_PAT) {
            return None;
        }
        let all: Vec<ast::Path> = std::iter::successors(Some(path.clone()), ast::Path::qualifier).collect();
        // From the whole path to its first name: `a::A::f`, `a::A`, `a`.
        let (after, part) = all.iter().enumerate().find(|(_, part)| {
            let is_last = part.segment().and_then(|s| s.name_ref()).is_some_and(|n| bare(n.text()) == self.name());
            is_last && segments(part).is_some_and(|names| self.is_named(&names, path.syntax(), outside))
        })?;
        let of_a_value = || match after {
            0 => true,
            1 => self.is_variant(path, parent.kind()),
            _ => false,
        };
        let is_it = if !is_type && of_a_value() {
            // A constructor.
            !self.has_no_constructor && !self.has_lifetimes && self.is_a_value(path, &parent) && self.is_of_it(part, path, &parent, outside)
        } else {
            self.is_the_type(part, path, &parent, outside) && !self.is_left_to_the_trait(path.syntax())
        };
        is_it.then(|| part.syntax().clone())
    }

    /// Is `path`, one name longer than that of the type, a variant of it?
    fn is_variant(&self, path: &ast::Path, parent: SyntaxKind) -> bool {
        use SyntaxKind as K;
        if matches!(parent, K::RECORD_EXPR | K::RECORD_PAT | K::TUPLE_STRUCT_PAT) {
            return true;
        }
        let Some(name) = path.segment().and_then(|s| s.name_ref()) else { return false };
        let name = bare(name.text());
        match &self.definition {
            Some(of) => variant(of, name).is_some(),
            // `V4` may be one, and `MAX` is a constant.
            None => name.starts_with(char::is_uppercase) && (name.len() < 3 || name.contains(char::is_lowercase)),
        }
    }

    /// Is the constructor `path` in `parent` a value of the type, and not the function that makes one?
    fn is_a_value(&self, path: &ast::Path, parent: &SyntaxNode) -> bool {
        use SyntaxKind as K;
        let Some(expr) = ast::PathExpr::cast(parent.clone()) else { return true };
        let Some(place) = expr.syntax().parent() else { return false };
        if ast::CallExpr::cast(place.clone()).and_then(|call| call.expr()).is_some_and(|callee| callee.syntax() == expr.syntax()) {
            return true;
        }
        let Some(definition) = &self.definition else {
            // `a.map(A::B)` has the function, and so may a `let`. `Some(A::B)` hardly does.
            let call = place.parent().and_then(ast::CallExpr::cast).and_then(|call| call.expr());
            let is_wrapped = call.is_some_and(|callee| ["Err", "Ok", "Some"].iter().any(|name| callee.syntax().text() == *name));
            return is_wrapped || !matches!(place.kind(), K::ARG_LIST | K::ARRAY_EXPR | K::LET_STMT | K::RECORD_EXPR_FIELD | K::TUPLE_EXPR);
        };
        let name = path.segment().and_then(|s| s.name_ref());
        let of = name.and_then(|name| variant(definition, bare(name.text()))).unwrap_or_else(|| definition.clone());
        !of.children().any(|n| n.kind() == K::TUPLE_FIELD_LIST)
    }

    /// Is the type at `part`, the part of `path` that names it, this one, with what it is given?
    fn is_the_type(&self, part: &ast::Path, path: &ast::Path, parent: &SyntaxNode, outside: Option<&Place<'_>>) -> bool {
        let node = path.syntax();
        let above: Vec<SyntaxNode> = node.ancestors().skip(1).take_while(|n| *n != self.item).collect();
        if above.iter().any(|n| n.kind() == SyntaxKind::CONST_PARAM) || self.is_the_head(node) {
            return false;
        }
        let args = args_of(part);
        let in_a_body = outside.is_some() || above.iter().any(|n| ast::Expr::can_cast(n.kind()));
        if self.has_lifetimes {
            // The lifetimes of an `impl Trait` and of what an `async fn` gives are copies.
            let is_copied = above.iter().any(|n| {
                n.kind() == SyntaxKind::IMPL_TRAIT_TYPE && n.ancestors().any(|n| n.kind() == SyntaxKind::RET_TYPE)
                    || n.kind() == SyntaxKind::RET_TYPE
                        && n.parent().and_then(ast::Fn::cast).is_some_and(|function| function.async_token().is_some())
            });
            return !in_a_body
                && !is_copied
                && args.is_some()
                && args == self.args
                && !args.is_some_and(|args| leaves_a_lifetime_out(&args));
        }
        if !self.is_generic || args.is_some() || !in_a_body {
            return args == self.args;
        }
        // `G::new()`, which makes the type that is asked for.
        let call = parent.parent().and_then(ast::CallExpr::cast);
        let name = path.segment().and_then(|s| s.name_ref());
        let (Some(call), Some(name)) = (call, name) else { return false };
        let is_callee = call.expr().is_some_and(|callee| callee.syntax() == parent);
        part != path && is_callee && self.makes_one(bare(name.text())) && self.is_asked_for(call.syntax(), outside)
    }

    /// Does the function `name` of the type return `Self`?
    fn makes_one(&self, name: &str) -> bool {
        let impls = self.facts.impls.get(self.name()).map_or(&[][..], Vec::as_slice);
        // What each function of the name returns, and the type that its `impl` is for.
        let functions = impls.iter().flat_map(|imp| {
            let functions = imp.assoc_item_list().into_iter().flat_map(|l| l.assoc_items()).filter_map(|i| match i {
                ast::AssocItem::Fn(f) if f.name().is_some_and(|n| bare(n.text()) == name) => Some(f),
                _ => None,
            });
            functions.map(|f| (f, imp.self_ty()))
        });
        let mut functions = functions.peekable();
        if functions.peek().is_none() {
            return self.definition.is_none() && MAKERS.contains(&name);
        }
        functions.all(|(function, of)| {
            let ty = function.ret_type().and_then(|r| r.ty());
            function.async_token().is_none()
                && ty.zip(of).is_some_and(|(ty, of)| is_the_word_self(&ty) || ty.syntax().text() == of.syntax().text())
        })
    }

    /// Is the constructor at `part` of `path`, in `parent`, one of this type with what it is given?
    fn is_of_it(&self, part: &ast::Path, path: &ast::Path, parent: &SyntaxNode, outside: Option<&Place<'_>>) -> bool {
        if !self.is_generic {
            return true;
        }
        if let Some(args) = args_of(part).or_else(|| args_of(path)) {
            return Some(args) == self.args;
        }
        if ast::Pat::can_cast(parent.kind()) {
            return self.is_matched(parent, outside);
        }
        let call = parent.parent().filter(|p| ast::CallExpr::cast(p.clone()).and_then(|c| c.expr()).is_some_and(|e| e.syntax() == parent));
        self.is_asked_for(call.as_ref().unwrap_or(parent), outside)
    }

    /// Is `ty` `Self`, or the type as the head of the item has it?
    fn is(&self, ty: &ast::Type) -> bool {
        let path = match ty {
            ast::Type::PathType(ty) => ty.path(),
            ast::Type::ParenType(ty) => return ty.ty().is_some_and(|ty| self.is(&ty)),
            _ => None,
        };
        path.is_some_and(|path| {
            is_the_word_self(ty)
                || (segments(&path).as_ref() == Some(&self.names) && args_of(&path).is_some() && args_of(&path) == self.args)
        })
    }

    /// As [`Owner::is`], under any references.
    fn is_under_references(&self, ty: &ast::Type) -> bool {
        match ty {
            ast::Type::RefType(ty) => ty.ty().is_some_and(|ty| self.is_under_references(&ty)),
            ty => self.is(ty),
        }
    }

    /// Does the code around the expression `value` say that it is of this type: what the function returns, or the type of a `let`?
    fn is_asked_for(&self, value: &SyntaxNode, outside: Option<&Place<'_>>) -> bool {
        use SyntaxKind as K;
        if outside.is_some() {
            return false;
        }
        // The `Some`s and `Ok`s that are around it, the innermost first.
        let mut wrappers: Vec<&str> = Vec::new();
        let mut at = value.clone();
        loop {
            let Some(parent) = at.parent() else { return false };
            let ty = match parent.kind() {
                K::PAREN_EXPR | K::MATCH_ARM_LIST => None,
                K::MATCH_ARM if ast::MatchArm::cast(parent.clone()).and_then(|a| a.expr()).is_some_and(|e| *e.syntax() == at) => None,
                K::MATCH_EXPR if at.kind() == K::MATCH_ARM_LIST => None,
                K::IF_EXPR if ast::IfExpr::cast(parent.clone()).and_then(|i| i.condition()).is_none_or(|c| *c.syntax() != at) => None,
                K::STMT_LIST if ast::StmtList::cast(parent.clone()).and_then(|l| l.tail_expr()).is_some_and(|e| *e.syntax() == at) => None,
                K::BLOCK_EXPR
                    if ast::BlockExpr::cast(parent.clone())
                        .is_some_and(|b| matches!(b.modifier(), None | Some(ast::BlockModifier::Unsafe(_)))) =>
                {
                    None
                }
                K::ARG_LIST => {
                    let call = parent.parent().and_then(ast::CallExpr::cast);
                    let callee = call.as_ref().and_then(ast::CallExpr::expr).map(|e| e.syntax().text().to_string());
                    wrappers.push(match callee.as_deref() {
                        Some("Some") => "Option",
                        Some("Ok") => "Result",
                        _ => return false,
                    });
                    let Some(call) = call else { return false };
                    at = call.syntax().clone();
                    continue;
                }
                K::FN => ast::Fn::cast(parent.clone()).and_then(|f| f.ret_type()).and_then(|r| r.ty()),
                K::RETURN_EXPR => {
                    let stop = parent.ancestors().skip(1).find(|n| {
                        matches!(n.kind(), K::CLOSURE_EXPR | K::FN)
                            || ast::BlockExpr::cast(n.clone())
                                .is_some_and(|b| !matches!(b.modifier(), None | Some(ast::BlockModifier::Unsafe(_))))
                    });
                    let Some(ty) = stop.and_then(ast::Fn::cast).and_then(|f| f.ret_type()).and_then(|r| r.ty()) else { return false };
                    Some(ty)
                }
                K::CONST => {
                    let Some(ty) = ast::Const::cast(parent.clone()).and_then(|c| c.ty()) else { return false };
                    Some(ty)
                }
                K::LET_STMT => {
                    let Some(ty) = ast::LetStmt::cast(parent.clone()).and_then(|l| l.ty()) else { return false };
                    Some(ty)
                }
                _ => return false,
            };
            match ty {
                Some(ty) => {
                    return wrappers.iter().rev().try_fold(ty, |ty, wrapper| first_arg(&ty, wrapper)).is_some_and(|ty| self.is(&ty));
                }
                None if parent.kind() == K::FN => return false,
                None => at = parent,
            }
        }
    }

    /// Is what the pattern `pattern` is for of this type: `self`, or a parameter that is said to be?
    fn is_matched(&self, pattern: &SyntaxNode, outside: Option<&Place<'_>>) -> bool {
        use SyntaxKind as K;
        let mut at = pattern.clone();
        // Which value of a tuple it is for.
        let mut place = None;
        let value = loop {
            let Some(parent) = at.parent() else { return false };
            match parent.kind() {
                K::IDENT_PAT | K::OR_PAT | K::PAREN_PAT | K::REF_PAT => {}
                K::TUPLE_PAT if place.is_none() => {
                    let Some(tuple) = ast::TuplePat::cast(parent.clone()) else { return false };
                    if tuple.fields().any(|p| matches!(p, ast::Pat::RestPat(_))) {
                        return false;
                    }
                    place = tuple.fields().position(|p| *p.syntax() == at);
                }
                K::MATCH_ARM => {
                    let of = parent.parent().and_then(|list| list.parent()).and_then(ast::MatchExpr::cast);
                    break of.and_then(|m| m.expr());
                }
                K::LET_EXPR => break ast::LetExpr::cast(parent).and_then(|l| l.expr()),
                K::LET_STMT => break ast::LetStmt::cast(parent).and_then(|l| l.initializer()),
                K::PARAM => {
                    let ty = ast::Param::cast(parent).and_then(|p| p.ty());
                    return place.is_none() && ty.is_some_and(|ty| self.is_under_references(&ty));
                }
                _ => return false,
            }
            at = parent;
        };
        let value = match (value, place) {
            (Some(ast::Expr::TupleExpr(tuple)), Some(place)) => tuple.fields().nth(place),
            (value, None) => value,
            _ => None,
        };
        value.is_some_and(|value| self.is_value_of_it(value, pattern, outside))
    }

    /// Is `value` `self` or a parameter of this type, or a reference to one?
    fn is_value_of_it(&self, value: ast::Expr, at: &SyntaxNode, outside: Option<&Place<'_>>) -> bool {
        let path_start = value.syntax().text_range().start();
        let path = match value {
            ast::Expr::ParenExpr(e) => return e.expr().is_some_and(|e| self.is_value_of_it(e, at, outside)),
            ast::Expr::RefExpr(e) => return e.expr().is_some_and(|e| self.is_value_of_it(e, at, outside)),
            ast::Expr::PrefixExpr(e) if e.op_kind() == Some(ast::UnaryOp::Deref) => {
                return e.expr().is_some_and(|e| self.is_value_of_it(e, at, outside));
            }
            ast::Expr::PathExpr(e) => e.path(),
            _ => None,
        };
        let Some([name]) = path.and_then(|p| segments(&p)).and_then(|names| <[String; 1]>::try_from(names).ok()) else { return false };
        let Some(function) = around(at, outside).into_iter().find_map(ast::Fn::cast) else { return false };
        let Some(params) = function.param_list() else { return false };
        if name == "self" {
            return params.self_param().is_some_and(|param| param.ty().is_none_or(|ty| self.is_under_references(&ty)));
        }
        let binds = |node: &SyntaxNode| ast::IdentPat::cast(node.clone()).and_then(|p| p.name()).is_some_and(|n| bare(n.text()) == name);
        let param = params.params().find(|p| p.pat().is_some_and(|pattern| binds(pattern.syntax())));
        // Another binding of the name before it may be what is meant.
        let end = outside.map_or(path_start, |p| p.outermost().text_range().start());
        param.and_then(|p| p.ty()).is_some_and(|ty| self.is_under_references(&ty))
            && nodes(function.syntax(), |kind| kind == SyntaxKind::IDENT_PAT)
                .take_while(|n| n.text_range().start() < end)
                .filter(binds)
                .count()
                == 1
    }

    /// Is `node`, a path, the one in the head of the `impl` that says the type?
    fn is_the_head(&self, node: &SyntaxNode) -> bool {
        let ty = ast::Impl::cast(self.item.clone()).and_then(|imp| imp.self_ty());
        ty.is_some_and(|ty| node.parent().as_ref() == Some(ty.syntax()))
    }

    /// Is `node`, a path, in the head of a function whose trait names the type there too, or may do so? `Self` would say something else than the trait.
    fn is_left_to_the_trait(&self, node: &SyntaxNode) -> bool {
        use SyntaxKind as K;
        let Some(imp) = ast::Impl::cast(self.item.clone()).filter(|imp| imp.trait_().is_some()) else { return false };
        let part = node.ancestors().take_while(|n| n.kind() != K::FN).find(|n| matches!(n.kind(), K::PARAM | K::RET_TYPE | K::SELF_PARAM));
        let Some(part) = part else { return false };
        // That of a function's pointer or of an item in a body is in none of these.
        let function = part.ancestors().find_map(ast::Fn::cast).filter(|f| f.syntax().ancestors().nth(2).as_ref() == Some(&self.item));
        let Some(function) = function else { return false };
        if part.ancestors().take_while(|n| n != function.syntax()).any(|n| n.kind() == K::BLOCK_EXPR) {
            return false;
        }
        match provider_of(&imp) {
            // Those of std's that a crate can have for a type of std's name one of those in `fn eq(&self, other: &Rhs) -> bool` alone.
            Some(Provider::OfStd(_)) => self.names == ["bool"],
            Some(Provider::OfTheFile(of)) => {
                let name = function.name();
                let functions = of.assoc_item_list().into_iter().flat_map(|l| l.assoc_items()).filter_map(|i| match i {
                    ast::AssocItem::Fn(f) => Some(f),
                    _ => None,
                });
                let same = functions
                    .filter(|f| f.name().zip(name.as_ref()).is_some_and(|(a, b)| bare(a.text()) == bare(b.text())))
                    .find_map(|f| same_part(&function, &f, &part));
                same.is_none_or(|there| there.is_some_and(|there| any_ident(&there, |name| bare(name) == self.name())))
            }
            // A trait of another crate doesn't know the types of this one. One of the crate's own may.
            None => !(self.is_own && (is_foreign(&imp) || self.is_of_the_prelude(&imp))),
        }
    }

    /// Is the trait of `imp` one of [`OF_THE_PRELUDE`], as far as the file says?
    fn is_of_the_prelude(&self, imp: &ast::Impl) -> bool {
        let Some(ast::Type::PathType(of)) = imp.trait_() else { return false };
        let names = of.path().and_then(|path| segments(&path)).unwrap_or_default();
        matches!(names.as_slice(), [name] if OF_THE_PRELUDE.contains(&name.as_str()) && !self.facts.declares(name))
    }

    /// Is `node`, a pattern that looks like a binding, this type, a unit struct?
    fn is_unit_pattern(&self, node: &SyntaxNode, outside: Option<&Place<'_>>) -> bool {
        let Some(pattern) = ast::IdentPat::cast(node.clone()) else { return false };
        let is_name = pattern.ref_token().is_none() && pattern.mut_token().is_none() && pattern.pat().is_none();
        let is_unit = self.definition.as_ref().is_some_and(|d| {
            d.kind() == SyntaxKind::STRUCT
                && !d.children().any(|n| matches!(n.kind(), SyntaxKind::RECORD_FIELD_LIST | SyntaxKind::TUPLE_FIELD_LIST))
        });
        is_name
            && is_unit
            && self.names.len() == 1
            && !self.is_generic
            && !self.has_lifetimes
            && pattern.name().is_some_and(|n| self.is_named(&[bare(n.text()).to_string()], node, outside))
    }
}

/// Is the trait of `imp` known to be another crate's?
fn is_foreign(imp: &ast::Impl) -> bool {
    let Some(ast::Type::PathType(of)) = imp.trait_() else { return false };
    of.path().is_some_and(|path| matches!(resolve(&path), Name::Foreign(_)))
}

/// What `there`, the function of the trait, has in the place of `part`, a part of the head of `here`. None inside for one that it doesn't have, such as a `-> ()`
/// that it leaves out; none outside where that can't be told.
#[expect(clippy::option_option, reason = "what isn't known differs from what isn't there")]
fn same_part(here: &ast::Fn, there: &ast::Fn, part: &SyntaxNode) -> Option<Option<SyntaxNode>> {
    if part.kind() == SyntaxKind::RET_TYPE {
        return Some(there.ret_type().map(|r| r.syntax().clone()));
    }
    let all = |function: &ast::Fn| -> Option<Vec<SyntaxNode>> {
        let list = function.param_list()?;
        let own = list.self_param().map(|p| p.syntax().clone());
        Some(own.into_iter().chain(list.params().map(|p| p.syntax().clone())).collect())
    };
    let place = all(here)?.iter().position(|p| p == part)?;
    Some(Some(all(there)?.get(place)?.clone()))
}

/// The names of the parameters of the type `definition`, and which are lifetimes.
fn params_of(definition: &SyntaxNode) -> Vec<(String, bool)> {
    let list = ast::AnyHasGenericParams::cast(definition.clone()).and_then(|d| d.generic_param_list());
    let of = |param: ast::GenericParam| match param {
        ast::GenericParam::LifetimeParam(p) => Some((p.lifetime()?.text().to_string(), true)),
        ast::GenericParam::TypeParam(p) => Some((p.name()?.text().to_string(), false)),
        ast::GenericParam::ConstParam(p) => Some((p.name()?.text().to_string(), false)),
    };
    list.into_iter().flat_map(|l| l.generic_params()).filter_map(of).collect()
}

/// What the last name of `path` is given between `<` and `>`, without spaces but for those between two words.
fn args_of(path: &ast::Path) -> Option<String> {
    let list = path.segment()?.generic_arg_list()?;
    let mut out = String::new();
    let tokens = list.syntax().descendants_with_tokens().filter_map(NodeOrToken::into_token).filter(|t| !t.kind().is_trivia());
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    for token in tokens {
        let text = token.text();
        if text.starts_with(|c| is_word(c) || c == '\'') && out.ends_with(is_word) {
            out.push(' ');
        }
        out.push_str(text);
    }
    let out = out.trim_start_matches("::").strip_prefix('<')?.strip_suffix('>')?;
    Some(out.trim_end_matches(',').to_string()).filter(|out| !out.is_empty())
}

/// Do the arguments `args` have a lifetime without its name?
fn leaves_a_lifetime_out(args: &str) -> bool {
    args.contains("'_") || args.match_indices('&').any(|(at, _)| !args[at + 1..].starts_with('\''))
}

/// The first type that `ty`, an `Option` or a `Result` as `wrapper` says, is given.
fn first_arg(ty: &ast::Type, wrapper: &str) -> Option<ast::Type> {
    let ast::Type::PathType(ty) = ty else { return None };
    let segment = ty.path()?.segment()?;
    let name = segment.name_ref()?;
    let first = segment.generic_arg_list()?.generic_args().next()?;
    match first {
        ast::GenericArg::TypeArg(arg) if name.text() == wrapper => arg.ty(),
        _ => None,
    }
}

/// Is `ty` the word `Self`?
fn is_the_word_self(ty: &ast::Type) -> bool {
    ty.syntax().text() == "Self"
}

/// What the lint gets wrong, which [`Lint::gap`] says.
pub(crate) const GAP: &str = "the name of a type is compared, and not the type: a path by another name or an alias is missed, as is a constructor of a \
     generic type whose arguments are left out, unless the code around it says that it is the same (a pattern for `self`, or what the function returns). What the head of \
     a function has in an `impl` of a trait that the file doesn't show is left alone, as the trait may name the type too, unless the trait is another crate's. A lifetime that \
     the head of an `impl` leaves out of a type of another file isn't seen, where clippy says less. Nothing is said in what a macro writes, and \
     code under a `cfg` that isn't known to be on here is left alone";

#[cfg(test)]
mod tests {
    use super::super::tests::{places, places_with};
    use super::{args_of, leaves_a_lifetime_out};
    use crate::{Config, Lint};
    use ra_ap_syntax::{AstNode, Edition, SourceFile, ast};

    const NONE: [u32; 0] = [];

    /// The columns of the findings in `text`, a file of one line.
    fn columns(text: &str) -> Vec<u32> {
        places(Lint::UseSelf, text).into_iter().map(|(_, column)| column).collect()
    }

    /// Those in the body of an `impl` for `struct A(u8);`, from its start.
    fn inside(body: &str) -> Vec<u32> {
        let before = "struct A(u8); impl A { ";
        columns(&format!("{before}{body} }}")).into_iter().map(|c| c - u32::try_from(before.len()).expect("short")).collect()
    }

    #[test]
    fn a_type_by_its_own_name_is_found() {
        assert_eq!(inside("fn f(a: &A) -> Option<A> { Some(A(1)) }"), [10, 23, 33]);
        assert_eq!(inside("fn f() { let A(a) = A::g(); let b: A = a as A; }"), [14, 21, 36, 45]);
        assert_eq!(inside("fn f(a: &Self) -> B { Self(1) }"), NONE);
    }

    #[test]
    fn a_constructor_that_is_a_function_is_no_value_of_the_type() {
        assert_eq!(inside("fn f() { a.map(A); let g = A; a.map(A::g); }"), [37]);
        // Of one in another file, `V` may be either.
        let of = |body: &str| columns(&format!("impl A {{ fn f() {{ {body} }} }}"));
        assert_eq!(of("a.map(A::V4)"), NONE);
        assert_eq!(of("a.map(A::MAX)"), [25]);
        assert_eq!(of("a == A::Var"), [24]);
        assert_eq!(of("Some(A::Var)"), [24]);
    }

    #[test]
    fn another_item_has_another_self() {
        assert_eq!(inside("fn f() { fn g(a: A) {} struct B(A); const C: A = D; }"), NONE);
        assert_eq!(inside("fn f() { struct A; let a = A; }"), NONE);
        assert_eq!(inside("fn f() { use b::A; A::g(); }"), NONE);
        // So it is in a macro's arguments, for what is in the body around the call.
        assert_eq!(inside("fn f() { use b::A; let _ = vec![A::g()]; }"), NONE);
        assert_eq!(inside("fn f() { struct A; let _ = vec![vec![A]]; }"), NONE);
        assert_eq!(inside("fn f() { { use b::A; } let _ = vec![A::g()]; }"), [37]);
        assert_eq!(columns("struct A; impl A { fn f() { use b::A; matches!(a, A); } }"), NONE);
        assert_eq!(columns("trait T { fn f(a: A); } struct A; fn g(a: A) {}"), NONE);
    }

    #[test]
    fn a_macro_s_arguments_are_in_the_body() {
        assert_eq!(inside("fn f() { vec![A(1)]; matches!(a, A(_)); b!(A(1)); }"), [15, 34]);
    }

    #[test]
    fn a_type_by_another_path_is_the_same_where_the_file_says_so() {
        let text = "mod m { pub struct A; impl super::A { fn f(a: A, b: super::A) {} } } struct A;";
        assert_eq!(columns(text), [53]);
        assert_eq!(columns("mod m { pub struct A; } impl m::A { fn f(a: m::A, b: self::m::A, c: A) {} }"), [45, 54]);
        let text = "mod m { pub struct A; impl A { fn f() { vec![super::m::A::g(), super::A::g(), self::A::g()]; } } } struct A;";
        assert_eq!(columns(text), [46, 79]);
    }

    #[test]
    fn a_trait_of_the_file_says_what_is_left_to_it() {
        let of = |head: &str, trait_head: &str| {
            let (a, b) = (format!("struct A; trait T {{ {trait_head}; }} "), format!("impl T for A {{ {head} {{}} }}"));
            columns(&format!("{a}{b}")).len()
        };
        assert_eq!(of("fn f(a: A) -> A", "fn f(a: Self) -> Self"), 2);
        assert_eq!(of("fn f(a: A) -> A", "fn f(a: A) -> Self"), 1);
        assert_eq!(of("fn f(a: A) -> A", "fn f(a: Self) -> Option<A>"), 1);
        assert_eq!(of("fn f(a: A)", "fn g(a: Self)"), 0);
    }

    #[test]
    fn a_trait_that_the_file_does_not_show_may_name_the_type() {
        let of = |of: &str| columns(&format!("struct A; impl {of} for A {{ fn f(a: A) {{ A }} }}")).len();
        // What is in the body is found all the same.
        assert_eq!(of("T"), 1);
        assert_eq!(of("crate::T"), 1);
        assert_eq!(of("serde::T"), 2);
        assert_eq!(of("std::ops::Add"), 2);
        assert_eq!(of("Clone"), 2);
    }

    #[test]
    fn what_a_generic_type_is_given_is_compared() {
        let of = |body: &str| columns(&format!("struct G<T>(T); impl<T> G<T> {{ {body} }}")).len();
        assert_eq!(of("fn f(a: G<T>, b: G< T, >, c: G<u8>, d: G<Option<T>>) {}"), 2);
        assert_eq!(of("fn f() -> Self { G(1) }"), 1);
        assert_eq!(of("fn f() -> Option<Self> { if a { return None; } Some(unsafe { G(1) }) }"), 1);
        assert_eq!(of("fn f() -> Result<u8, Self> { Ok(G(1)) }"), 0);
        assert_eq!(of("fn f() -> Self { let a = || { return G(1); }; G(2) }"), 1);
        assert_eq!(of("fn f() -> G<u8> { G(1) }"), 0);
        assert_eq!(of("fn f(&self) { let G(a) = self; let G(a) = b; }"), 1);
        assert_eq!(of("fn f(self: Rc<Self>) { let G(a) = *self; }"), 0);
        assert_eq!(of("fn f(o: &Self) { let G(a) = o; let o = 1; let G(a) = o; }"), 1);
        assert_eq!(of("fn f() -> Self { G::new() } fn new() -> Self { a }"), 1);
        assert_eq!(of("fn f() -> Self { G::new() } fn new() -> Option<Self> { a }"), 0);
    }

    #[test]
    fn a_lifetime_is_compared_outside_of_bodies() {
        let of = |body: &str| columns(&format!("struct L<'a>(&'a u8); impl<'a> L<'a> {{ {body} }}")).len();
        assert_eq!(of("fn f(a: L<'a>, b: L<'_>, c: L<'static>, d: L) {}"), 1);
        assert_eq!(of("fn f() { let a: L<'a> = L(&1); }"), 0);
        assert_eq!(of("fn f() -> impl Iterator<Item = L<'a>> {}"), 0);
        assert_eq!(of("async fn f(a: L<'a>) -> L<'a> {}"), 1);
        assert_eq!(columns("impl T for Vec<&u8> { type A = Vec<&u8>; }"), NONE);
    }

    #[test]
    fn a_definition_names_itself_where_the_option_is_on() {
        let text = "struct A<T> { a: Box<A<T>>, b: Box<A<u8>> } enum B { C(Box<B>) } union D { a: D }";
        assert_eq!(columns(text), [22, 60]);
        let mut config = Config::default();
        config.apply_clippy_toml("recursive-self-in-type-definitions = false").expect("a valid file");
        assert_eq!(places_with(Lint::UseSelf, text, config), []);
    }

    #[test]
    fn no_name_is_taken_for_a_type_that_it_is_not() {
        assert_eq!(columns("impl<T> A for T { type B = T; }"), NONE);
        assert_eq!(columns("use std::str; impl A for str { fn f() { str::from_utf8(b); } }"), NONE);
        assert_eq!(columns("impl A for str { fn f() { str::from_utf8(b); } }"), [27]);
        assert_eq!(columns("type A = B; impl A { const C: A = A { a: 1 }; }"), [31]);
        assert_eq!(columns("impl A { fn f() { use a::{A, B}; } #[cfg(a)] fn g(a: A) {} }"), NONE);
    }

    #[test]
    fn the_msrv_has_variants_of_self() {
        let of = |msrv: &str| inside(&format!("#[clippy::msrv = \"{msrv}\"] fn f(a: A) {{}}")).len();
        assert_eq!((of("1.36"), of("1.37")), (0, 1));
    }

    #[test]
    fn arguments_are_compared_without_their_spaces() {
        let args = |ty: &str| {
            let root = SourceFile::parse(&format!("type A = {ty};"), Edition::Edition2024).tree();
            args_of(&root.syntax().descendants().find_map(ast::Path::cast).expect("a path"))
        };
        assert_eq!(args("B").as_deref(), None);
        assert_eq!(args("B<>").as_deref(), None);
        assert_eq!(args("B< 'a , dyn  C, >").as_deref(), Some("'a,dyn C"));
        assert_eq!(args("B::<C<D>>").as_deref(), Some("C<D>"));
        assert!(leaves_a_lifetime_out("'_") && leaves_a_lifetime_out("&u8") && !leaves_a_lifetime_out("&'a u8,'a"));
    }
}
