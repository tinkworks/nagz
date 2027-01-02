//! The lifetimes a type mentions, in the order that clippy's visitors meet them (`RefVisitor` and rustc's own).

use super::decls;
use ra_ap_syntax::ast::{self, AstNode, HasGenericArgs, HasName};
use ra_ap_syntax::{SyntaxKind, SyntaxNode};
use std::rc::Rc;

/// Which lifetime.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Name {
    Named(String),
    Static,
    /// Elided, `'_`, or hidden in a path (`Ref<u8>`): a fresh one each time.
    Anonymous,
}

/// A lifetime in a type, and whether it is the one of a `&`.
#[derive(Clone, Debug)]
pub(super) struct Lt {
    pub(super) name: Name,
    pub(super) in_ref: bool,
}

/// Whose visitor this is.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    /// clippy's `RefVisitor`: what a `Fn(..)` or `fn(..)` has is apart, an `impl Trait` in an argument is a parameter, and a
    /// `dyn` with a lifetime of its own, in a `Fn(..)` too, is the end of it.
    Hir,
    /// rustc's resolver, which counts the lifetimes that elision can pick: the ones of a `Fn(..)` are another scope's.
    Ast,
    /// A plain walk of the type, in order: where `is_candidate_for_elision` looks for the first lifetime.
    Walk,
}

/// What the types around a node say: the names of their generics, what the file declares, and what to take for a path
/// that may hide lifetimes and that this can't look up.
pub(super) struct Scope {
    pub(super) generics: Vec<String>,
    pub(super) decls: Rc<decls::Decls>,
    /// The inline modules around the node.
    pub(super) module: Vec<String>,
    pub(super) assume_hidden: bool,
}

impl Scope {
    pub(super) fn new(node: &SyntaxNode, assume_hidden: bool) -> Scope {
        // Only an item has generics, and a list of items would be read once for each of them.
        let items = node.ancestors().filter(|a| {
            use SyntaxKind as K;
            matches!(a.kind(), K::FN | K::IMPL | K::TRAIT | K::STRUCT | K::ENUM | K::UNION | K::TYPE_ALIAS)
        });
        let lists = items.filter_map(|a| a.children().find_map(ast::GenericParamList::cast));
        let generics = lists
            .flat_map(|l| l.generic_params().collect::<Vec<_>>())
            .filter_map(|p| match p {
                ast::GenericParam::TypeParam(t) => t.name().map(|n| n.text().to_string()),
                ast::GenericParam::ConstParam(c) => c.name().map(|n| n.text().to_string()),
                ast::GenericParam::LifetimeParam(_) => None,
            })
            .collect();
        Scope { generics, decls: decls::of(node), module: decls::module_of(node), assume_hidden }
    }
}

pub(super) struct Refs<'a> {
    /// The lifetimes of the type itself.
    pub(super) lts: Vec<Lt>,
    /// Those of the `Fn(..)`s and `fn(..)`s in it.
    pub(super) nested: Vec<Lt>,
    /// A `dyn` with a lifetime of its own: elision isn't for this.
    pub(super) unelided_dyn: bool,
    /// A `use<..>` bound, which this doesn't read.
    pub(super) exotic: bool,
    /// A path whose type may or may not have lifetimes was met: [`Scope::assume_hidden`] said which.
    pub(super) uncertain: bool,
    mode: Mode,
    /// The type is a return type, where an `impl Trait` is a type of its own.
    output: bool,
    /// Whether a path that hides lifetimes is possible here: it is an error in a bound.
    strict: bool,
    scope: &'a Scope,
}

impl<'a> Refs<'a> {
    pub(super) fn new(scope: &'a Scope, mode: Mode) -> Refs<'a> {
        Refs {
            lts: Vec::new(),
            nested: Vec::new(),
            unelided_dyn: false,
            exotic: false,
            uncertain: false,
            mode,
            output: false,
            strict: true,
            scope,
        }
    }

    pub(super) fn output(mut self) -> Refs<'a> {
        self.output = true;
        self
    }

    /// A path in a bound hides no lifetime, or the code doesn't compile: so no need to look.
    pub(super) fn lenient(mut self) -> Refs<'a> {
        self.strict = false;
        self
    }

    /// Everything, the nested ones too.
    pub(super) fn all(&self) -> Vec<Lt> {
        self.lts.iter().chain(&self.nested).cloned().collect()
    }

    fn sub(&self) -> Refs<'a> {
        let mut sub = Refs::new(self.scope, self.mode);
        sub.strict = self.strict;
        sub
    }

    fn absorb(&mut self, sub: Refs<'_>) {
        self.nested.extend(sub.all());
        self.uncertain |= sub.uncertain;
        self.exotic |= sub.exotic;
    }

    fn push(&mut self, name: Name, in_ref: bool) {
        self.lts.push(Lt { name, in_ref });
    }

    pub(super) fn lifetime(&mut self, lifetime: Option<ast::Lifetime>, in_ref: bool) {
        let name = match lifetime.as_ref().map(ast::Lifetime::text) {
            None | Some("'_") => Name::Anonymous,
            Some("'static") => Name::Static,
            Some(other) => Name::Named(other.to_string()),
        };
        self.push(name, in_ref);
    }

    /// The type of a `self` parameter, which `&self` leaves out.
    pub(super) fn self_param(&mut self, param: &ast::SelfParam) {
        if param.amp_token().is_some() {
            self.lifetime(param.lifetime(), true);
        } else if let Some(ty) = param.ty() {
            self.ty(&ty);
        }
    }

    pub(super) fn ty(&mut self, ty: &ast::Type) {
        match ty {
            ast::Type::RefType(t) => {
                self.lifetime(t.lifetime(), true);
                self.opt(t.ty());
            }
            ast::Type::PathType(t) => {
                if let Some(path) = t.path() {
                    self.path(&path);
                }
            }
            ast::Type::ArrayType(t) => self.opt(t.ty()),
            ast::Type::SliceType(t) => self.opt(t.ty()),
            ast::Type::ParenType(t) => self.opt(t.ty()),
            ast::Type::PtrType(t) => self.opt(t.ty()),
            ast::Type::ForType(t) => self.opt(t.ty()),
            ast::Type::TupleType(t) => t.fields().for_each(|f| self.ty(&f)),
            ast::Type::DynTraitType(t) => self.dyn_trait(t),
            ast::Type::ImplTraitType(t) => {
                if self.output || self.mode == Mode::Ast {
                    self.bounds(t.type_bound_list());
                }
            }
            ast::Type::FnPtrType(t) => match self.mode {
                Mode::Ast => {}
                Mode::Hir => {
                    let mut sub = self.sub();
                    sub.signature(t.param_list(), t.ret_type());
                    self.absorb(sub);
                }
                Mode::Walk => self.signature(t.param_list(), t.ret_type()),
            },
            ast::Type::MacroType(_) => self.unknown(),
            _ => {}
        }
    }

    fn opt(&mut self, ty: Option<ast::Type>) {
        if let Some(ty) = ty {
            self.ty(&ty);
        }
    }

    fn signature(&mut self, params: Option<ast::ParamList>, ret: Option<ast::RetType>) {
        for param in params.iter().flat_map(ast::ParamList::params) {
            self.opt(param.ty());
        }
        self.opt(ret.and_then(|r| r.ty()));
    }

    pub(super) fn bounds(&mut self, list: Option<ast::TypeBoundList>) {
        for bound in list.iter().flat_map(ast::TypeBoundList::bounds) {
            self.bound(&bound);
        }
    }

    /// A bound of a parameter, an `impl Trait` or a where clause.
    pub(super) fn bound(&mut self, bound: &ast::TypeBound) {
        if let Some(lifetime) = bound.lifetime() {
            self.lifetime(Some(lifetime), false);
        } else if bound.use_bound_generic_args().is_some() {
            self.exotic = true;
        } else {
            self.poly_trait(bound);
        }
    }

    fn dyn_trait(&mut self, ty: &ast::DynTraitType) {
        let bounds: Vec<_> = ty.type_bound_list().iter().flat_map(ast::TypeBoundList::bounds).collect();
        let own = bounds.iter().find_map(ast::TypeBound::lifetime);
        match self.mode {
            Mode::Hir => {
                self.unelided_dyn |= own.is_some();
                bounds.iter().filter(|b| b.lifetime().is_none()).for_each(|b| self.poly_trait(b));
            }
            Mode::Ast => bounds.iter().for_each(|b| match b.lifetime() {
                Some(l) => self.lifetime(Some(l), false),
                None => self.poly_trait(b),
            }),
            Mode::Walk => {
                bounds.iter().filter(|b| b.lifetime().is_none()).for_each(|b| self.poly_trait(b));
                // Without one, the object's lifetime is elided.
                self.lifetime(own, false);
            }
        }
    }

    fn poly_trait(&mut self, bound: &ast::TypeBound) {
        let Some(path) = bound.ty().and_then(|t| ast::PathType::cast(t.syntax().clone())).and_then(|t| t.path()) else { return };
        if path.segment().and_then(|s| s.parenthesized_arg_list()).is_none() {
            return self.path(&path);
        }
        match self.mode {
            Mode::Hir => {
                let mut sub = self.sub();
                sub.path(&path);
                // Of a `fn(..)` clippy forgets this.
                self.unelided_dyn |= sub.unelided_dyn;
                self.absorb(sub);
            }
            Mode::Ast => {}
            Mode::Walk => self.path(&path),
        }
    }

    pub(super) fn path(&mut self, path: &ast::Path) {
        let hides = decls::hides(path, self.scope);
        self.segments(path, hides, true);
    }

    fn segments(&mut self, path: &ast::Path, hides: Option<bool>, outermost: bool) {
        if let Some(qualifier) = path.qualifier() {
            self.segments(&qualifier, hides, false);
        }
        let Some(segment) = path.segment() else { return };
        if outermost {
            match hides {
                Some(true) => self.push(Name::Anonymous, false),
                None if self.strict => self.unknown(),
                Some(false) | None => {}
            }
        }
        if let Some(anchor) = segment.type_anchor() {
            anchor.syntax().children().filter_map(ast::Type::cast).for_each(|t| self.ty(&t));
        }
        for arg in segment.generic_arg_list().iter().flat_map(ast::GenericArgList::generic_args) {
            match arg {
                ast::GenericArg::LifetimeArg(a) => self.lifetime(a.lifetime(), false),
                ast::GenericArg::TypeArg(a) => self.opt(a.ty()),
                ast::GenericArg::AssocTypeArg(a) => self.assoc_type_arg(a.syntax()),
                ast::GenericArg::ConstArg(_) => {}
            }
        }
        if let Some(list) = segment.parenthesized_arg_list() {
            list.type_args().for_each(|a| self.opt(a.ty()));
            self.opt(segment.ret_type().and_then(|r| r.ty()));
        }
    }

    /// `Item = T`, `Item: Bound`.
    fn assoc_type_arg(&mut self, node: &SyntaxNode) {
        for child in node.children() {
            match child.kind() {
                SyntaxKind::TYPE_BOUND_LIST => self.bounds(ast::TypeBoundList::cast(child)),
                SyntaxKind::GENERIC_ARG_LIST => {
                    for arg in ast::GenericArgList::cast(child).iter().flat_map(ast::GenericArgList::generic_args) {
                        match arg {
                            ast::GenericArg::LifetimeArg(a) => self.lifetime(a.lifetime(), false),
                            ast::GenericArg::TypeArg(a) => self.opt(a.ty()),
                            _ => {}
                        }
                    }
                }
                _ => self.opt(ast::Type::cast(child)),
            }
        }
    }

    /// Something that may have lifetimes this can't see.
    fn unknown(&mut self) {
        self.uncertain = true;
        if self.scope.assume_hidden {
            self.push(Name::Anonymous, false);
        }
    }
}
