//! `assertions_on_result_states` of clippy's `restriction` group: `assert!(a.is_ok())`, which doesn't say the error as `a.unwrap()` does.
//!
//! Ported from the file of its name in clippy (rust-clippy at `rust-1.100.0`), a late pass. It needs both types of the `Result`: what would be said has to
//! have a `Debug`, and one that isn't `Copy` can't be used after. They are read where they are written: of a parameter, a `let`, a field or a function.

use super::arguments::{self, OwnMacros};
use super::binders::{binder, end_of, one_name};
use super::constructs::is_checked;
use super::handling::{Use, names_of};
use super::idioms::peel_parens;
use super::options::ty::{Cx, Ty, path_names};
use super::scan::wanted;
use super::{Name, Place, bare, resolve};
use crate::work::{counted, step};
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, HasArgList, HasGenericArgs, HasGenericParams, HasName};
use ra_ap_syntax::{NodeOrToken, SyntaxKind, SyntaxNode, SyntaxToken};

/// How many functions, variables and aliases one type is followed through.
const DEEPEST: usize = 8;

/// What the finding on the macro call `call` says, of `name` with the arguments `tree`, if it has one. Clippy asks for the outermost macro: one in the
/// arguments of another is left alone.
pub(super) fn check(
    call: &SyntaxNode,
    name: &SyntaxToken,
    tree: &SyntaxNode,
    config: &Config,
    own: &OwnMacros<'_>,
    outside: Option<&Place<'_>>,
) -> Option<&'static str> {
    if outside.is_some() || bare(name.text()) != "assert" || !wanted(Lint::AssertionsOnResultStates) {
        return None;
    }
    // Off the tokens first: most assertions ask something else.
    let state = counted(tree.children_with_tokens()).filter_map(NodeOrToken::into_token).filter(|t| t.kind() == SyntaxKind::IDENT).last();
    let nested = || super::any_token(tree, |_, text| matches!(bare(text), "is_ok" | "is_err"));
    if !state.is_some_and(|t| matches!(bare(t.text()), "is_ok" | "is_err")) && !nested() {
        return None;
    }
    if !arguments::is_std(&ast::MacroCall::cast(call.clone())?, own) || own.is_like_std("assert", call) {
        return None;
    }
    let (all, _) = arguments::given(tree, own.year)?;
    let mut given = all.arg_list()?.args();
    let (asked, None) = (peel_parens(given.next()?)?, given.next()) else { return None };
    let ast::Expr::MethodCallExpr(asked) = asked else { return None };
    if asked.arg_list()?.args().next().is_some() {
        return None;
    }
    let method = asked.name_ref()?;
    let is_ok = match bare(method.text()) {
        "is_ok" => true,
        "is_err" => false,
        _ => return None,
    };
    let of = peel_parens(asked.receiver()?)?;
    let place = Place { call, outside: None, format: Some(1), depth: 0 };
    let types = Types { own, place: &place };
    let found = types.of_value(&of, DEEPEST)?;
    let said = if is_ok { found.err } else { found.ok };
    if !said.is_shown {
        return None;
    }
    let is_copied = found.ok.is_copied && found.err.is_copied;
    if !is_copied && (found.is_lent || one_name(&of).is_some_and(|name| types.is_used_after(&name, &of))) {
        return None;
    }
    is_checked(call, config, None).then_some(if is_ok {
        "called `assert!` with `Result::is_ok`"
    } else {
        "called `assert!` with `Result::is_err`"
    })
}

/// One of the two types of a `Result`, as far as it is known.
#[derive(Clone, Copy, Default, Debug)]
struct Side {
    /// Has it a `Debug`, and is it neither `()` nor `!`?
    is_shown: bool,
    is_copied: bool,
}

impl Side {
    /// One that has a `Debug` and isn't `Copy`, as the errors of std's.
    const SHOWN: Side = Side { is_shown: true, is_copied: false };
    /// A number.
    const NUMBER: Side = Side { is_shown: true, is_copied: true };
}

/// What a `Result` is of, and whether it is behind a reference.
#[derive(Clone, Copy, Debug)]
struct Sides {
    ok: Side,
    err: Side,
    is_lent: bool,
}

struct Types<'a> {
    own: &'a OwnMacros<'a>,
    place: &'a Place<'a>,
}

impl<'a> Types<'a> {
    /// The place `at`, which is in the arguments or in the file.
    fn cx(&self, at: &SyntaxNode) -> Cx<'a> {
        let in_file = at.ancestors().last() == self.place.call.ancestors().last();
        Cx::new(at, if in_file { None } else { Some(self.place) }).exact(self.own)
    }

    fn of_value(&self, e: &ast::Expr, depth: usize) -> Option<Sides> {
        let depth = depth.checked_sub(1)?;
        step(1);
        let cx = || self.cx(e.syntax());
        match e {
            ast::Expr::ParenExpr(p) => self.of_value(&p.expr()?, depth),
            ast::Expr::RefExpr(r) if r.raw_token().is_none() => Some(Sides { is_lent: true, ..self.of_value(&r.expr()?, depth)? }),
            ast::Expr::PrefixExpr(p) if p.op_kind() == Some(ast::UnaryOp::Deref) => {
                let of = self.of_value(&p.expr()?, depth)?;
                of.is_lent.then_some(Sides { is_lent: false, ..of })
            }
            ast::Expr::PathExpr(_) => {
                let in_file = e.syntax().ancestors().last() == self.place.call.ancestors().last();
                let pat = binder(&one_name(e)?, e.syntax(), if in_file { None } else { Some(self.place) })?;
                if pat.pat().is_some() || pat.ref_token().is_some() {
                    return None;
                }
                let holder = pat.syntax().parent()?;
                if let Some(param) = ast::Param::cast(holder.clone()) {
                    return self.of_type(&param.ty()?, depth);
                }
                let stmt = ast::LetStmt::cast(holder)?;
                match stmt.ty() {
                    Some(ty) => self.of_type(&ty, depth),
                    None => self.of_value(&stmt.initializer()?, depth),
                }
            }
            ast::Expr::FieldExpr(f) => {
                let Ty::Adt(adt) = cx().expr(&f.expr()?).peeled() else { return None };
                let name = f.name_ref()?;
                let cx = cx();
                let item = ast::Struct::cast(cx.facts.adt(&adt)?.clone())?;
                let ty = match item.field_list()? {
                    ast::FieldList::RecordFieldList(l) => {
                        let is_it = |f: &ast::RecordField| f.name().is_some_and(|n| bare(n.text()) == bare(name.text()));
                        l.fields().find(is_it)?.ty()?
                    }
                    ast::FieldList::TupleFieldList(l) => l.fields().nth(name.text().parse().ok()?)?.ty()?,
                };
                self.of_type(&ty, depth)
            }
            ast::Expr::AwaitExpr(a) => {
                let ast::Expr::CallExpr(call) = peel_parens(a.expr()?)? else { return None };
                self.of_functions(&self.called(&call)?, true, depth)
            }
            ast::Expr::CallExpr(call) => {
                if let Some(functions) = self.called(call) {
                    return self.of_functions(&functions, false, depth);
                }
                // The error of an `Ok(a)`, an `Err(a)` or a closure's body is the caller's, and needs no `Debug`.
                let ast::Expr::PathExpr(callee) = peel_parens(call.expr()?)? else { return None };
                if path_names(&callee.path()?)?.last().is_none_or(|name| matches!(name.as_str(), "Ok" | "Err")) {
                    return None;
                }
                // What is left that is known is std's own, and each error of std's has a `Debug`.
                match cx().expr(e) {
                    Ty::Result(ok) => Some(Sides { ok: of_std(&ok), err: Side::SHOWN, is_lent: false }),
                    _ => None,
                }
            }
            ast::Expr::MethodCallExpr(m) => {
                let on = cx().expr(&m.receiver()?).peeled();
                let name = m.name_ref()?;
                match on {
                    Ty::Adt(adt) => self.of_functions(&cx().methods_of(&adt, bare(name.text())), false, depth),
                    Ty::Str | Ty::String if name.text() == "parse" => {
                        let ast::GenericArg::TypeArg(to) = m.generic_arg_list()?.generic_args().next()? else { return None };
                        let to = self.cx(m.syntax()).ty(&to.ty()?);
                        matches!(to, Ty::Prim | Ty::Int(_) | Ty::Float).then_some(Sides {
                            ok: Side::NUMBER,
                            err: Side::SHOWN,
                            is_lent: false,
                        })
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// The functions of the file that `call` may be of.
    fn called(&self, call: &ast::CallExpr) -> Option<Vec<ast::Fn>> {
        let ast::Expr::PathExpr(callee) = peel_parens(call.expr()?)? else { return None };
        let path = callee.path()?;
        let names = path_names(&path)?;
        let cx = self.cx(callee.syntax());
        let found = match names.as_slice() {
            [name] => cx.functions(name, callee.syntax()),
            [first, name] if first == "self" => cx.functions(name, callee.syntax()),
            [_, name] => match cx.named(&path.qualifier()?)? {
                Ty::Adt(adt) => cx.methods_of(&adt, name),
                _ => return None,
            },
            _ => return None,
        };
        (!found.is_empty()).then_some(found)
    }

    /// What one of `functions` returns, if there is no other.
    fn of_functions(&self, functions: &[ast::Fn], is_awaited: bool, depth: usize) -> Option<Sides> {
        let [one] = functions else { return None };
        if one.async_token().is_some() != is_awaited {
            return None;
        }
        self.of_type(&one.ret_type()?.ty()?, depth)
    }

    /// The two types of `ty`, if it is a `Result`.
    fn of_type(&self, ty: &ast::Type, depth: usize) -> Option<Sides> {
        let depth = depth.checked_sub(1)?;
        step(1);
        let path = match ty {
            ast::Type::ParenType(p) => return self.of_type(&p.ty()?, depth),
            ast::Type::RefType(r) => return Some(Sides { is_lent: true, ..self.of_type(&r.ty()?, depth)? }),
            ast::Type::PathType(p) => p.path()?,
            _ => return None,
        };
        let names = path_names(&path)?;
        let name = names.last()?;
        let given: Vec<ast::Type> = arguments_of(&path);
        let side = |i: usize| given.get(i).map_or_default(|t| self.side(t, depth));
        let foreign = match resolve(&path) {
            Name::Foreign(path) => Some(path),
            _ => None,
        };
        if let Some(foreign) = &foreign {
            let foreign: Vec<&str> = foreign.iter().map(String::as_str).collect();
            return match foreign.as_slice() {
                ["std" | "core", "result", "Result"] => Some(Sides { ok: side(0), err: side(1), is_lent: false }),
                ["std", "io", "Result"] => Some(Sides { ok: side(0), err: Side::SHOWN, is_lent: false }),
                ["std" | "core" | "alloc", "fmt", "Result"] => {
                    Some(Sides { ok: Side { is_shown: false, is_copied: true }, err: Side::NUMBER, is_lent: false })
                }
                // An alias as they are written, with an error that has to have a `Debug`.
                ["anyhow" | "eyre" | "color_eyre", "Result"] if given.len() == 1 => {
                    Some(Sides { ok: side(0), err: Side::SHOWN, is_lent: false })
                }
                _ => None,
            };
        }
        let cx = self.cx(ty.syntax());
        match cx.facts.defs.get(name).map(Vec::as_slice) {
            Some([one]) if names.len() == 1 => {
                let alias = ast::TypeAlias::cast(one.clone())?;
                let of = alias.ty()?;
                let parameters: Vec<String> = alias
                    .generic_param_list()
                    .into_iter()
                    .flat_map(|l| l.type_or_const_params())
                    .filter_map(|p| match p {
                        ast::TypeOrConstParam::Type(t) => Some(bare(t.name()?.text()).to_string()),
                        ast::TypeOrConstParam::Const(_) => None,
                    })
                    .collect();
                let ast::Type::PathType(target) = &of else { return None };
                let target = target.path()?;
                // What the alias hands on is what is given to it.
                let handed = |i: usize| {
                    let ast::Type::PathType(p) = arguments_of(&target).into_iter().nth(i)? else { return None };
                    let [name] = <[String; 1]>::try_from(path_names(&p.path()?)?).ok()?;
                    let at = parameters.iter().position(|p| *p == name)?;
                    Some(side(at))
                };
                let found = self.of_type(&of, depth)?;
                Some(Sides { ok: handed(0).unwrap_or(found.ok), err: handed(1).unwrap_or(found.err), is_lent: false })
            }
            None if names.len() == 1 && name == "Result" && given.len() == 2 && !cx.facts.foreign.contains(name) => {
                Some(Sides { ok: side(0), err: side(1), is_lent: false })
            }
            _ => None,
        }
    }

    /// What is known of the type `ty`: nothing is no `Debug`.
    fn side(&self, ty: &ast::Type, depth: usize) -> Side {
        let Some(depth) = depth.checked_sub(1) else { return Side::default() };
        step(1);
        let all = |types: Vec<ast::Type>| {
            let sides: Vec<Side> = types.iter().map(|t| self.side(t, depth)).collect();
            Side { is_shown: sides.iter().all(|s| s.is_shown), is_copied: sides.iter().all(|s| s.is_copied) }
        };
        match ty {
            ast::Type::ParenType(p) => p.ty().map_or_default(|t| self.side(&t, depth)),
            // `()` has a `Debug`, and is left out where it is a whole side.
            ast::Type::TupleType(t) if t.fields().next().is_none() => Side { is_shown: false, is_copied: true },
            ast::Type::TupleType(t) => all(t.fields().collect()),
            ast::Type::RefType(r) => {
                let of = r.ty().map_or_default(|t| if is_unit(&t) { Side::NUMBER } else { self.side(&t, depth) });
                Side { is_shown: of.is_shown, is_copied: r.mut_token().is_none() }
            }
            ast::Type::ArrayType(a) => all(a.ty().into_iter().collect()),
            ast::Type::SliceType(s) => Side { is_copied: false, ..all(s.ty().into_iter().collect()) },
            ast::Type::DynTraitType(d) => {
                let bounds = d.type_bound_list().into_iter().flat_map(|l| l.bounds()).filter_map(|b| match b.ty()? {
                    ast::Type::PathType(p) => p.path(),
                    _ => None,
                });
                let is_shown = |p: ast::Path| match resolve(&p) {
                    Name::Foreign(path) => matches!(
                        path.iter().map(String::as_str).collect::<Vec<_>>().as_slice(),
                        ["std" | "core", "error", "Error"] | ["std" | "core", "fmt", "Debug"]
                    ),
                    _ => false,
                };
                Side { is_shown: bounds.into_iter().any(is_shown), is_copied: false }
            }
            ast::Type::PathType(p) => p.path().map_or_default(|p| self.of_path(ty, &p, depth)),
            _ => Side::default(),
        }
    }

    fn of_path(&self, ty: &ast::Type, path: &ast::Path, depth: usize) -> Side {
        let given = arguments_of(path);
        let of_all = || given.iter().map(|t| if is_unit(t) { Side::NUMBER } else { self.side(t, depth) }).collect::<Vec<_>>();
        let of_given = |count: usize| {
            let sides = of_all();
            sides.len() == count && sides.iter().all(|s| s.is_shown)
        };
        let cx = self.cx(ty.syntax());
        match cx.ty(ty) {
            Ty::Prim | Ty::Int(_) | Ty::Float | Ty::NonZero => Side::NUMBER,
            Ty::Str
            | Ty::String
            | Ty::DirEntry
            | Ty::OpenOptions
            | Ty::File
            | Ty::FileType
            | Ty::Metadata
            | Ty::Permissions
            | Ty::Path
            | Ty::PathBuf => Side::SHOWN,
            Ty::Option(_) => Side { is_shown: of_given(1), is_copied: of_all().iter().all(|s| s.is_copied) },
            Ty::Vec(_) | Ty::Bag(_) | Ty::Owner(..)
                if !matches!(cx.ty(ty), Ty::Owner(_, super::options::ty::Pointer::Cow | super::options::ty::Pointer::Guard)) =>
            {
                Side { is_shown: of_given(1), is_copied: false }
            }
            Ty::Keyed(..) => Side { is_shown: of_given(1) || of_given(2), is_copied: false },
            Ty::Adt(name) => Side { is_shown: cx.has_a_trait(&name, "Debug") == Some(true), is_copied: cx.is_a_copy(&name) == Some(true) },
            _ => match resolve(path) {
                Name::Foreign(path) if super::trait_names::is_an_error_of_std(&path) => Side::SHOWN,
                _ => Side::default(),
            },
        }
    }

    /// Is the variable `name` used after the call, which `at` is in the arguments of, or may the call run again?
    fn is_used_after(&self, name: &str, at: &ast::Expr) -> bool {
        use SyntaxKind as K;
        let Some(pat) = binder(name, at.syntax(), Some(self.place)) else { return true };
        let call = self.place.call;
        let Some(holder) = pat.syntax().parent() else { return true };
        let block = match holder.kind() {
            K::LET_STMT => holder.parent(),
            // One of a closure runs as often as that does.
            K::PARAM => holder
                .parent()
                .and_then(|l| l.parent())
                .filter(|f| f.kind() == K::FN)
                .and_then(|f| ast::Fn::cast(f)?.body()?.stmt_list())
                .map(|l| l.syntax().clone()),
            _ => None,
        };
        let Some(block) = block.filter(|b| b.kind() == K::STMT_LIST) else { return true };
        let repeats = |n: &SyntaxNode| match n.kind() {
            K::CLOSURE_EXPR | K::FOR_EXPR | K::LOOP_EXPR | K::WHILE_EXPR => true,
            K::BLOCK_EXPR => ast::BlockExpr::cast(n.clone()).is_some_and(|b| b.async_token().is_some()),
            _ => false,
        };
        if counted(call.ancestors()).take_while(|n| *n != block).any(|n| repeats(&n)) {
            return true;
        }
        let from = call.text_range().end();
        let to = end_of(name, &block, from, false);
        let names = names_of(call, false);
        names.from(name, from).take_while(|(at, _)| *at < to).any(|(_, used)| matches!(used, Use::Read | Use::Write | Use::Token))
    }
}

fn is_unit(ty: &ast::Type) -> bool {
    matches!(ty, ast::Type::TupleType(t) if t.fields().next().is_none())
}

/// The types that `path` is given: `A<B, C>`.
fn arguments_of(path: &ast::Path) -> Vec<ast::Type> {
    let given = path.segment().and_then(|s| s.generic_arg_list()).into_iter().flat_map(|l| l.generic_args());
    given.filter_map(|a| if let ast::GenericArg::TypeArg(t) = a { t.ty() } else { None }).collect()
}

/// The side of a type that a function of std's gives.
fn of_std(ty: &Ty) -> Side {
    match ty {
        Ty::Prim | Ty::Int(_) | Ty::Float => Side::NUMBER,
        Ty::String | Ty::PathBuf | Ty::File | Ty::Metadata => Side::SHOWN,
        Ty::Ref(of, false) if **of == Ty::Str => Side::NUMBER,
        Ty::Vec(of) => Side { is_shown: of_std(of).is_shown, is_copied: false },
        _ => Side::default(),
    }
}

/// What the lint gets wrong ([`Lint::gap`]).
pub(crate) const GAP: &str = "the two types of the `Result` are read where the file writes them: one from a function of another file, a pattern or most of std's methods is missed, and so is a type of another crate, one with \
     parameters, a variable that a closure or a loop asks again, an `assert!` in another macro's arguments or that a macro writes, and code under a `cfg` that nagz can't tell to be on here";

#[cfg(test)]
mod tests {
    use super::super::tests::places;
    use crate::Lint;

    // The answers in these tests are clippy 1.100.1's (2026-12-31).

    /// How many findings the body `body` of a function has, below a type with a `Debug` and one without.
    fn count(body: &str) -> usize {
        let text =
            format!("#[derive(Debug)] struct D; struct P; fn f(a: Result<P, D>, b: &Result<u8, D>, c: &Result<u8, u8>) {{ {body} }}");
        places(Lint::AssertionsOnResultStates, &text).len()
    }

    #[test]
    fn what_would_be_said_has_a_debug() {
        assert_eq!(count("assert!(a.is_ok());"), 1);
        assert_eq!(count("assert!(a.is_err());"), 0);
        for (side, found) in [
            ("()", 0),
            ("!", 0),
            ("P", 0),
            ("(D, P)", 0),
            ("Vec<P>", 0),
            ("Vec<D>", 1),
            ("&D", 1),
            ("Box<dyn std::error::Error>", 1),
            ("Unknown", 0),
        ] {
            assert_eq!(count(&format!("fn g() -> Result<P, {side}> {{ todo!() }} assert!(g().is_ok());")), found, "{side}");
            assert_eq!(count(&format!("fn g() -> Result<{side}, P> {{ todo!() }} assert!(g().is_err());")), found, "{side}");
        }
    }

    #[test]
    fn the_error_of_a_value_that_is_made_there_is_its_own() {
        for body in [
            "assert!(Ok::<u8, P>(1).is_ok());",
            "let r = Ok::<u8, P>(1); assert!(r.is_ok());",
            "assert!(Err::<P, u8>(1).is_err());",
            "assert!((|| Ok::<u8, P>(1))().is_ok());",
        ] {
            assert_eq!(count(body), 0, "{body}");
        }
    }

    #[test]
    fn a_message_or_another_macro_has_none() {
        for body in
            ["assert!(a.is_ok(), \"a\");", "debug_assert!(a.is_ok());", "assert!(!a.is_ok());", "println!(\"{:?}\", assert!(a.is_ok()));"]
        {
            assert_eq!(count(body), 0, "{body}");
        }
        let own = "macro_rules! assert { ($a:expr) => {} }\nfn f(a: Result<u8, u8>) { assert!(a.is_ok()); }";
        assert_eq!(places(Lint::AssertionsOnResultStates, own), []);
    }

    #[test]
    fn one_that_is_moved_is_used_no_more() {
        assert_eq!(count("assert!(a.is_ok()); drop(a);"), 0);
        assert_eq!(count("drop(&a); assert!(a.is_ok());"), 1);
        assert_eq!(count("loop { assert!(a.is_ok()); }"), 0);
        assert_eq!(count("let g = || assert!(a.is_ok());"), 0);
        // Behind a reference, only one that is copied.
        assert_eq!(count("assert!(b.is_ok());"), 0);
        assert_eq!(count("assert!(c.is_ok()); assert!(c.is_err());"), 2);
    }

    #[test]
    fn an_alias_is_followed() {
        let of = |alias: &str, asked: &str| {
            places(
                Lint::AssertionsOnResultStates,
                &format!("#[derive(Debug)] struct D; struct P; {alias} fn g() -> {asked} {{ todo!() }} fn f() {{ assert!(g().is_ok()); }}"),
            )
            .len()
        };
        assert_eq!(of("type R<T> = Result<T, D>;", "R<P>"), 1);
        assert_eq!(of("type R<T> = Result<T, P>;", "R<D>"), 0);
        assert_eq!(of("type R<E> = Result<P, E>;", "R<D>"), 1);
        assert_eq!(of("type R = std::result::Result<P, D>;", "R"), 1);
        assert_eq!(of("", "std::io::Result<P>"), 1);
        assert_eq!(of("use other::Result;", "Result<P>"), 0);
    }
}
