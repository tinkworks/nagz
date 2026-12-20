//! clippy's `type_complexity` score, on syntax.
//!
//! clippy scores the compiler's lowered types (`clippy_lints/src/types/type_complexity.rs`), so this scores a written
//! type as its lowering: `Fn(A) -> B` holds the tuple `(A,)` and `B` (`()` when nothing is returned), `impl Trait` in
//! a parameter is the anonymous type parameter it stands for, and `T::Item` is a path with the type `T` inside it.

use ra_ap_syntax::ast::{self, HasGenericArgs, HasGenericParams, HasName, HasTypeBounds};
use ra_ap_syntax::{AstNode, AstToken, SyntaxNode};

/// The score of `ty`; `parameter` says it is the type of a function's parameter.
pub(crate) fn score(ty: &ast::Type, parameter: bool) -> u64 {
    Scorer { parameter }.ty(ty, 1)
}

struct Scorer {
    parameter: bool,
}

impl Scorer {
    /// What `ty` adds at nesting `nest`, with all it holds.
    fn ty(&self, ty: &ast::Type, nest: u64) -> u64 {
        match ty {
            ast::Type::InferType(_) => 1,
            ast::Type::PtrType(t) => 1 + self.maybe(t.ty(), nest),
            ast::Type::RefType(t) => 1 + self.maybe(t.ty(), nest),
            ast::Type::ParenType(t) => self.maybe(t.ty(), nest),
            ast::Type::ForType(t) => self.maybe(t.ty(), nest),
            ast::Type::SliceType(t) => 10 * nest + self.maybe(t.ty(), nest + 1),
            ast::Type::ArrayType(t) => 10 * nest + self.maybe(t.ty(), nest + 1),
            ast::Type::TupleType(t) => 10 * nest + self.all(t.fields(), nest + 1),
            ast::Type::PathType(t) => t.path().map_or(0, |p| self.path(&p, nest)),
            ast::Type::FnPtrType(f) => {
                let rust = f.abi().is_none_or(|a| a.abi_string().is_some_and(|s| s.text() == "\"Rust\""));
                let (own, inside) = if rust { (50 * nest, nest + 1) } else { (0, nest) };
                let params = f.param_list().into_iter().flat_map(|l| l.params()).filter_map(|p| p.ty());
                own + self.all(params, inside) + self.maybe(f.ret_type().and_then(|r| r.ty()), inside)
            }
            ast::Type::DynTraitType(t) => {
                let bounds: Vec<ast::TypeBound> = t.type_bound_list().into_iter().flat_map(|l| l.bounds()).collect();
                // `dyn for<'a> Fn(&'a T)`: the binder is the object's own, not one of a type inside it.
                let (own, inside) = if bounds.iter().any(binds_lifetime) { (50 * nest, nest + 1) } else { (20 * nest, nest) };
                own + bounds.iter().map(|b| self.bound(b, inside)).sum::<u64>()
            }
            ast::Type::ImplTraitType(_) if self.parameter => 10 * nest,
            ast::Type::ImplTraitType(t) => self.bounds(t.type_bound_list(), nest),
            ast::Type::MacroType(_) | ast::Type::NeverType(_) | ast::Type::PatternType(_) => 0,
        }
    }

    fn maybe(&self, ty: Option<ast::Type>, nest: u64) -> u64 {
        ty.map_or(0, |t| self.ty(&t, nest))
    }

    fn all(&self, types: impl Iterator<Item = ast::Type>, nest: u64) -> u64 {
        types.map(|t| self.ty(&t, nest)).sum()
    }

    /// A path that names a type.
    fn path(&self, path: &ast::Path, nest: u64) -> u64 {
        if let Some(name) = single_name(path)
            && generic_param(path.syntax(), &name) == Some(Param::Const)
        {
            return 0;
        }
        let inside = nest + 1;
        // `T::Item` and `Self::Item` are the type `T` or `Self` and a name looked up in it.
        let relative = path
            .qualifier()
            .filter(|q| single_name(q).is_some_and(|name| name == "Self" || generic_param(path.syntax(), &name) == Some(Param::Type)));
        10 * nest
            + match relative {
                Some(q) => self.path(&q, inside) + path.segment().map_or(0, |s| self.segment(&s, inside)),
                None => self.segments(path, inside),
            }
    }

    /// What the segments of `path` hold: generic arguments, and the types of `<T as Trait>`.
    fn segments(&self, path: &ast::Path, nest: u64) -> u64 {
        path.qualifier().map_or(0, |q| self.segments(&q, nest)) + path.segment().map_or(0, |s| self.segment(&s, nest))
    }

    fn segment(&self, segment: &ast::PathSegment, nest: u64) -> u64 {
        let anchor = segment.type_anchor().map_or(0, |anchor| {
            let mut types = anchor.syntax().children().filter_map(ast::Type::cast);
            let own = self.maybe(types.next(), nest);
            // The trait is no type of its own; its arguments are.
            let of_trait = match types.next() {
                Some(ast::Type::PathType(t)) => t.path().map_or(0, |p| self.segments(&p, nest)),
                _ => 0,
            };
            own + of_trait
        });
        let args = segment.generic_arg_list().map_or(0, |list| list.generic_args().map(|a| self.arg(&a, nest)).sum());
        let sugar = segment.parenthesized_arg_list().map_or(0, |inputs| {
            let output = segment.ret_type().and_then(|r| r.ty()).map_or(10 * nest, |t| self.ty(&t, nest));
            10 * nest + self.all(inputs.type_args().filter_map(|a| a.ty()), nest + 1) + output
        });
        anchor + args + sugar
    }

    fn arg(&self, arg: &ast::GenericArg, nest: u64) -> u64 {
        match arg {
            ast::GenericArg::TypeArg(a) => self.maybe(a.ty(), nest),
            ast::GenericArg::AssocTypeArg(a) => {
                let own = a.generic_arg_list().map_or(0, |list| list.generic_args().map(|a| self.arg(&a, nest)).sum());
                own + self.maybe(a.ty(), nest) + self.bounds(a.type_bound_list(), nest)
            }
            ast::GenericArg::ConstArg(_) | ast::GenericArg::LifetimeArg(_) => 0,
        }
    }

    fn bounds(&self, list: Option<ast::TypeBoundList>, nest: u64) -> u64 {
        list.into_iter().flat_map(|l| l.bounds()).map(|b| self.bound(&b, nest)).sum()
    }

    /// A trait bound: its own path is no type, its arguments are.
    fn bound(&self, bound: &ast::TypeBound, nest: u64) -> u64 {
        let mut ty = bound.ty();
        while let Some(ast::Type::ForType(t)) = ty {
            ty = t.ty();
        }
        match ty {
            Some(ast::Type::PathType(t)) => t.path().map_or(0, |p| self.segments(&p, nest)),
            _ => 0,
        }
    }
}

/// Does `bound` bind a lifetime of its own: `for<'a> Fn(&'a T)`, or `Fn(&T)`, which the compiler reads as that?
fn binds_lifetime(bound: &ast::TypeBound) -> bool {
    let binder = bound.for_binder().or_else(|| match bound.ty() {
        Some(ast::Type::ForType(t)) => t.for_binder(),
        _ => None,
    });
    let named = binder
        .and_then(|b| b.generic_param_list())
        .is_some_and(|l| l.generic_params().any(|p| matches!(p, ast::GenericParam::LifetimeParam(_))));
    let path = match bound.ty() {
        Some(ast::Type::PathType(t)) => t.path(),
        _ => None,
    };
    named
        || path
            .and_then(|p| p.segment())
            .and_then(|s| s.parenthesized_arg_list())
            .is_some_and(|inputs| leaves_out_lifetime(inputs.syntax()))
}

/// Is there a `&` without a lifetime, or a `'_`, in `node`, outside the inner `Fn(..)`s and function pointers, which bind
/// their own?
fn leaves_out_lifetime(node: &SyntaxNode) -> bool {
    node.children().any(|child| {
        if ast::FnPtrType::can_cast(child.kind())
            || ast::PathSegment::cast(child.clone()).is_some_and(|s| s.parenthesized_arg_list().is_some())
        {
            return false;
        }
        ast::RefType::cast(child.clone()).is_some_and(|r| r.lifetime().is_none())
            || ast::Lifetime::cast(child.clone()).is_some_and(|l| l.text() == "'_")
            || leaves_out_lifetime(&child)
    })
}

/// The name of a path of one segment without arguments.
fn single_name(path: &ast::Path) -> Option<String> {
    let segment = path.segment().filter(|s| path.qualifier().is_none() && s.generic_arg_list().is_none())?;
    segment.name_ref().map(|n| n.text().to_string())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Param {
    Type,
    Const,
}

/// The kind of the generic parameter `name` that an item around `node` declares.
fn generic_param(node: &SyntaxNode, name: &str) -> Option<Param> {
    node.ancestors().filter_map(ast::AnyHasGenericParams::cast).filter_map(|item| item.generic_param_list()).find_map(|list| {
        list.generic_params().find_map(|p| match p {
            ast::GenericParam::TypeParam(p) if p.name().is_some_and(|n| n.text() == name) => Some(Param::Type),
            ast::GenericParam::ConstParam(p) if p.name().is_some_and(|n| n.text() == name) => Some(Param::Const),
            _ => None,
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ra_ap_syntax::{Edition, SourceFile};

    /// The scores of the types of `item`'s fields or parameters, and of what it returns.
    fn scores(item: &str) -> Vec<u64> {
        let file = SourceFile::parse(item, Edition::Edition2024).tree();
        let all = file.syntax().descendants();
        all.filter_map(|n| {
            let parameter = ast::Param::can_cast(n.kind());
            let holds = parameter || ast::TupleField::can_cast(n.kind()) || ast::RetType::can_cast(n.kind());
            // Not the parts of a function pointer or an `Fn(..)` inside one of them.
            let outermost = n.ancestors().skip(1).all(|a| ast::Type::cast(a).is_none());
            n.children().find_map(ast::Type::cast).filter(|_| holds && outermost).map(|t| score(&t, parameter))
        })
        .collect()
    }

    // Every number here is clippy 0.1.100's, read off by running it with each `type-complexity-threshold` (2026-12-19).
    #[test]
    fn a_type_scores_what_clippy_scores_it() {
        for (ty, want) in [
            ("Vec<Vec<u8>>", 60),
            ("Option<(u8, u8)>", 90),
            ("Box<dyn Fn()>", 90),
            ("Box<dyn Fn(u8)>", 120),
            ("Box<dyn Fn(u8, u8) -> Vec<u8>>", 180),
            ("Box<dyn for<'a> Fn(&'a u8) -> &'a u8>", 212),
            ("Box<dyn Fn(Box<dyn for<'a> Fn(&'a u8)>) + Send + Sync>", 481),
            ("&dyn Fn(&[u8]) -> Option<()>", 192),
            ("unsafe extern fn(u8, Vec<u8>) -> u8", 50),
            ("[Vec<u8>; std::mem::size_of::<Vec<u8>>()]", 60),
        ] {
            assert_eq!(scores(&format!("struct S({ty});")), [want], "{ty}");
        }
    }

    #[test]
    fn a_name_is_looked_up_among_the_generics_around_it() {
        assert_eq!(scores("struct S<T: Tr>(T::Item, m::Item);"), [30, 10]);
        assert_eq!(scores("struct S<T: Tr>(Vec<<T as Tr>::Item>);"), [60]);
        assert_eq!(scores("struct S<T: Tr<Vec<u8>>>(<T as Tr<Vec<u8>>>::Item);"), [80]);
        assert_eq!(scores("struct S<const N: usize>(W<N>, W<M>);"), [10, 30]);
        assert_eq!(scores("trait T { type I<U>; fn f() -> Self::I<Vec<u8>>; }"), [80]);
    }

    #[test]
    fn impl_trait_is_a_name_in_a_parameter_and_walked_in_a_return() {
        assert_eq!(scores("fn f(x: impl Fn(Vec<Vec<u8>>) -> Vec<u8>) {}"), [10]);
        assert_eq!(scores("fn f(x: Option<(impl Fn(Vec<Vec<u8>>), impl Fn(Vec<Vec<u8>>))>) {}"), [90]);
        assert_eq!(scores("fn f() -> impl Fn(Vec<Vec<u8>>) {}"), [110]);
        assert_eq!(scores("fn f() -> (impl Fn(Vec<Vec<u8>>), impl Iterator<Item = Vec<u8>> + Send) {}"), [220]);
    }
}
