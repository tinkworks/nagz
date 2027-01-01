//! The type of an expression, where what is written settles it, and `Unknown` for all the rest.
//!
//! clippy asks the compiler. This reads a literal `Some(..)`, a binding or a parameter with a written type, a `let` of
//! something whose type is settled, a function or a method of the same file with a written return type, a field of a
//! struct of the same file with a written type, an index into one of those, and the methods of `Option`, `Result`, slices,
//! strings and a few types of `std::fs` that keep or change a type. Where two things of one name could be meant, or anything
//! else could be, the type is `Unknown`.

use super::super::arguments::{OwnMacros, is_std};
use super::super::idioms::around;
use super::super::idioms::resolve::{Ns, std_path};
use super::super::{Place, bare};
use super::facts::{Facts, facts};
use ra_ap_syntax::ast::{self, AstNode, HasArgList, HasGenericArgs, HasGenericParams, HasName};
use ra_ap_syntax::{SyntaxKind, SyntaxNode};
use std::cell::Cell;
use std::rc::Rc;

#[derive(Clone, PartialEq, Eq, Debug)]
pub(in crate::syntax) enum Ty {
    Unknown,
    /// A written type that is none of the others here, and by its name no alias of an `Option` or a `Result`.
    Named,
    /// `!` or `Infallible`, which have no values.
    Never,
    /// A number, a `bool` or a `char`: a `Copy` type with no methods that matter here.
    Prim,
    Option(Box<Ty>),
    Result(Box<Ty>),
    /// A `Result` whose error is [`Ty::Never`].
    Sure(Box<Ty>),
    Str,
    String,
    Slice(Box<Ty>),
    Array(Box<Ty>, Length),
    Vec(Box<Ty>),
    /// A `VecDeque`, a `HashMap` or a `BTreeMap`, by what an index into it gives.
    Keyed(Box<Ty>, Keys),
    /// A `Box`, an `Rc`, an `Arc`, a `Cow` or the guard of a lock.
    Owner(Box<Ty>, Pointer),
    /// A `Mutex` or an `RwLock`.
    Lock(Box<Ty>),
    /// A reference, and whether it is `&mut`.
    Ref(Box<Ty>, bool),
    /// The one struct, enum or union of this name in the file.
    Adt(String),
    DirEntry,
    OpenOptions,
    File,
    FileType,
    Metadata,
    Permissions,
    Path,
    PathBuf,
    /// An `f32` or an `f64`: a [`Ty::Prim`] but for [`Cx::exact`], as is the next, and as those after it are an [`Ty::Unknown`] or a [`Ty::Named`].
    Float,
    /// An integer, where it is known to be one: what may be a `bool` or a `char` too is a [`Ty::Prim`] still.
    Int(Sign),
    /// A function, by its name or by a pointer to one.
    Fn,
    /// A `HashSet`, a `BTreeSet`, a `BinaryHeap` or a `LinkedList`.
    Bag(Bag),
    /// An iterator, and whether it is one of a `HashMap`'s or a `HashSet`'s own, such as its `keys`, with nothing around it.
    Iter(bool),
    /// The `Weak` of an `Rc` or an `Arc`.
    Weak,
    /// A `NonZero` of an integer.
    NonZero,
    /// The generic parameter of this name.
    Param(String),
    /// A `*const T` or a `*mut T`: a [`Ty::Unknown`] but for [`Cx::with_pointers`], as is the next.
    Raw,
    Tuple(Vec<Ty>),
}

/// Can an integer be negative?
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(in crate::syntax) enum Sign {
    Signed,
    Unsigned,
    /// That of a literal without a suffix, which what is around it says.
    Open,
}

/// Which type of std's a [`Ty::Bag`] is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(in crate::syntax) enum Bag {
    BTreeSet,
    BinaryHeap,
    HashSet,
    LinkedList,
}

/// Which type of std's a [`Ty::Keyed`] is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(in crate::syntax) enum Keys {
    BTreeMap,
    HashMap,
    VecDeque,
}

/// Which type of std's a [`Ty::Owner`] is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(in crate::syntax) enum Pointer {
    Arc,
    Box,
    Cow,
    Guard,
    Rc,
}

/// The length of an array, as written.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(in crate::syntax) enum Length {
    Is(u128),
    /// Some number: that of a constant of the file.
    Some,
    /// One that may depend on a parameter.
    Unknown,
}

impl Ty {
    /// The type under its references.
    pub(in crate::syntax) fn peeled(self) -> Ty {
        let mut at = self;
        while let Ty::Ref(inner, _) = at {
            at = *inner;
        }
        at
    }

    /// Is it an integer that is known to be one, or a reference to one?
    fn has_a_sign(&self) -> bool {
        match self {
            Ty::Int(_) => true,
            Ty::Ref(inner, _) => inner.has_a_sign(),
            _ => false,
        }
    }

    /// Is it an integer, for a value that is divided, added to or an index: a `bool` or a `char` can't be?
    pub(in crate::syntax) fn is_integer(&self) -> bool {
        matches!(self, Ty::Prim | Ty::Int(_))
    }

    /// This type, read from another item than the one that asks: what a parameter of that item is given isn't known there.
    pub(in crate::syntax) fn of_another_item(self) -> Ty {
        let of = |inner: Box<Ty>| Box::new(inner.of_another_item());
        match self {
            Ty::Param(_) => Ty::Unknown,
            Ty::Option(inner) => Ty::Option(of(inner)),
            Ty::Result(inner) => Ty::Result(of(inner)),
            Ty::Sure(inner) => Ty::Sure(of(inner)),
            Ty::Slice(inner) => Ty::Slice(of(inner)),
            Ty::Array(inner, length) => Ty::Array(of(inner), length),
            Ty::Vec(inner) => Ty::Vec(of(inner)),
            Ty::Keyed(inner, keys) => Ty::Keyed(of(inner), keys),
            Ty::Owner(inner, pointer) => Ty::Owner(of(inner), pointer),
            Ty::Lock(inner) => Ty::Lock(of(inner)),
            Ty::Ref(inner, is_mut) => Ty::Ref(of(inner), is_mut),
            other => other,
        }
    }

    /// Is a value of this type copied when it is used twice? `Unknown` is not known to be.
    pub(super) fn is_copy(&self) -> bool {
        match self {
            Ty::Prim | Ty::Float | Ty::Int(_) | Ty::NonZero | Ty::Ref(_, false) => true,
            Ty::Option(inner) => inner.is_copy(),
            _ => false,
        }
    }
}

/// How many steps one question may take: a chain of `let`s that each name the one before is followed this far.
const FUEL: u32 = 64;

/// The place where types are asked about, and what it can see of the file.
pub(in crate::syntax) struct Cx<'a> {
    pub(in crate::syntax) facts: Rc<Facts>,
    pub(in crate::syntax) outside: Option<&'a Place<'a>>,
    /// The node the question is about, which names are looked up from.
    at: SyntaxNode,
    fuel: Rc<Cell<u32>>,
    /// Is a `file_type()` of an unknown type taken for a `DirEntry`'s ([`Cx::guessing_file_types`])?
    guesses_file_types: bool,
    /// Set for [`Cx::exact`]: which macros are the file's own.
    exact: Option<&'a OwnMacros<'a>>,
    /// Is a raw pointer told, and a tuple ([`Cx::with_pointers`])?
    pointers: bool,
}

/// What a name written as a local is.
enum Local {
    /// A binding that is no local of this: an item, a constant, or a name that nothing here binds.
    Not,
    Is(Ty),
}

impl<'a> Cx<'a> {
    pub(in crate::syntax) fn new(at: &SyntaxNode, outside: Option<&'a Place<'a>>) -> Cx<'a> {
        Cx {
            facts: facts(at, outside),
            outside,
            at: at.clone(),
            fuel: Rc::new(Cell::new(FUEL)),
            guesses_file_types: false,
            exact: None,
            pointers: false,
        }
    }

    /// The same place, where what a `file_type()` of an unknown type gives is taken for the `Result<FileType, _>` of std's `DirEntry`. Only for a question about
    /// the `FileType` in it: that of another crate may be an `Option`, as `ignore`'s is, or the `FileType` itself.
    pub(in crate::syntax) fn guessing_file_types(self) -> Cx<'a> {
        Cx { guesses_file_types: true, ..self }
    }

    /// The same place, where more is told: which type a float, a `Weak` and a parameter is, and what is made by std's own `new`s, by its macros and by
    /// more of its methods. The lints that don't ask for it know a [`Ty`] without those.
    pub(in crate::syntax) fn exact(self, own: &'a OwnMacros<'a>) -> Cx<'a> {
        Cx { exact: Some(own), ..self }
    }

    /// The same place, where raw pointers and what a tuple holds are told too.
    pub(in crate::syntax) fn with_pointers(self) -> Cx<'a> {
        Cx { pointers: true, ..self }
    }

    /// The same place, for a question about the node `at`.
    pub(in crate::syntax) fn about(&self, at: &SyntaxNode) -> Cx<'a> {
        // The nodes of the file's own tree are looked up as they are; those of a macro's arguments from where they are.
        let same_tree = at.ancestors().last() == self.at.ancestors().last();
        Cx {
            facts: Rc::clone(&self.facts),
            outside: if same_tree { self.outside } else { None },
            at: at.clone(),
            fuel: Rc::clone(&self.fuel),
            guesses_file_types: self.guesses_file_types,
            exact: self.exact,
            pointers: self.pointers,
        }
    }

    fn spend(&self) -> bool {
        let fuel = self.fuel.get();
        self.fuel.set(fuel.saturating_sub(1));
        fuel > 0
    }

    // ---- expressions

    pub(in crate::syntax) fn expr(&self, e: &ast::Expr) -> Ty {
        if !self.spend() {
            return Ty::Unknown;
        }
        match e {
            ast::Expr::ParenExpr(p) => p.expr().map_or(Ty::Unknown, |i| self.expr(&i)),
            ast::Expr::RefExpr(r) => match r.expr() {
                Some(inner) if r.raw_token().is_none() => Ty::Ref(Box::new(self.expr(&inner)), r.mut_token().is_some()),
                Some(_) if self.pointers => Ty::Raw,
                _ => Ty::Unknown,
            },
            ast::Expr::PrefixExpr(p) => match (p.op_kind(), p.expr()) {
                (Some(ast::UnaryOp::Deref), Some(inner)) => match self.expr(&inner) {
                    Ty::Ref(inner, _) | Ty::Owner(inner, _) => *inner,
                    _ => Ty::Unknown,
                },
                (Some(ast::UnaryOp::Neg | ast::UnaryOp::Not), Some(inner)) => match self.expr(&inner) {
                    number @ (Ty::Prim | Ty::Float | Ty::Int(_)) => number,
                    _ => Ty::Unknown,
                },
                _ => Ty::Unknown,
            },
            ast::Expr::TryExpr(t) => match t.expr().map(|i| self.expr(&i).peeled()) {
                Some(Ty::Option(inner) | Ty::Result(inner) | Ty::Sure(inner)) => *inner,
                _ => Ty::Unknown,
            },
            ast::Expr::Literal(l) => match l.kind() {
                ast::LiteralKind::FloatNumber(_) if self.exact.is_some() => Ty::Float,
                // `1f32` is an integer to the parser.
                ast::LiteralKind::IntNumber(n) if self.exact.is_some() && n.suffix().is_some_and(is_float_name) => Ty::Float,
                ast::LiteralKind::IntNumber(n) if self.exact.is_some() => Ty::Int(n.suffix().and_then(sign_of).unwrap_or(Sign::Open)),
                ast::LiteralKind::IntNumber(_)
                | ast::LiteralKind::FloatNumber(_)
                | ast::LiteralKind::Bool(_)
                | ast::LiteralKind::Char(_)
                | ast::LiteralKind::Byte(_) => Ty::Prim,
                ast::LiteralKind::String(_) => Ty::Ref(Box::new(Ty::Str), false),
                ast::LiteralKind::ByteString(_) | ast::LiteralKind::CString(_) => Ty::Ref(Box::new(Ty::Unknown), false),
            },
            ast::Expr::BinExpr(b) => self.binary(b),
            ast::Expr::CastExpr(c) => match c.ty() {
                Some(ast::Type::PathType(t)) if t.path().is_some_and(|p| p.qualifier().is_none() && is_prim(&p)) => {
                    t.path().and_then(|p| path_names(&p)).map_or(Ty::Prim, |n| self.plain(&n[0]))
                }
                Some(t) if self.pointers => self.ty(&t),
                _ => Ty::Unknown,
            },
            ast::Expr::PathExpr(p) => self.path_value(p),
            ast::Expr::CallExpr(c) => self.call(c),
            ast::Expr::MethodCallExpr(m) => self.method(m),
            ast::Expr::FieldExpr(f) => self.field(f),
            ast::Expr::IndexExpr(i) => self.index(i),
            ast::Expr::RecordExpr(r) => match r.path().and_then(|p| self.type_of_path(&p, r.syntax())) {
                Some(t @ Ty::Adt(_)) => t,
                _ => Ty::Unknown,
            },
            ast::Expr::BlockExpr(b) if b.modifier().is_none() => {
                b.stmt_list().and_then(|l| l.tail_expr()).map_or(Ty::Unknown, |e| self.expr(&e))
            }
            ast::Expr::IfExpr(i) => {
                let last = match i.else_branch() {
                    Some(ast::ElseBranch::Block(b)) => ast::Expr::BlockExpr(b),
                    Some(ast::ElseBranch::IfExpr(i)) => ast::Expr::IfExpr(i),
                    None => return Ty::Unknown,
                };
                self.branches(i.then_branch().map(ast::Expr::BlockExpr).into_iter().chain([last]))
            }
            ast::Expr::MatchExpr(m) => self.branches(m.match_arm_list().into_iter().flat_map(|l| l.arms()).filter_map(|arm| arm.expr())),
            ast::Expr::ArrayExpr(a) if self.exact.is_some() => self.array(a),
            ast::Expr::TupleExpr(t) if self.pointers => Ty::Tuple(t.fields().map(|e| self.expr(&e)).collect()),
            ast::Expr::RangeExpr(r) if self.exact.is_some() && ast::RangeItem::start(r).is_some() => Ty::Iter(false),
            ast::Expr::MacroExpr(m) => self.exact.zip(m.macro_call()).map_or(Ty::Unknown, |(own, call)| written_by(&call, own)),
            _ => Ty::Unknown,
        }
    }

    /// The type of the number, the `bool` or the `char` called `name`.
    fn plain(&self, name: &str) -> Ty {
        match sign_of(name) {
            _ if self.exact.is_none() => Ty::Prim,
            Some(sign) => Ty::Int(sign),
            None if is_float_name(name) => Ty::Float,
            None => Ty::Prim,
        }
    }

    /// The type of a value that is one of `branches`: they have one type, so the first that is settled to be an `Option`, a
    /// `Result` or a `PathBuf` says it. Of another type a branch may be coerced to that of the rest.
    fn branches(&self, mut branches: impl Iterator<Item = ast::Expr>) -> Ty {
        let settled = |t: &Ty| matches!(t, Ty::Option(_) | Ty::Result(_) | Ty::PathBuf);
        // What is inside may be known in another branch only.
        match branches.find_map(|e| Some(self.expr(&e)).filter(settled)) {
            Some(Ty::Option(_)) => Ty::Option(Box::new(Ty::Unknown)),
            Some(Ty::PathBuf) => Ty::PathBuf,
            Some(_) => Ty::Result(Box::new(Ty::Unknown)),
            None => Ty::Unknown,
        }
    }

    /// `[a, b]` and `[a; 3]`.
    fn array(&self, a: &ast::ArrayExpr) -> Ty {
        let (first, length) = match a.kind() {
            ast::ArrayExprKind::Repeat { initializer, repeat } => (initializer, self.length(repeat)),
            ast::ArrayExprKind::ElementList(all) => {
                let all: Vec<ast::Expr> = all.collect();
                let length = u128::try_from(all.len()).map_or(Length::Unknown, Length::Is);
                (all.into_iter().next(), length)
            }
        };
        Ty::Array(Box::new(first.map_or(Ty::Unknown, |e| self.expr(&e))), length)
    }

    /// What an index into a value of a known type gives: an element, or a part for a range that is written as one.
    fn index(&self, i: &ast::IndexExpr) -> Ty {
        let (Some(base), Some(index)) = (i.base(), i.index().and_then(super::super::idioms::peel_parens)) else { return Ty::Unknown };
        let mut on = self.expr(&base).peeled();
        while let Ty::Owner(inner, _) = on {
            on = inner.peeled();
        }
        // A range that is only named gives a part too.
        let by_number = || self.expr(&index).is_integer();
        match (on, matches!(index, ast::Expr::RangeExpr(_))) {
            (Ty::Slice(of) | Ty::Array(of, _) | Ty::Vec(of), true) => Ty::Slice(of),
            (Ty::Str | Ty::String, true) => Ty::Str,
            (Ty::Slice(of) | Ty::Array(of, _) | Ty::Vec(of), false) if by_number() => *of,
            (Ty::Keyed(of, _), false) => *of,
            _ => Ty::Unknown,
        }
    }

    fn binary(&self, b: &ast::BinExpr) -> Ty {
        use ast::{ArithOp, BinaryOp, LogicOp};
        match b.op_kind() {
            Some(BinaryOp::CmpOp(_) | BinaryOp::LogicOp(LogicOp::And | LogicOp::Or)) => {
                // `==` on two types of one's own may be anything; of two numbers it is a `bool`.
                match (b.lhs().map(|l| self.expr(&l)), b.rhs().map(|r| self.expr(&r))) {
                    (Some(Ty::Float), Some(Ty::Float)) => Ty::Prim,
                    (Some(a), Some(b)) if a.is_integer() && b.is_integer() => Ty::Prim,
                    _ => Ty::Unknown,
                }
            }
            Some(BinaryOp::ArithOp(op)) if !matches!(op, ArithOp::Shl | ArithOp::Shr) => {
                match (b.lhs().map(|l| self.expr(&l)), b.rhs().map(|r| self.expr(&r))) {
                    (Some(Ty::Prim), Some(Ty::Prim)) => Ty::Prim,
                    (Some(a), Some(b)) if self.exact.is_some() && (a.has_a_sign() || b.has_a_sign()) => of_both(&a.peeled(), &b.peeled()),
                    // Only std's own `Add` is on a `String`.
                    (Some(Ty::String), _) if self.exact.is_some() && op == ArithOp::Add => Ty::String,
                    (Some(a), Some(b)) if a.clone().peeled() == Ty::Float && b.clone().peeled() == Ty::Float => Ty::Float,
                    _ => Ty::Unknown,
                }
            }
            // By any integer.
            Some(BinaryOp::ArithOp(_)) if self.exact.is_some() => match b.lhs().map(|l| self.expr(&l).peeled()) {
                Some(number @ Ty::Int(_)) => number,
                _ => Ty::Unknown,
            },
            _ => Ty::Unknown,
        }
    }

    /// Does `Some`, `None`, `Ok` or `Err` mean the variant of the prelude: nothing of the file or its imports is named so?
    fn is_prelude(&self, name: &str) -> bool {
        !self.facts.declares(name) && !self.facts.foreign_glob
    }

    /// Is `p` a local: a binding or a parameter, and no constant?
    pub(in crate::syntax) fn is_local(&self, p: &ast::PathExpr) -> bool {
        let name = p.path().filter(|p| p.qualifier().is_none()).and_then(|p| p.segment()).and_then(|s| s.name_ref());
        name.is_some_and(|n| matches!(self.local(bare(n.text()), p.syntax()), Local::Is(_)))
    }

    /// The type of the variable `name` at the node that this is about.
    pub(in crate::syntax) fn variable(&self, name: &str) -> Ty {
        match self.local(name, &self.at) {
            Local::Is(ty) => ty,
            Local::Not => Ty::Unknown,
        }
    }

    fn path_value(&self, p: &ast::PathExpr) -> Ty {
        let Some(path) = p.path() else { return Ty::Unknown };
        if path.qualifier().is_some() {
            return match self.exact {
                Some(_) if is_float_constant(&path) => Ty::Float,
                Some(_) if self.is_method(&path, p.syntax()) => Ty::Fn,
                Some(_) => self.integer_constant(&path),
                None => Ty::Unknown,
            };
        }
        let Some(name) = path.segment().and_then(|s| s.name_ref()).map(|n| bare(n.text()).to_string()) else { return Ty::Unknown };
        if name == "None" {
            return if self.is_prelude("None") { Ty::Option(Box::new(Ty::Unknown)) } else { Ty::Unknown };
        }
        if name.starts_with(|c: char| c.is_uppercase()) {
            return self.constant(&name);
        }
        match self.local(&name, p.syntax()) {
            Local::Is(ty) => ty,
            Local::Not => match self.constant(&name) {
                Ty::Unknown if self.exact.is_some() && self.is_function(&name, p.syntax()) => Ty::Fn,
                found => found,
            },
        }
    }

    /// The type of a constant that std has on each integer: `u8::MAX`.
    fn integer_constant(&self, path: &ast::Path) -> Ty {
        let names = path_names(path).unwrap_or_default();
        let (ty, name) = match names.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
            [ty, name] if !self.facts.declares_type(ty) => (*ty, *name),
            ["std" | "core", ty, name @ ("MAX" | "MIN")] => (*ty, *name),
            _ => return Ty::Unknown,
        };
        match (sign_of(ty), name) {
            (Some(sign), "MAX" | "MIN") => Ty::Int(sign),
            (Some(_), "BITS") => Ty::Int(Sign::Unsigned),
            _ => Ty::Unknown,
        }
    }

    /// Is `path` that of a function of a type of the file: `S::f`?
    fn is_method(&self, path: &ast::Path, at: &SyntaxNode) -> bool {
        let of = path.qualifier().and_then(|q| self.type_of_path(&q, at));
        let name = path.segment().and_then(|s| s.name_ref());
        matches!((of, name), (Some(Ty::Adt(adt)), Some(name)) if !self.methods_of(&adt, bare(name.text())).is_empty())
    }

    /// Is `name` that of a function of the module or the block around `at`?
    fn is_function(&self, name: &str, at: &SyntaxNode) -> bool {
        let is_it = |n: SyntaxNode| ast::Fn::cast(n).and_then(|f| f.name()).is_some_and(|n| bare(n.text()) == name);
        around(at, self.outside)
            .iter()
            .take_while(|n| n.kind() != SyntaxKind::MODULE)
            .filter(|n| matches!(n.kind(), SyntaxKind::STMT_LIST | SyntaxKind::ITEM_LIST | SyntaxKind::SOURCE_FILE))
            .any(|scope| scope.children().any(is_it))
    }

    /// The type of a `const` or `static` of this name that the file has one of.
    fn constant(&self, name: &str) -> Ty {
        match self.facts.defs.get(name).map(Vec::as_slice) {
            Some([one]) if matches!(one.kind(), SyntaxKind::CONST | SyntaxKind::STATIC) => {
                let ty = ast::Const::cast(one.clone()).and_then(|c| c.ty()).or_else(|| ast::Static::cast(one.clone()).and_then(|s| s.ty()));
                ty.map_or(Ty::Unknown, |t| self.about(one).ty(&t))
            }
            _ => Ty::Unknown,
        }
    }

    fn call(&self, c: &ast::CallExpr) -> Ty {
        let callee = match c.expr().and_then(super::super::idioms::peel_parens) {
            Some(ast::Expr::PathExpr(callee)) => callee,
            Some(ast::Expr::ClosureExpr(closure)) if self.exact.is_some() && closure.async_token().is_none() => {
                return closure.body().map_or(Ty::Unknown, |body| self.expr(&body));
            }
            _ => return Ty::Unknown,
        };
        let Some(path) = callee.path() else { return Ty::Unknown };
        let node = c.syntax();
        let names = path_names(&path);
        let Some(names) = names else { return Ty::Unknown };
        // Those of `std::mem`, by any import, or by the prelude since Rust 1.80.
        if self.exact.is_some()
            && names.last().is_some_and(|n| {
                matches!(n.as_str(), "align_of" | "align_of_val" | "size_of" | "size_of_val") && !self.facts.defs.contains_key(n)
            })
        {
            return Ty::Int(Sign::Unsigned);
        }
        match names.as_slice() {
            [one] => match one.as_str() {
                "Some" if self.is_prelude("Some") => {
                    Ty::Option(Box::new(c.arg_list().and_then(|l| l.args().next()).map_or(Ty::Unknown, |a| self.expr(&a))))
                }
                "Ok" if self.is_prelude("Ok") => {
                    Ty::Result(Box::new(c.arg_list().and_then(|l| l.args().next()).map_or(Ty::Unknown, |a| self.expr(&a))))
                }
                "Err" if self.is_prelude("Err") => Ty::Result(Box::new(Ty::Unknown)),
                name if name.starts_with(|ch: char| ch.is_uppercase()) => {
                    if self.facts.adt(name).is_some_and(|d| d.kind() == SyntaxKind::STRUCT) {
                        Ty::Adt(name.to_string())
                    } else {
                        Ty::Unknown
                    }
                }
                name => self.free_function(name, node),
            },
            _ => self.associated_function(&path, &names, node),
        }
    }

    /// The type that the function `name` of the module around `at` (or of a block around it) returns, when the file has one with a written return type.
    fn free_function(&self, name: &str, at: &SyntaxNode) -> Ty {
        self.agree(&self.functions(name, at))
    }

    /// The functions called `name` of the module around `at`, or of a block around it.
    pub(in crate::syntax) fn functions(&self, name: &str, at: &SyntaxNode) -> Vec<ast::Fn> {
        // A binding of the name hides any function of it.
        if !matches!(self.about(at).local(name, at), Local::Not) {
            return Vec::new();
        }
        for scope in around(at, self.outside) {
            if matches!(scope.kind(), SyntaxKind::STMT_LIST | SyntaxKind::ITEM_LIST | SyntaxKind::SOURCE_FILE) {
                let found: Vec<ast::Fn> =
                    scope.children().filter_map(ast::Fn::cast).filter(|f| f.name().is_some_and(|n| bare(n.text()) == name)).collect();
                if !found.is_empty() {
                    return found;
                }
            }
        }
        Vec::new()
    }

    /// The return type that all of `functions` write, or `Unknown`.
    fn agree(&self, functions: &[ast::Fn]) -> Ty {
        let mut types = functions.iter().map(|f| self.returned(f));
        let first = types.next().unwrap_or(Ty::Unknown);
        if types.all(|t| t == first) { first } else { Ty::Unknown }
    }

    /// What `function` returns, as it writes it.
    pub(in crate::syntax) fn returned(&self, function: &ast::Fn) -> Ty {
        if function.async_token().is_some() {
            return Ty::Unknown;
        }
        function.ret_type().and_then(|r| r.ty()).map_or(Ty::Unknown, |t| self.about(function.syntax()).ty(&t).of_another_item())
    }

    /// The methods of the file named `name` of the type `adt`.
    pub(in crate::syntax) fn methods_of(&self, adt: &str, name: &str) -> Vec<ast::Fn> {
        let impls = self.facts.impls.get(adt).map_or(&[][..], Vec::as_slice);
        impls
            .iter()
            .flat_map(|i| i.assoc_item_list().into_iter().flat_map(|l| l.assoc_items()))
            .filter_map(|item| match item {
                ast::AssocItem::Fn(f) => Some(f),
                _ => None,
            })
            .filter(|f| f.name().is_some_and(|n| bare(n.text()) == name))
            .collect()
    }

    fn associated_function(&self, path: &ast::Path, names: &[String], at: &SyntaxNode) -> Ty {
        let Some(last) = names.last() else { return Ty::Unknown };
        if let (Some(qualifier), 2) = (path.qualifier(), names.len()) {
            // `Self::f`, `Foo::f`.
            if let Some(Ty::Adt(adt)) = self.type_of_path(&qualifier, at) {
                let found = self.methods_of(&adt, last);
                return if found.is_empty() { Ty::Unknown } else { self.agree(&found) };
            }
            // `u32::from_str_radix(..)`.
            if is_prim_name(&names[0])
                && !self.facts.declares(&names[0])
                && !(self.exact.is_some() && (is_float_name(&names[0]) || sign_of(&names[0]).is_some()))
            {
                return if last == "from_str_radix" { Ty::Result(Box::new(Ty::Prim)) } else { Ty::Unknown };
            }
        }
        if self.exact.is_some()
            && let Some(made) = path.qualifier().and_then(|q| self.type_of_path(&q, at)).and_then(|on| self.made(on, last, at))
        {
            return made;
        }
        let is_null = |p: &[String]| matches!(p, [_, of, name] if of == "ptr" && matches!(name.as_str(), "null" | "null_mut"));
        let wanted = |p: &[String]| std_function(p).is_some() || (self.pointers && is_null(p));
        match std_path(path, Ns::Type, at, self.outside, &wanted) {
            Some(full) if self.pointers && is_null(&full) => Ty::Raw,
            Some(full) => std_function(&full).unwrap_or(Ty::Unknown),
            None => Ty::Unknown,
        }
    }

    /// What the function `name` of the type `on` of std's gives in the call `at`, for those that give a value of the type itself.
    fn made(&self, on: Ty, name: &str, at: &SyntaxNode) -> Option<Ty> {
        let first = || ast::CallExpr::cast(at.clone()).and_then(|c| c.arg_list()?.args().next()).map_or(Ty::Unknown, |a| self.expr(&a));
        match (on, name) {
            (on @ (Ty::Bag(_) | Ty::String | Ty::Vec(_) | Ty::Keyed(..)), "default" | "from" | "from_iter" | "new" | "with_capacity")
            | (on @ Ty::Int(_), "from" | "from_be_bytes" | "from_le_bytes" | "from_ne_bytes" | "pow")
            | (on @ Ty::Owner(_, Pointer::Arc | Pointer::Box | Pointer::Rc), "default" | "from") => Some(on),
            (Ty::Owner(inner, pointer @ (Pointer::Arc | Pointer::Box | Pointer::Rc)), "new") => {
                Some(Ty::Owner(if *inner == Ty::Unknown { Box::new(first()) } else { inner }, pointer))
            }
            // What it is given may be a pointer around the one that is cloned: the guard in `Arc::clone(&a.lock().unwrap())`.
            (Ty::Owner(inner, pointer @ (Pointer::Arc | Pointer::Rc)), "clone") => match first().peeled() {
                given @ Ty::Owner(_, of) if of == pointer => Some(given),
                _ => Some(Ty::Owner(inner, pointer)),
            },
            (Ty::Owner(_, Pointer::Arc | Pointer::Rc), "downgrade") | (Ty::Weak, "clone" | "default" | "new") => Some(Ty::Weak),
            (Ty::Float, "from" | "from_bits") => Some(Ty::Float),
            (Ty::NonZero, "new") => Some(Ty::Option(Box::new(Ty::NonZero))),
            (Ty::NonZero, "from" | "new_unchecked") => Some(Ty::NonZero),
            (on @ Ty::Int(_), "from_str_radix" | "try_from") => Some(Ty::Result(Box::new(on))),
            _ => None,
        }
    }

    /// What `on.name(..)` gives, for the methods that only [`Cx::exact`] knows.
    fn exact_method(&self, on: &Ty, name: &str, m: &ast::MethodCallExpr) -> Option<Ty> {
        let count = m.arg_list().map_or(0, |l| l.args().count());
        let is_own = || self.facts.defs.contains_key(name);
        match (on, name, count) {
            // Of a type with a `Display`, or of one with a method of that name, which gives the same.
            (_, "to_string", 0) if !is_own() => Some(Ty::String),
            (
                Ty::Str | Ty::String,
                "repeat" | "replace" | "replacen" | "to_ascii_lowercase" | "to_ascii_uppercase" | "to_lowercase" | "to_uppercase",
                _,
            ) => Some(Ty::String),
            (Ty::Str | Ty::String, "trim_end_matches" | "trim_matches" | "trim_start_matches", 1) => {
                Some(Ty::Ref(Box::new(Ty::Str), false))
            }
            (Ty::Str | Ty::String, "strip_prefix" | "strip_suffix", 1) => Some(Ty::Option(Box::new(Ty::Ref(Box::new(Ty::Str), false)))),
            (Ty::Owner(_, Pointer::Arc | Pointer::Box | Pointer::Rc) | Ty::Bag(_) | Ty::Iter(_) | Ty::Weak, "clone", 0) => Some(on.clone()),
            (Ty::Keyed(of, _), "get" | "get_mut", 1) => Some(Ty::Option(Box::new(Ty::Ref(of.clone(), name == "get_mut")))),
            (Ty::Slice(of) | Ty::Vec(of) | Ty::Array(of, _), "first" | "last", 0) => Some(Ty::Option(Box::new(Ty::Ref(of.clone(), false)))),
            (Ty::Float, name, _) if FLOAT_METHODS.contains(&name) => Some(Ty::Float),
            (Ty::Int(_), name, _) if INTEGER_METHODS.contains(&name) => Some(on.clone()),
            (
                Ty::Int(_),
                "count_ones" | "count_zeros" | "leading_zeros" | "trailing_zeros" | "ilog2" | "ilog10" | "unsigned_abs" | "abs_diff",
                _,
            ) => Some(Ty::Int(Sign::Unsigned)),
            (Ty::Int(_), "checked_add" | "checked_sub" | "checked_mul" | "checked_div" | "checked_rem", 1) => {
                Some(Ty::Option(Box::new(on.clone())))
            }
            // A guess, which `arithmetic::gap` names: that of a type that isn't known may be another.
            (
                _,
                "addr" | "as_micros" | "as_millis" | "as_nanos" | "as_secs" | "capacity" | "len" | "subsec_micros" | "subsec_millis"
                | "subsec_nanos",
                0,
            ) if !is_own() => Some(Ty::Int(Sign::Unsigned)),
            (_, "as_secs_f32" | "as_secs_f64", 0) if !is_own() => Some(Ty::Float),
            _ => None,
        }
    }

    /// What `on.name(..)` gives where one of the two is an iterator. `is_lent` says that `on` is behind a reference.
    fn iterated(&self, on: &Ty, is_lent: bool, name: &str, m: &ast::MethodCallExpr) -> Option<Ty> {
        let is_hashed = matches!(on, Ty::Keyed(_, Keys::HashMap) | Ty::Bag(Bag::HashSet));
        match (on, name) {
            (Ty::Iter(_), "by_ref" | "into_iter") => Some(on.clone()),
            (Ty::Iter(_), name) if ADAPTERS.contains(&name) => Some(Ty::Iter(false)),
            (Ty::Iter(_), "last" | "max" | "max_by" | "max_by_key" | "min" | "min_by" | "min_by_key" | "reduce") => {
                Some(Ty::Option(Box::new(Ty::Unknown)))
            }
            (Ty::Iter(_), "position" | "rposition") => Some(Ty::Option(Box::new(Ty::Int(Sign::Unsigned)))),
            // A pointer has no such method of its own.
            (Ty::Owner(inner, _), "drain" | "iter" | "iter_mut" | "keys" | "values" | "values_mut") if **inner != Ty::Unknown => {
                self.iterated(&inner.clone().peeled(), true, name, m)
            }
            (Ty::Keyed(..) | Ty::Bag(_), "into_iter") => Some(Ty::Iter(is_hashed && is_lent)),
            (Ty::Keyed(..) | Ty::Bag(_), "drain" | "iter" | "iter_mut") | (Ty::Keyed(..), "keys" | "values" | "values_mut") => {
                Some(Ty::Iter(is_hashed))
            }
            (Ty::Keyed(..), "into_keys" | "into_values")
            | (Ty::Bag(_), "difference" | "intersection" | "symmetric_difference" | "union")
            | (
                Ty::Slice(_) | Ty::Vec(_) | Ty::Array(..),
                "chunks" | "chunks_exact" | "drain" | "into_iter" | "iter" | "iter_mut" | "rchunks" | "split" | "windows",
            )
            | (
                Ty::Str | Ty::String,
                "bytes"
                | "char_indices"
                | "chars"
                | "lines"
                | "match_indices"
                | "matches"
                | "rsplit"
                | "rsplitn"
                | "split"
                | "split_ascii_whitespace"
                | "split_inclusive"
                | "split_terminator"
                | "split_whitespace"
                | "splitn",
            )
            | (Ty::Option(_) | Ty::Result(_), "into_iter" | "iter" | "iter_mut") => Some(Ty::Iter(false)),
            // A guess, which `shortcuts::gap` names: that of a type that isn't known may be no iterator.
            (Ty::Named | Ty::Param(_) | Ty::Unknown, "char_indices" | "chars" | "into_iter" | "iter" | "iter_mut" | "lines")
                if m.arg_list().is_none_or(|l| l.args().next().is_none()) && !self.facts.defs.contains_key(name) =>
            {
                Some(Ty::Iter(false))
            }
            _ => None,
        }
    }

    fn method(&self, m: &ast::MethodCallExpr) -> Ty {
        let (Some(receiver), Some(name)) = (m.receiver(), m.name_ref()) else { return Ty::Unknown };
        let name = bare(name.text()).to_string();
        let given = self.expr(&receiver);
        let is_lent = matches!(given, Ty::Ref(..));
        let mut on = given.peeled();
        if self.pointers
            && matches!(on, Ty::Str | Ty::String | Ty::Slice(_) | Ty::Array(..) | Ty::Vec(_))
            && matches!(name.as_str(), "as_ptr" | "as_mut_ptr")
        {
            return Ty::Raw;
        }
        if self.exact.is_some()
            && let Some(found) = self.exact_method(&on, &name, m).or_else(|| self.iterated(&on, is_lent, &name, m))
        {
            return found;
        }
        // Neither a pointer nor a guard has a `get` or a `lock` of its own.
        while matches!(name.as_str(), "get" | "get_mut" | "first" | "join" | "last" | "lock" | "read" | "to_path_buf" | "write")
            && let Ty::Owner(inner, _) = on
        {
            on = inner.peeled();
        }
        match on {
            Ty::Lock(inner) if matches!(name.as_str(), "lock" | "read" | "write") => Ty::Result(Box::new(Ty::Owner(inner, Pointer::Guard))),
            Ty::Option(inner) => option_method(&name, &inner),
            Ty::Result(inner) => result_method(&name, &inner),
            Ty::Sure(inner) => match result_method(&name, &inner) {
                Ty::Result(inner) if matches!(name.as_str(), "cloned" | "copied" | "clone") => Ty::Sure(inner),
                // The error of `as_ref` is a reference, which clippy takes for one that can be.
                on @ Ty::Result(_) if matches!(name.as_str(), "as_ref" | "as_mut") => on,
                Ty::Result(_) => Ty::Unknown,
                other => other,
            },
            on @ (Ty::Str | Ty::String | Ty::Slice(_) | Ty::Array(..) | Ty::Vec(_) | Ty::Keyed(..)) => part_method(&name, on),
            Ty::OpenOptions => match name.as_str() {
                "open" => Ty::Result(Box::new(Ty::File)),
                "clone" => Ty::OpenOptions,
                "read" | "write" | "append" | "truncate" | "create" | "create_new" | "mode" | "custom_flags" | "share_mode"
                | "access_mode" | "attributes" | "security_qos_flags" => Ty::Ref(Box::new(Ty::OpenOptions), true),
                _ => Ty::Unknown,
            },
            Ty::File => match name.as_str() {
                "metadata" => Ty::Result(Box::new(Ty::Metadata)),
                "try_clone" => Ty::Result(Box::new(Ty::File)),
                _ => Ty::Unknown,
            },
            Ty::DirEntry if name == "file_type" => Ty::Result(Box::new(Ty::FileType)),
            Ty::Metadata if name == "permissions" => Ty::Permissions,
            Ty::Metadata if name == "file_type" => Ty::FileType,
            // Taken for that of a `DirEntry`. A guess, which `std_values::gap` names: another type's may give something else.
            Ty::Unknown | Ty::Named if self.guesses_file_types && name == "file_type" && !self.facts.defs.contains_key("file_type") => {
                Ty::Result(Box::new(Ty::FileType))
            }
            on @ (Ty::Path | Ty::PathBuf) => path_method(&name, &on),
            // A guess, which `pushes::gap` names: camino's `Utf8Path` has one too, which gives a `Utf8PathBuf`.
            Ty::Unknown if name == "to_path_buf" && !self.facts.defs.contains_key("to_path_buf") => Ty::PathBuf,
            Ty::Adt(adt) => {
                let found = self.methods_of(&adt, &name);
                if found.is_empty() { Ty::Unknown } else { self.agree(&found) }
            }
            _ => Ty::Unknown,
        }
    }

    fn field(&self, f: &ast::FieldExpr) -> Ty {
        let (Some(base), Some(name)) = (f.expr(), f.name_ref()) else { return Ty::Unknown };
        let mut on = self.expr(&base).peeled();
        // The fields of a pointer or a guard are std's own, and private.
        while let Ty::Owner(inner, _) = on {
            // The `T` of a `MutexGuard<'_, T>` that a function of the file gives.
            on = if *inner == Ty::Named { Ty::Unknown } else { inner.peeled() };
        }
        if on == Ty::Unknown {
            on = self.guarded(&base);
        }
        let Ty::Adt(adt) = on else { return Ty::Unknown };
        let Some(def) = self.facts.adt(&adt).and_then(|d| ast::Struct::cast(d.clone())) else { return Ty::Unknown };
        let name = name.text();
        let written = match def.field_list() {
            Some(ast::FieldList::RecordFieldList(list)) => {
                list.fields().find(|field| field.name().is_some_and(|n| bare(n.text()) == name)).and_then(|field| field.ty())
            }
            Some(ast::FieldList::TupleFieldList(list)) => {
                name.parse::<usize>().ok().and_then(|i| list.fields().nth(i)).and_then(|field| field.ty())
            }
            None => None,
        };
        written.map_or(Ty::Unknown, |t| self.about(def.syntax()).ty(&t).of_another_item())
    }

    /// What the lock guards that is the one argument of the call `base`, of a function whose result nothing here settles:
    /// `lock(&self.inner)`, with a `lock` of another file that gives the guard. Its caller asks for a field that the guarded
    /// struct has, which a result of another type would only have by chance.
    fn guarded(&self, base: &ast::Expr) -> Ty {
        let Some(ast::Expr::CallExpr(call)) = super::super::idioms::peel_parens(base.clone()) else { return Ty::Unknown };
        let Some(ast::Expr::PathExpr(_)) = call.expr() else { return Ty::Unknown };
        let mut arguments = call.arg_list().into_iter().flat_map(|l| l.args());
        let (Some(one), None) = (arguments.next(), arguments.next()) else { return Ty::Unknown };
        match self.expr(&one) {
            Ty::Ref(lock, false) => match lock.peeled() {
                Ty::Lock(inner) => *inner,
                _ => Ty::Unknown,
            },
            _ => Ty::Unknown,
        }
    }

    // ---- written types

    /// The type that `ty` writes.
    pub(in crate::syntax) fn ty(&self, ty: &ast::Type) -> Ty {
        if !self.spend() {
            return Ty::Unknown;
        }
        match ty {
            ast::Type::ParenType(p) => p.ty().map_or(Ty::Unknown, |t| self.ty(&t)),
            ast::Type::RefType(r) => r.ty().map_or(Ty::Unknown, |t| Ty::Ref(Box::new(self.ty(&t)), r.mut_token().is_some())),
            ast::Type::PathType(p) => {
                let Some(path) = p.path() else { return Ty::Unknown };
                self.type_of_path(&path, p.syntax()).unwrap_or_else(|| self.unsettled(&path))
            }
            ast::Type::SliceType(s) => Ty::Slice(Box::new(s.ty().map_or(Ty::Unknown, |t| self.ty(&t)))),
            ast::Type::ArrayType(a) => {
                Ty::Array(Box::new(a.ty().map_or(Ty::Unknown, |t| self.ty(&t))), self.length(a.const_arg().and_then(|c| c.expr())))
            }
            ast::Type::NeverType(_) => Ty::Never,
            ast::Type::FnPtrType(_) if self.exact.is_some() => Ty::Fn,
            ast::Type::PtrType(_) if self.pointers => Ty::Raw,
            ast::Type::TupleType(t) if self.pointers => Ty::Tuple(t.fields().map(|t| self.ty(&t)).collect()),
            ast::Type::DynTraitType(_) | ast::Type::FnPtrType(_) | ast::Type::ImplTraitType(_) | ast::Type::TupleType(_) => Ty::Named,
            _ => Ty::Unknown,
        }
    }

    fn length(&self, written: Option<ast::Expr>) -> Length {
        let Some(written) = written else { return Length::Unknown };
        match (self.number(&written), &written) {
            (Some(n), _) => Length::Is(n),
            (None, ast::Expr::PathExpr(p)) if self.file_constant(p).is_some() => Length::Some,
            _ => Length::Unknown,
        }
    }

    /// The value of `e` when it is a literal integer, or a constant of the file that is set to one.
    pub(in crate::syntax) fn number(&self, e: &ast::Expr) -> Option<u128> {
        let value = match e {
            ast::Expr::PathExpr(p) if !self.is_local(p) => self.file_constant(p)?.body()?,
            e => e.clone(),
        };
        let ast::Expr::Literal(literal) = value else { return None };
        match literal.kind() {
            ast::LiteralKind::IntNumber(n) => n.value().ok(),
            _ => None,
        }
    }

    /// The constant that the bare name `p` is of, when it is the one thing of that name in the file.
    fn file_constant(&self, p: &ast::PathExpr) -> Option<ast::Const> {
        let names = p.path().and_then(|p| path_names(&p))?;
        // `Self::N` may be a trait's.
        let [name] = names.as_slice() else { return None };
        let facts = &self.facts;
        let Some([one]) = facts.defs.get(name).map(Vec::as_slice) else { return None };
        ast::Const::cast(one.clone()).filter(|_| !facts.generics.contains(name) && !facts.foreign.contains(name))
    }

    /// What the constant of the file that `p` names is set to.
    pub(in crate::syntax) fn constant_value(&self, p: &ast::PathExpr) -> Option<ast::Expr> {
        self.file_constant(p)?.body()
    }

    /// What is known of a type by a name that isn't settled: only that an alias of an `Option` or a `Result` is called so.
    fn unsettled(&self, path: &ast::Path) -> Ty {
        let last = path.segment().and_then(|s| s.name_ref()).map_or_default(|n| bare(n.text()).to_string());
        // `Self::Item` and `T::Output` may be anything.
        let projected =
            path.qualifier().is_some() && path_names(path).is_none_or(|n| n[0] == "Self" || self.facts.generics.contains(&n[0]));
        let may_wrap = last.is_empty() || last == "Self" || projected || last.ends_with("Option") || last.ends_with("Result");
        // An alias of the file with parameters, or two under `cfg`s.
        let alias = self.facts.defs.get(&last).is_some_and(|d| d.iter().any(|d| d.kind() == SyntaxKind::TYPE_ALIAS));
        if may_wrap || alias || path.segment().is_none_or(|s| s.type_anchor().is_some()) { Ty::Unknown } else { Ty::Named }
    }

    /// The type that `path`, of a struct's pattern, names.
    pub(in crate::syntax) fn named(&self, path: &ast::Path) -> Option<Ty> {
        self.type_of_path(path, path.syntax())
    }

    /// Is there an `impl Drop for` the type `adt` of the file? `None` where a `cfg` may leave it out.
    pub(in crate::syntax) fn has_a_drop(&self, adt: &str) -> Option<bool> {
        let of_drop = |i: &&ast::Impl| matches!(i.trait_(), Some(ast::Type::PathType(p)) if p.path().and_then(|p| p.segment()?.name_ref()).is_some_and(|n| n.text() == "Drop"));
        let Some(found) = self.facts.impls.get(adt).and_then(|all| all.iter().find(of_drop)) else { return Some(false) };
        (!crate::source::own_attrs(found.syntax()).any(|a| a.starts_with("cfg"))).then_some(true)
    }

    /// Is the type `adt` of the file a `Copy`? `None` where a parameter or a `cfg` decides it.
    pub(in crate::syntax) fn is_a_copy(&self, adt: &str) -> Option<bool> {
        self.has_a_trait(adt, "Copy")
    }

    /// Has the type `adt` of the file the trait of std's called `name`, one that can be derived? `None` where a parameter or a `cfg` decides it.
    pub(in crate::syntax) fn has_a_trait(&self, adt: &str, name: &str) -> Option<bool> {
        let item = self.facts.adt(adt)?;
        let is_it = |i: &&ast::Impl| matches!(i.trait_(), Some(ast::Type::PathType(p)) if p.path().and_then(|p| p.segment()?.name_ref()).is_some_and(|n| n.text() == name));
        let attributes: Vec<String> = crate::source::own_attrs(item).collect();
        let names_it = |a: &String| a.split(|c: char| !c.is_alphanumeric() && c != '_').any(|word| word == name);
        let is_derived = attributes.iter().any(|a| a.starts_with("derive(") && names_it(a));
        let written = self.facts.impls.get(adt).and_then(|all| all.iter().find(is_it));
        if !is_derived && written.is_none() {
            return if attributes.iter().any(names_it) { None } else { Some(false) };
        }
        let is_generic = ast::AnyHasGenericParams::cast(item.clone()).is_some_and(|i| i.generic_param_list().is_some());
        let is_under_a_cfg = written.is_some_and(|i| crate::source::own_attrs(i.syntax()).any(|a| a.starts_with("cfg")));
        (!is_generic && !is_under_a_cfg).then_some(true)
    }

    /// The type that the path `path`, written in a type's place at `at`, names.
    fn type_of_path(&self, path: &ast::Path, at: &SyntaxNode) -> Option<Ty> {
        let names = path_names(path)?;
        let last = names.last()?.clone();
        let segment = path.segment()?;
        let argument = |i: usize| -> Ty {
            let list = segment.generic_arg_list();
            let types = list.into_iter().flat_map(|l| l.generic_args()).filter_map(|a| match a {
                ast::GenericArg::TypeArg(t) => t.ty(),
                _ => None,
            });
            types.into_iter().nth(i).map_or(Ty::Unknown, |t| self.about(at).ty(&t))
        };
        let has_arguments = segment.generic_arg_list().is_some();
        if self.facts.generics.contains(&names[0]) {
            return (self.exact.is_some() && names.len() == 1).then_some(Ty::Param(last));
        }
        if names.len() == 1 {
            let name = last.as_str();
            if is_prim_name(name) && !self.facts.declares_type(name) {
                return Some(self.plain(name));
            }
            if name == "str" && !self.facts.declares(name) {
                return Some(Ty::Str);
            }
            match name {
                "Self" => return self.self_type(at),
                "Option" | "Result" => return self.wrapper(name, has_arguments, &argument),
                "File" | "FileType" | "OpenOptions" | "Metadata" | "Path" | "PathBuf" | "Permissions" => {
                    let wanted = |p: &[String]| std_type(p).is_some();
                    return std_path(path, Ns::Type, at, self.outside, &wanted).and_then(|p| std_type(&p));
                }
                // One of the file's own is an [`Ty::Adt`].
                "DirEntry" if !self.facts.defs.contains_key(name) => {
                    let wanted = |p: &[String]| std_type(p).is_some();
                    return std_path(path, Ns::Type, at, self.outside, &wanted).and_then(|p| std_type(&p));
                }
                "Box" | "String" | "Vec" if !self.facts.declares(name) => return container(name, &argument),
                _ => {}
            }
            if self.facts.adt(name).is_some() {
                return Some(Ty::Adt(name.to_string()));
            }
            if let Some(found) = self.std_container(path, &argument, at) {
                return Some(found);
            }
            // A type alias of the file with no parameters, which is the type that it names.
            if let Some([one]) = self.facts.defs.get(name).map(Vec::as_slice)
                && let Some(alias) = ast::TypeAlias::cast(one.clone())
                && alias.generic_param_list().is_none()
                && !self.facts.foreign.contains(name)
            {
                return alias.ty().map(|t| self.about(one).ty(&t));
            }
            return None;
        }
        if let Some(found) = self.std_container(path, &argument, at) {
            return Some(found);
        }
        // A path through modules: the `Option` or the `Result` of one, or a type of `std::fs`.
        if names[0] == "Self" || self.facts.adt(&names[0]).is_some() {
            return None;
        }
        match last.as_str() {
            "Option" | "Result" => {
                // `std::option::Option`, `io::Result<T>`, `anyhow::Result<T>`: the module is not a type of the file.
                if last == "Result" && !has_arguments && !matches!(names[names.len() - 2].as_str(), "io" | "fmt") {
                    return None;
                }
                Some(wrapped(&last, &argument))
            }
            "DirEntry" | "File" | "FileType" | "OpenOptions" | "Metadata" | "Path" | "PathBuf" | "Permissions" => {
                let wanted = |p: &[String]| std_type(p).is_some();
                std_path(path, Ns::Type, at, self.outside, &wanted).and_then(|p| std_type(&p))
            }
            _ => None,
        }
    }

    /// A type of std's that isn't in its prelude, by its path or an import, or one that is, by its path.
    fn std_container(&self, path: &ast::Path, argument: &dyn Fn(usize) -> Ty, at: &SyntaxNode) -> Option<Ty> {
        let last = path.segment()?.name_ref()?;
        // Most types are no container, and need no look at the imports; a new name for one isn't followed, but for [`Cx::exact`].
        if self.exact.is_none() {
            CONTAINERS.iter().find(|(_, name)| *name == last.text())?;
        }
        let is_more = |b: &str, c: &str| {
            self.exact.is_some()
                && (matches!(
                    (b, c),
                    ("ops", "Range") | ("rc" | "sync", "Weak") | ("collections", "BTreeSet" | "BinaryHeap" | "HashSet" | "LinkedList")
                ) || (b == "num" && c.starts_with("NonZero")))
        };
        // `alloc` has the same types under the same names.
        let is_one = |p: &[String]| matches!(p, [a, b, .., c] if matches!(a.as_str(), "std" | "alloc") && (CONTAINERS.contains(&(b, c)) || is_more(b, c)));
        let found = std_path(path, Ns::Type, at, self.outside, &is_one).filter(|p| is_one(p))?;
        match found.last()?.as_str() {
            "BTreeSet" => Some(Ty::Bag(Bag::BTreeSet)),
            "BinaryHeap" => Some(Ty::Bag(Bag::BinaryHeap)),
            "HashSet" => Some(Ty::Bag(Bag::HashSet)),
            "LinkedList" => Some(Ty::Bag(Bag::LinkedList)),
            // Of the iterators it is the one with fields, `start` and `end`, that are `pub`.
            "Range" => Some(Ty::Iter(false)),
            "Weak" => Some(Ty::Weak),
            name if name.starts_with("NonZero") => Some(Ty::NonZero),
            name => container(name, argument),
        }
    }

    /// `Option<..>` or `Result<..>`, written bare: those of the prelude unless the file means something else by the name.
    fn wrapper(&self, name: &str, has_arguments: bool, argument: &dyn Fn(usize) -> Ty) -> Option<Ty> {
        match self.facts.defs.get(name).map(Vec::as_slice) {
            // The file's own `type Result<T> = ..`: what it names is what is written there.
            Some([one]) if one.kind() == SyntaxKind::TYPE_ALIAS => {
                let alias = ast::TypeAlias::cast(one.clone())?;
                match self.about(one).ty(&alias.ty()?) {
                    t @ (Ty::Option(_) | Ty::Result(_) | Ty::Sure(_)) => Some(t),
                    _ => None,
                }
            }
            Some(_) => None,
            None if self.facts.foreign.contains(name) => {
                // `use anyhow::Result;`, `use crate::Result;`: an alias of std's with a parameter, as it is written.
                (name == "Result" && has_arguments).then(|| wrapped(name, argument))
            }
            None => Some(wrapped(name, argument)),
        }
    }

    /// The type of the `impl` around `at`.
    fn self_type(&self, at: &SyntaxNode) -> Option<Ty> {
        let imp = at.ancestors().find(|n| n.kind() == SyntaxKind::IMPL).and_then(ast::Impl::cast)?;
        let ty = imp.self_ty()?;
        // `impl Self`-free: the type the `impl` is for.
        if matches!(&ty, ast::Type::PathType(p) if p.path().is_some_and(|p| path_names(&p).is_some_and(|n| n == ["Self"]))) {
            return None;
        }
        Some(self.about(imp.syntax()).ty(&ty))
    }

    // ---- locals

    /// The type of the local `name`, used at `at`.
    fn local(&self, name: &str, at: &SyntaxNode) -> Local {
        let chain = around(at, self.outside);
        for (i, node) in chain.iter().enumerate() {
            let child = i.checked_sub(1).map(|j| &chain[j]).filter(|c| c.parent().as_ref() == Some(node));
            match node.kind() {
                SyntaxKind::STMT_LIST => {
                    let Some(child) = child else { continue };
                    let before = node.children().filter(|s| s.text_range().end() <= child.text_range().start()).collect::<Vec<_>>();
                    for stmt in before.into_iter().rev() {
                        if let Some(found) = ast::LetStmt::cast(stmt).and_then(|l| self.let_binding(&l, name)) {
                            return Local::Is(found);
                        }
                    }
                }
                SyntaxKind::CLOSURE_EXPR => {
                    if let Some(closure) = ast::ClosureExpr::cast(node.clone())
                        && child.is_some_and(|c| c.kind() != SyntaxKind::PARAM_LIST)
                        && let Some(list) = closure.param_list()
                        && let Some(found) = list.params().find_map(|p| self.param_binding(&p, name))
                    {
                        return Local::Is(if found == Ty::Unknown { self.about(node).given_to(&closure) } else { found });
                    }
                }
                SyntaxKind::FN => {
                    let Some(function) = ast::Fn::cast(node.clone()) else { return Local::Not };
                    if let Some(list) = function.param_list() {
                        if name == "self" {
                            if let Some(param) = list.self_param() {
                                return Local::Is(self.self_param(&param, node));
                            }
                        } else if let Some(found) = list.params().find_map(|p| self.param_binding(&p, name)) {
                            return Local::Is(found);
                        }
                    }
                    return Local::Not;
                }
                SyntaxKind::MATCH_ARM => {
                    if let Some(arm) = ast::MatchArm::cast(node.clone())
                        && child.is_some_and(|c| arm.pat().is_none_or(|p| p.syntax() != c))
                        && arm.pat().is_some_and(|p| binds(p.syntax(), name))
                    {
                        return Local::Is(Ty::Unknown);
                    }
                }
                SyntaxKind::IF_EXPR | SyntaxKind::WHILE_EXPR => {
                    // A `let` in the condition binds in what follows it; the `else` of an `if` doesn't see it.
                    let in_else = ast::IfExpr::cast(node.clone()).and_then(|i| i.else_branch()).is_some_and(|e| {
                        child.is_some_and(|c| match e {
                            ast::ElseBranch::Block(b) => b.syntax() == c,
                            ast::ElseBranch::IfExpr(i) => i.syntax() == c,
                        })
                    });
                    let condition = node.children().find(|c| ast::Expr::can_cast(c.kind()));
                    if !in_else
                        && condition.is_some_and(|c| c.descendants().filter(|d| d.kind() == SyntaxKind::LET_EXPR).any(|l| binds(&l, name)))
                    {
                        return Local::Is(Ty::Unknown);
                    }
                }
                SyntaxKind::FOR_EXPR => {
                    if let Some(f) = ast::ForExpr::cast(node.clone())
                        && child.is_some_and(|c| c.kind() == SyntaxKind::BLOCK_EXPR)
                        && let Some(pattern) = f.pat().filter(|p| binds(p.syntax(), name))
                    {
                        let is_whole = matches!(&pattern, ast::Pat::IdentPat(i) if i.pat().is_none() && i.ref_token().is_none());
                        let of = f.iterable().filter(|_| is_whole && self.exact.is_some());
                        return Local::Is(of.map_or(Ty::Unknown, |e| self.about(node).counted_by(e)));
                    }
                }
                SyntaxKind::MODULE
                | SyntaxKind::IMPL
                | SyntaxKind::TRAIT
                | SyntaxKind::CONST
                | SyntaxKind::STATIC
                | SyntaxKind::SOURCE_FILE => {
                    return Local::Not;
                }
                _ => {}
            }
        }
        Local::Not
    }

    /// The type of what the range `e` gives, also from the back or by steps: `0..n`, `(0..n).rev()`.
    fn counted_by(&self, e: ast::Expr) -> Ty {
        match super::super::idioms::peel_parens(e) {
            Some(ast::Expr::RangeExpr(range)) => {
                let [start, end] = [ast::RangeItem::start(&range), ast::RangeItem::end(&range)].map(|e| e.map(|e| self.expr(&e)));
                match (start, end) {
                    (Some(a), Some(b)) => of_both(&a, &b),
                    (Some(a), None) if matches!(a, Ty::Int(_)) => a,
                    _ => Ty::Unknown,
                }
            }
            Some(ast::Expr::MethodCallExpr(m))
                if m.name_ref().is_some_and(|n| matches!(n.text(), "filter" | "rev" | "skip" | "step_by" | "take")) =>
            {
                m.receiver().map_or(Ty::Unknown, |r| self.counted_by(r))
            }
            _ => Ty::Unknown,
        }
    }

    /// The type of the one parameter of `closure`, a plain name, where it is called for each number of a range: `(0..n).map(|i| i / 2)`.
    fn given_to(&self, closure: &ast::ClosureExpr) -> Ty {
        let mut params = closure.param_list().into_iter().flat_map(|l| l.params());
        let (Some(one), None) = (params.next(), params.next()) else { return Ty::Unknown };
        let is_whole = matches!(one.pat(), Some(ast::Pat::IdentPat(i)) if i.pat().is_none() && i.ref_token().is_none());
        let call = closure.syntax().parent().and_then(ast::ArgList::cast).and_then(|l| ast::MethodCallExpr::cast(l.syntax().parent()?));
        let Some(call) = call.filter(|_| self.exact.is_some() && is_whole && one.ty().is_none()) else { return Ty::Unknown };
        let of = || call.receiver().map_or(Ty::Unknown, |r| self.counted_by(r));
        match call.name_ref().map(|n| bare(n.text()).to_string()).as_deref() {
            Some("all" | "any" | "filter_map" | "find_map" | "flat_map" | "for_each" | "map" | "map_while" | "position") => of(),
            Some("filter" | "find" | "inspect" | "partition" | "skip_while" | "take_while") => match of() {
                Ty::Unknown => Ty::Unknown,
                number => Ty::Ref(Box::new(number), false),
            },
            _ => Ty::Unknown,
        }
    }

    /// What the `let` `stmt` gives the name `name`, when it binds it.
    fn let_binding(&self, stmt: &ast::LetStmt, name: &str) -> Option<Ty> {
        let pat = stmt.pat()?;
        if !binds(pat.syntax(), name) {
            return None;
        }
        let simple = matches!(&pat, ast::Pat::IdentPat(i) if i.pat().is_none() && i.ref_token().is_none());
        if !simple {
            return Some(Ty::Unknown);
        }
        let about = self.about(stmt.syntax());
        Some(match (stmt.ty(), stmt.initializer()) {
            (Some(t), _) => about.ty(&t),
            (None, Some(init)) => about.expr(&init),
            (None, None) => Ty::Unknown,
        })
    }

    fn param_binding(&self, param: &ast::Param, name: &str) -> Option<Ty> {
        let pat = param.pat()?;
        if !binds(pat.syntax(), name) {
            return None;
        }
        let simple = matches!(&pat, ast::Pat::IdentPat(i) if i.pat().is_none() && i.ref_token().is_none());
        Some(match param.ty() {
            Some(t) if simple => self.about(param.syntax()).ty(&t),
            _ => Ty::Unknown,
        })
    }

    fn self_param(&self, param: &ast::SelfParam, function: &SyntaxNode) -> Ty {
        let about = self.about(function);
        if let Some(t) = param.ty() {
            return about.ty(&t);
        }
        match about.self_type(function) {
            Some(own) if param.amp_token().is_some() => Ty::Ref(Box::new(own), param.mut_token().is_some()),
            Some(own) => own,
            None => Ty::Unknown,
        }
    }
}

/// Std's `Option` or `Result` of the types that `argument` gives.
fn wrapped(name: &str, argument: &dyn Fn(usize) -> Ty) -> Ty {
    let inner = Box::new(argument(0));
    match name {
        "Option" => Ty::Option(inner),
        _ if argument(1) == Ty::Never => Ty::Sure(inner),
        _ => Ty::Result(inner),
    }
}

/// The types of std's that [`container`] knows: the module and the name.
const CONTAINERS: &[(&str, &str)] = &[
    ("borrow", "Cow"),
    ("boxed", "Box"),
    ("collections", "BTreeMap"),
    ("collections", "HashMap"),
    ("collections", "VecDeque"),
    ("convert", "Infallible"),
    ("rc", "Rc"),
    ("string", "String"),
    ("sync", "Arc"),
    ("sync", "Mutex"),
    ("sync", "MutexGuard"),
    ("sync", "RwLock"),
    ("sync", "RwLockReadGuard"),
    ("sync", "RwLockWriteGuard"),
    ("vec", "Vec"),
];

/// The type of std's called `name`, one of [`CONTAINERS`], of the types that `argument` gives.
fn container(name: &str, argument: &dyn Fn(usize) -> Ty) -> Option<Ty> {
    let pointer = |to| Ty::Owner(Box::new(argument(0)), to);
    Some(match name {
        "Arc" => pointer(Pointer::Arc),
        "Box" => pointer(Pointer::Box),
        "Cow" => pointer(Pointer::Cow),
        "Rc" => pointer(Pointer::Rc),
        "MutexGuard" | "RwLockReadGuard" | "RwLockWriteGuard" => pointer(Pointer::Guard),
        "BTreeMap" => Ty::Keyed(Box::new(argument(1)), Keys::BTreeMap),
        "HashMap" => Ty::Keyed(Box::new(argument(1)), Keys::HashMap),
        "VecDeque" => Ty::Keyed(Box::new(argument(0)), Keys::VecDeque),
        "Infallible" => Ty::Never,
        "Mutex" | "RwLock" => Ty::Lock(Box::new(argument(0))),
        "String" => Ty::String,
        "Vec" => Ty::Vec(Box::new(argument(0))),
        _ => return None,
    })
}

/// Does `pattern` bind the name `name`?
fn binds(pattern: &SyntaxNode, name: &str) -> bool {
    crate::work::counted(pattern.descendants()).filter_map(ast::IdentPat::cast).any(|i| i.name().is_some_and(|n| bare(n.text()) == name))
}

/// The names of the segments of `path`, or none for a path with a type in it (`<T as Trait>::f`).
pub(in crate::syntax) fn path_names(path: &ast::Path) -> Option<Vec<String>> {
    let mut names = Vec::new();
    for part in std::iter::successors(Some(path.clone()), ast::Path::qualifier).collect::<Vec<_>>().into_iter().rev() {
        let segment = part.segment()?;
        if segment.type_anchor().is_some() {
            return None;
        }
        names.push(bare(segment.name_ref()?.text()).to_string());
    }
    Some(names)
}

fn is_prim_name(name: &str) -> bool {
    matches!(
        name,
        "i8" | "i16" | "i32" | "i64" | "i128" | "isize" | "u8" | "u16" | "u32" | "u64" | "u128" | "usize" | "f32" | "f64" | "bool" | "char"
    )
}

/// Can a value of the integer type `name` be negative? `None` for another type.
fn sign_of(name: &str) -> Option<Sign> {
    match name {
        "i8" | "i16" | "i32" | "i64" | "i128" | "isize" => Some(Sign::Signed),
        "u8" | "u16" | "u32" | "u64" | "u128" | "usize" => Some(Sign::Unsigned),
        _ => None,
    }
}

/// The type of two values that have one, where one of them may say more than the other.
fn of_both(a: &Ty, b: &Ty) -> Ty {
    match (a, b) {
        (Ty::Int(Sign::Open) | Ty::Prim, Ty::Int(_)) => b.clone(),
        (Ty::Int(_), Ty::Int(_) | Ty::Prim) => a.clone(),
        _ => Ty::Unknown,
    }
}

fn is_float_name(name: &str) -> bool {
    matches!(name, "f32" | "f64")
}

/// Is `path` that of a constant that is a float: `f64::MAX`, `std::f64::consts::PI`?
fn is_float_constant(path: &ast::Path) -> bool {
    const ON_THE_TYPE: &[&str] = &["EPSILON", "INFINITY", "MAX", "MIN", "MIN_POSITIVE", "NAN", "NEG_INFINITY"];
    let names = path_names(path).unwrap_or_default();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    match names.as_slice() {
        [ty, name] | ["std" | "core", ty, name] => is_float_name(ty) && ON_THE_TYPE.contains(name),
        ["std" | "core", ty, "consts", _] => is_float_name(ty),
        _ => false,
    }
}

/// The methods of a float that give one.
const FLOAT_METHODS: &[&str] = &[
    "abs",
    "acos",
    "asin",
    "atan",
    "atan2",
    "cbrt",
    "ceil",
    "clamp",
    "clone",
    "copysign",
    "cos",
    "cosh",
    "div_euclid",
    "exp",
    "exp2",
    "floor",
    "fract",
    "hypot",
    "ln",
    "log",
    "log10",
    "log2",
    "max",
    "min",
    "mul_add",
    "powf",
    "powi",
    "recip",
    "rem_euclid",
    "round",
    "signum",
    "sin",
    "sinh",
    "sqrt",
    "tan",
    "tanh",
    "to_degrees",
    "to_radians",
    "trunc",
];

/// The methods of an iterator that give another.
const ADAPTERS: &[&str] = &[
    "chain",
    "cloned",
    "copied",
    "cycle",
    "enumerate",
    "filter",
    "filter_map",
    "flat_map",
    "flatten",
    "fuse",
    "inspect",
    "map",
    "map_while",
    "peekable",
    "rev",
    "scan",
    "skip",
    "skip_while",
    "step_by",
    "take",
    "take_while",
    "zip",
];

/// The methods of an integer that give one of its type.
const INTEGER_METHODS: &[&str] = &[
    "abs",
    "clamp",
    "clone",
    "div_ceil",
    "div_euclid",
    "isqrt",
    "max",
    "min",
    "next_multiple_of",
    "next_power_of_two",
    "pow",
    "rem_euclid",
    "reverse_bits",
    "rotate_left",
    "rotate_right",
    "saturating_add",
    "saturating_mul",
    "saturating_sub",
    "signum",
    "swap_bytes",
    "wrapping_add",
    "wrapping_div",
    "wrapping_mul",
    "wrapping_neg",
    "wrapping_rem",
    "wrapping_sub",
];

/// The type of the value that the macro `call` writes, where it is one of std's that always writes the same.
fn written_by(call: &ast::MacroCall, own: &OwnMacros<'_>) -> Ty {
    let Some(name) = call.path().and_then(|p| p.segment()?.name_ref()) else { return Ty::Unknown };
    let ty = match bare(name.text()) {
        "concat" | "env" | "file" | "include_str" | "module_path" | "stringify" => Ty::Ref(Box::new(Ty::Str), false),
        "format" => Ty::String,
        "vec" => Ty::Vec(Box::new(Ty::Unknown)),
        _ => return Ty::Unknown,
    };
    if is_std(call, own) { ty } else { Ty::Unknown }
}

fn is_prim(path: &ast::Path) -> bool {
    path_names(path).is_some_and(|n| n.len() == 1 && is_prim_name(&n[0]))
}

/// The `std` types of this module's lints, by their paths.
fn std_type(path: &[String]) -> Option<Ty> {
    match path {
        [a, b, c] if a == "std" && b == "path" => match c.as_str() {
            "Path" => Some(Ty::Path),
            "PathBuf" => Some(Ty::PathBuf),
            _ => None,
        },
        [a, b, c] if a == "std" && b == "fs" => match c.as_str() {
            "DirEntry" => Some(Ty::DirEntry),
            "File" => Some(Ty::File),
            "FileType" => Some(Ty::FileType),
            "OpenOptions" => Some(Ty::OpenOptions),
            "Metadata" => Some(Ty::Metadata),
            "Permissions" => Some(Ty::Permissions),
            _ => None,
        },
        _ => None,
    }
}

/// What the function of `std` at `path` returns, for those that this knows of.
fn std_function(path: &[String]) -> Option<Ty> {
    let strs: Vec<&str> = path.iter().map(String::as_str).collect();
    let result = |inner: Ty| Some(Ty::Result(Box::new(inner)));
    match strs.as_slice() {
        ["std", "fs", "metadata" | "symlink_metadata"] => result(Ty::Metadata),
        ["std", "fs", "File", "open" | "create" | "create_new"] => result(Ty::File),
        ["std", "fs", "File", "options"] | ["std", "fs", "OpenOptions", "new"] => Some(Ty::OpenOptions),
        [
            "std",
            "fs",
            "read_to_string" | "read" | "read_dir" | "copy" | "remove_file" | "remove_dir" | "remove_dir_all" | "create_dir"
            | "create_dir_all" | "rename" | "write" | "set_permissions",
        ]
        | ["std", "env", "var"]
        | ["std", "str", "from_utf8"]
        | ["std", "string", "String", "from_utf8" | "from_utf16"] => result(Ty::Unknown),
        ["std", "env", "current_dir" | "current_exe"] | ["std", "fs", "canonicalize" | "read_link"] => result(Ty::PathBuf),
        ["std", "env", "home_dir"] => Some(Ty::Option(Box::new(Ty::PathBuf))),
        ["std", "env", "temp_dir"] | ["std", "path", "PathBuf", "default" | "from" | "new" | "with_capacity"] => Some(Ty::PathBuf),
        ["std", "path", "Path", "new"] => Some(Ty::Ref(Box::new(Ty::Path), false)),
        ["std", "env", "var_os"] | ["std", "char", "from_u32" | "from_digit"] => Some(Ty::Option(Box::new(Ty::Unknown))),
        _ => None,
    }
}

/// The type of `option.name(..)` for an `Option` of `inner`, where the method keeps the type or changes it to another that is known.
fn option_method(name: &str, inner: &Ty) -> Ty {
    let option = |t: Ty| Ty::Option(Box::new(t));
    match name {
        "as_ref" => option(Ty::Ref(Box::new(inner.clone()), false)),
        "as_mut" => option(Ty::Ref(Box::new(inner.clone()), true)),
        "cloned" | "copied" | "clone" | "take" | "replace" | "or" | "or_else" | "xor" | "filter" | "inspect" | "take_if" => {
            option(match name {
                "cloned" | "copied" => inner.clone().peeled(),
                _ => inner.clone(),
            })
        }
        "as_deref" | "as_deref_mut" | "map" | "and_then" | "and" | "zip" | "flatten" | "transpose" => {
            if name == "transpose" {
                Ty::Result(Box::new(Ty::Unknown))
            } else {
                option(Ty::Unknown)
            }
        }
        "ok_or" | "ok_or_else" => Ty::Result(Box::new(inner.clone())),
        "unwrap" | "expect" | "unwrap_or" | "unwrap_or_else" | "unwrap_or_default" => inner.clone(),
        _ => Ty::Unknown,
    }
}

/// The type of `on.name(..)` for a string or a container of std's, for the methods of its own that give a type known here.
fn part_method(name: &str, on: Ty) -> Ty {
    let part = |t: Ty| Ty::Ref(Box::new(t), false);
    match (name, on) {
        ("len" | "is_empty", _) => Ty::Prim,
        // By a key, or by a number or a range, for which what it gives is a part.
        ("get" | "get_mut", Ty::Keyed(..) | Ty::Slice(_) | Ty::Vec(_) | Ty::Array(..) | Ty::Str | Ty::String)
        | ("first" | "last", Ty::Slice(_) | Ty::Vec(_) | Ty::Array(..)) => Ty::Option(Box::new(Ty::Unknown)),
        ("clone", on @ (Ty::String | Ty::Vec(_) | Ty::Array(..) | Ty::Keyed(..))) => on,
        ("as_str" | "trim" | "trim_start" | "trim_end", Ty::Str | Ty::String) => part(Ty::Str),
        ("to_owned" | "to_string", Ty::Str | Ty::String) => Ty::String,
        ("as_bytes", Ty::Str | Ty::String) => part(Ty::Slice(Box::new(Ty::Prim))),
        ("as_slice", Ty::Vec(of) | Ty::Array(of, _)) => part(Ty::Slice(of)),
        ("to_vec", Ty::Slice(of) | Ty::Vec(of) | Ty::Array(of, _)) => Ty::Vec(of),
        _ => Ty::Unknown,
    }
}

/// The type of `on.name(..)` for a path, for the methods that make another.
fn path_method(name: &str, on: &Ty) -> Ty {
    match name {
        "join" | "to_owned" | "to_path_buf" | "with_extension" | "with_file_name" => Ty::PathBuf,
        "canonicalize" | "read_link" => Ty::Result(Box::new(Ty::PathBuf)),
        "clone" if *on == Ty::PathBuf => Ty::PathBuf,
        _ => Ty::Unknown,
    }
}

fn result_method(name: &str, inner: &Ty) -> Ty {
    let result = |t: Ty| Ty::Result(Box::new(t));
    match name {
        "as_ref" => result(Ty::Ref(Box::new(inner.clone()), false)),
        "as_mut" => result(Ty::Ref(Box::new(inner.clone()), true)),
        "cloned" | "copied" => result(inner.clone().peeled()),
        "clone" | "or" | "or_else" | "map_err" | "inspect" | "inspect_err" => result(inner.clone()),
        "as_deref" | "as_deref_mut" | "map" | "and_then" | "and" | "flatten" => result(Ty::Unknown),
        "ok" => Ty::Option(Box::new(inner.clone())),
        "transpose" | "err" => Ty::Option(Box::new(Ty::Unknown)),
        "unwrap" | "expect" | "unwrap_or" | "unwrap_or_else" | "unwrap_or_default" => inner.clone(),
        _ => Ty::Unknown,
    }
}
