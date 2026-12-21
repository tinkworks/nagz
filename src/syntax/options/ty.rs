//! The type of an expression, where what is written settles it, and `Unknown` for all the rest.
//!
//! clippy asks the compiler. This reads a literal `Some(..)`, a binding or a parameter with a written type, a `let` of
//! something whose type is settled, a function or a method of the same file with a written return type, a field of a
//! struct of the same file with a written type, and the methods of `Option`, `Result` and a few types of `std::fs` that
//! keep or change a type. Where two things of one name could be meant, or anything else could be, the type is `Unknown`.

use super::super::idioms::around;
use super::super::idioms::resolve::{Ns, std_path};
use super::super::{Place, bare};
use super::facts::{Facts, facts};
use ra_ap_syntax::ast::{self, AstNode, HasArgList, HasGenericArgs, HasGenericParams, HasName};
use ra_ap_syntax::{SyntaxKind, SyntaxNode};
use std::cell::Cell;
use std::rc::Rc;

#[derive(Clone, PartialEq, Eq, Debug)]
pub(super) enum Ty {
    Unknown,
    /// A number, a `bool` or a `char`: a `Copy` type with no methods that matter here.
    Prim,
    Option(Box<Ty>),
    Result(Box<Ty>),
    /// A reference, and whether it is `&mut`.
    Ref(Box<Ty>, bool),
    /// The one struct, enum or union of this name in the file.
    Adt(String),
    OpenOptions,
    File,
    Metadata,
    Permissions,
}

impl Ty {
    /// The type under its references.
    pub(super) fn peeled(self) -> Ty {
        let mut at = self;
        while let Ty::Ref(inner, _) = at {
            at = *inner;
        }
        at
    }

    /// Is a value of this type copied when it is used twice? `Unknown` is not known to be.
    pub(super) fn is_copy(&self) -> bool {
        match self {
            Ty::Prim | Ty::Ref(_, false) => true,
            Ty::Option(inner) => inner.is_copy(),
            _ => false,
        }
    }
}

/// How many steps one question may take: a chain of `let`s that each name the one before is followed this far.
const FUEL: u32 = 64;

/// The place where types are asked about, and what it can see of the file.
pub(super) struct Cx<'a> {
    pub(super) facts: Rc<Facts>,
    pub(super) outside: Option<&'a Place<'a>>,
    /// The node the question is about, which names are looked up from.
    at: SyntaxNode,
    fuel: Rc<Cell<u32>>,
}

/// What a name written as a local is.
enum Local {
    /// A binding that is no local of this: an item, a constant, or a name that nothing here binds.
    Not,
    Is(Ty),
}

impl<'a> Cx<'a> {
    pub(super) fn new(at: &SyntaxNode, outside: Option<&'a Place<'a>>) -> Cx<'a> {
        Cx { facts: facts(at, outside), outside, at: at.clone(), fuel: Rc::new(Cell::new(FUEL)) }
    }

    /// The same place, for a question about the node `at`.
    fn about(&self, at: &SyntaxNode) -> Cx<'a> {
        // The nodes of the file's own tree are looked up as they are; those of a macro's arguments from where they are.
        let same_tree = at.ancestors().last() == self.at.ancestors().last();
        Cx {
            facts: Rc::clone(&self.facts),
            outside: if same_tree { self.outside } else { None },
            at: at.clone(),
            fuel: Rc::clone(&self.fuel),
        }
    }

    fn spend(&self) -> bool {
        let fuel = self.fuel.get();
        self.fuel.set(fuel.saturating_sub(1));
        fuel > 0
    }

    // ---- expressions

    pub(super) fn expr(&self, e: &ast::Expr) -> Ty {
        if !self.spend() {
            return Ty::Unknown;
        }
        match e {
            ast::Expr::ParenExpr(p) => p.expr().map_or(Ty::Unknown, |i| self.expr(&i)),
            ast::Expr::RefExpr(r) => match r.expr() {
                Some(inner) if r.raw_token().is_none() => Ty::Ref(Box::new(self.expr(&inner)), r.mut_token().is_some()),
                _ => Ty::Unknown,
            },
            ast::Expr::PrefixExpr(p) => match (p.op_kind(), p.expr()) {
                (Some(ast::UnaryOp::Deref), Some(inner)) => match self.expr(&inner) {
                    Ty::Ref(inner, _) => *inner,
                    _ => Ty::Unknown,
                },
                (Some(ast::UnaryOp::Neg | ast::UnaryOp::Not), Some(inner)) if self.expr(&inner) == Ty::Prim => Ty::Prim,
                _ => Ty::Unknown,
            },
            ast::Expr::TryExpr(t) => match t.expr().map(|i| self.expr(&i).peeled()) {
                Some(Ty::Option(inner) | Ty::Result(inner)) => *inner,
                _ => Ty::Unknown,
            },
            ast::Expr::Literal(l) => match l.kind() {
                ast::LiteralKind::IntNumber(_)
                | ast::LiteralKind::FloatNumber(_)
                | ast::LiteralKind::Bool(_)
                | ast::LiteralKind::Char(_)
                | ast::LiteralKind::Byte(_) => Ty::Prim,
                ast::LiteralKind::String(_) | ast::LiteralKind::ByteString(_) | ast::LiteralKind::CString(_) => {
                    Ty::Ref(Box::new(Ty::Unknown), false)
                }
            },
            ast::Expr::BinExpr(b) => self.binary(b),
            ast::Expr::CastExpr(c) => match c.ty() {
                Some(ast::Type::PathType(t)) if t.path().is_some_and(|p| p.qualifier().is_none() && is_prim(&p)) => Ty::Prim,
                _ => Ty::Unknown,
            },
            ast::Expr::PathExpr(p) => self.path_value(p),
            ast::Expr::CallExpr(c) => self.call(c),
            ast::Expr::MethodCallExpr(m) => self.method(m),
            ast::Expr::FieldExpr(f) => self.field(f),
            ast::Expr::RecordExpr(r) => match r.path().and_then(|p| self.type_of_path(&p, r.syntax())) {
                Some(t @ Ty::Adt(_)) => t,
                _ => Ty::Unknown,
            },
            _ => Ty::Unknown,
        }
    }

    fn binary(&self, b: &ast::BinExpr) -> Ty {
        use ast::{ArithOp, BinaryOp, LogicOp};
        match b.op_kind() {
            Some(BinaryOp::CmpOp(_) | BinaryOp::LogicOp(LogicOp::And | LogicOp::Or)) => {
                // `==` on two types of one's own may be anything; of two numbers it is a `bool`.
                match (b.lhs().map(|l| self.expr(&l)), b.rhs().map(|r| self.expr(&r))) {
                    (Some(Ty::Prim), Some(Ty::Prim)) => Ty::Prim,
                    _ => Ty::Unknown,
                }
            }
            Some(BinaryOp::ArithOp(op)) if !matches!(op, ArithOp::Shl | ArithOp::Shr) => {
                match (b.lhs().map(|l| self.expr(&l)), b.rhs().map(|r| self.expr(&r))) {
                    (Some(Ty::Prim), Some(Ty::Prim)) => Ty::Prim,
                    _ => Ty::Unknown,
                }
            }
            _ => Ty::Unknown,
        }
    }

    /// Does `Some`, `None`, `Ok` or `Err` mean the variant of the prelude: nothing of the file or its imports is named so?
    fn is_prelude(&self, name: &str) -> bool {
        !self.facts.declares(name) && !self.facts.foreign_glob
    }

    fn path_value(&self, p: &ast::PathExpr) -> Ty {
        let Some(path) = p.path() else { return Ty::Unknown };
        if path.qualifier().is_some() {
            return Ty::Unknown;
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
            Local::Not => self.constant(&name),
        }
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
        let Some(ast::Expr::PathExpr(callee)) = c.expr().and_then(super::super::idioms::peel_parens) else { return Ty::Unknown };
        let Some(path) = callee.path() else { return Ty::Unknown };
        let node = c.syntax();
        let names = path_names(&path);
        let Some(names) = names else { return Ty::Unknown };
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

    /// The function `name` of the module around `at` (or of a block around it), when the file has one with a written return type.
    fn free_function(&self, name: &str, at: &SyntaxNode) -> Ty {
        // A binding of the name hides any function of it.
        if !matches!(self.about(at).local(name, at), Local::Not) {
            return Ty::Unknown;
        }
        for scope in around(at, self.outside) {
            if matches!(scope.kind(), SyntaxKind::STMT_LIST | SyntaxKind::ITEM_LIST | SyntaxKind::SOURCE_FILE) {
                let found: Vec<ast::Fn> =
                    scope.children().filter_map(ast::Fn::cast).filter(|f| f.name().is_some_and(|n| bare(n.text()) == name)).collect();
                if !found.is_empty() {
                    return self.agree(&found);
                }
            }
        }
        Ty::Unknown
    }

    /// The return type that all of `functions` write, or `Unknown`.
    fn agree(&self, functions: &[ast::Fn]) -> Ty {
        let mut types = functions.iter().map(|f| self.returned(f));
        let first = types.next().unwrap_or(Ty::Unknown);
        if types.all(|t| t == first) { first } else { Ty::Unknown }
    }

    /// What `function` returns, as it writes it.
    fn returned(&self, function: &ast::Fn) -> Ty {
        if function.async_token().is_some() {
            return Ty::Unknown;
        }
        function.ret_type().and_then(|r| r.ty()).map_or(Ty::Unknown, |t| self.about(function.syntax()).ty(&t))
    }

    /// The methods of the file named `name` of the type `adt`.
    pub(super) fn methods_of(&self, adt: &str, name: &str) -> Vec<ast::Fn> {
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
            if is_prim_name(&names[0]) && !self.facts.declares(&names[0]) {
                return if last == "from_str_radix" { Ty::Result(Box::new(Ty::Prim)) } else { Ty::Unknown };
            }
        }
        let wanted = |p: &[String]| std_function(p).is_some();
        match std_path(path, Ns::Type, at, self.outside, &wanted) {
            Some(full) => std_function(&full).unwrap_or(Ty::Unknown),
            None => Ty::Unknown,
        }
    }

    fn method(&self, m: &ast::MethodCallExpr) -> Ty {
        let (Some(receiver), Some(name)) = (m.receiver(), m.name_ref()) else { return Ty::Unknown };
        let name = bare(name.text()).to_string();
        let on = self.expr(&receiver).peeled();
        match on {
            Ty::Option(inner) => option_method(&name, &inner),
            Ty::Result(inner) => result_method(&name, &inner),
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
            Ty::Metadata if name == "permissions" => Ty::Permissions,
            Ty::Adt(adt) => {
                let found = self.methods_of(&adt, &name);
                if found.is_empty() { Ty::Unknown } else { self.agree(&found) }
            }
            _ => Ty::Unknown,
        }
    }

    fn field(&self, f: &ast::FieldExpr) -> Ty {
        let (Some(base), Some(name)) = (f.expr(), f.name_ref()) else { return Ty::Unknown };
        let Ty::Adt(adt) = self.expr(&base).peeled() else { return Ty::Unknown };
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
        written.map_or(Ty::Unknown, |t| self.about(def.syntax()).ty(&t))
    }

    // ---- written types

    /// The type that `ty` writes.
    pub(super) fn ty(&self, ty: &ast::Type) -> Ty {
        if !self.spend() {
            return Ty::Unknown;
        }
        match ty {
            ast::Type::ParenType(p) => p.ty().map_or(Ty::Unknown, |t| self.ty(&t)),
            ast::Type::RefType(r) => r.ty().map_or(Ty::Unknown, |t| Ty::Ref(Box::new(self.ty(&t)), r.mut_token().is_some())),
            ast::Type::PathType(p) => p.path().and_then(|path| self.type_of_path(&path, p.syntax())).unwrap_or(Ty::Unknown),
            _ => Ty::Unknown,
        }
    }

    /// The type that the path `path`, written in a type's place at `at`, names.
    fn type_of_path(&self, path: &ast::Path, at: &SyntaxNode) -> Option<Ty> {
        let names = path_names(path)?;
        let last = names.last()?.clone();
        let segment = path.segment()?;
        let first_argument = || -> Ty {
            let list = segment.generic_arg_list();
            let first = list.and_then(|l| l.generic_args().find_map(|a| if let ast::GenericArg::TypeArg(t) = a { t.ty() } else { None }));
            first.map_or(Ty::Unknown, |t| self.about(at).ty(&t))
        };
        let has_arguments = segment.generic_arg_list().is_some();
        if self.facts.generics.contains(&names[0]) {
            return None;
        }
        if names.len() == 1 {
            let name = last.as_str();
            if is_prim_name(name) && !self.facts.declares(name) {
                return Some(Ty::Prim);
            }
            match name {
                "Self" => return self.self_type(at),
                "Option" | "Result" => return self.wrapper(name, has_arguments, &first_argument, at),
                "File" | "OpenOptions" | "Metadata" | "Permissions" => {
                    let wanted = |p: &[String]| std_type(p).is_some();
                    return std_path(path, Ns::Type, at, self.outside, &wanted).and_then(|p| std_type(&p));
                }
                _ => {}
            }
            if self.facts.adt(name).is_some() {
                return Some(Ty::Adt(name.to_string()));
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
                Some(if last == "Option" { Ty::Option(Box::new(first_argument())) } else { Ty::Result(Box::new(first_argument())) })
            }
            "File" | "OpenOptions" | "Metadata" | "Permissions" => {
                let wanted = |p: &[String]| std_type(p).is_some();
                std_path(path, Ns::Type, at, self.outside, &wanted).and_then(|p| std_type(&p))
            }
            _ => None,
        }
    }

    /// `Option<..>` or `Result<..>`, written bare: those of the prelude unless the file means something else by the name.
    fn wrapper(&self, name: &str, has_arguments: bool, first: &dyn Fn() -> Ty, at: &SyntaxNode) -> Option<Ty> {
        let make = |inner: Ty| if name == "Option" { Ty::Option(Box::new(inner)) } else { Ty::Result(Box::new(inner)) };
        match self.facts.defs.get(name).map(Vec::as_slice) {
            // The file's own `type Result<T> = ..`: what it names is what is written there.
            Some([one]) if one.kind() == SyntaxKind::TYPE_ALIAS => {
                let alias = ast::TypeAlias::cast(one.clone())?;
                match self.about(one).ty(&alias.ty()?) {
                    t @ (Ty::Option(_) | Ty::Result(_)) => Some(t),
                    _ => None,
                }
            }
            Some(_) => None,
            None if self.facts.foreign.contains(name) => {
                // `use anyhow::Result;`, `use crate::Result;`: an alias of std's with a parameter, as it is written.
                (name == "Result" && has_arguments).then(|| make(first()))
            }
            None => {
                let _ = at;
                Some(make(first()))
            }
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
                        return Local::Is(found);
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
                        && f.pat().is_some_and(|p| binds(p.syntax(), name))
                    {
                        return Local::Is(Ty::Unknown);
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

/// Does `pattern` bind the name `name`?
fn binds(pattern: &SyntaxNode, name: &str) -> bool {
    crate::work::counted(pattern.descendants()).filter_map(ast::IdentPat::cast).any(|i| i.name().is_some_and(|n| bare(n.text()) == name))
}

/// The names of the segments of `path`, or none for a path with a type in it (`<T as Trait>::f`).
pub(super) fn path_names(path: &ast::Path) -> Option<Vec<String>> {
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

fn is_prim(path: &ast::Path) -> bool {
    path_names(path).is_some_and(|n| n.len() == 1 && is_prim_name(&n[0]))
}

/// The `std` types of this module's lints, by their paths.
fn std_type(path: &[String]) -> Option<Ty> {
    match path {
        [a, b, c] if a == "std" && b == "fs" => match c.as_str() {
            "File" => Some(Ty::File),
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
            "read_to_string" | "read" | "read_dir" | "read_link" | "canonicalize" | "copy" | "remove_file" | "remove_dir"
            | "remove_dir_all" | "create_dir" | "create_dir_all" | "rename" | "write" | "set_permissions",
        ]
        | ["std", "env", "var" | "current_dir" | "current_exe"]
        | ["std", "str", "from_utf8"]
        | ["std", "string", "String", "from_utf8" | "from_utf16"] => result(Ty::Unknown),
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
