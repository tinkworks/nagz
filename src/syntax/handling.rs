//! Lints on how a value is handled: `equatable_if_let`, `single_option_map`, `read_zero_byte_vec`, `collection_is_never_read` and `as_ptr_cast_mut`
//! of clippy's `nursery` group, and `non_zero_suggestions` of its `restriction`.
//!
//! Ported from their files in clippy (rust-clippy at `rust-1.100.0`), where each is a late pass. The types are read where they are written, with what
//! only [`Cx::exact`] tells: a value of another type, or of none that is known, has no finding.

use super::arguments::{OwnMacros, is_known_std};
use super::bindings::names_a_constant;
use super::calls::has_a;
use super::constructs::is_checked;
use super::idioms::{in_const, peel_parens};
use super::options::ty::{Cx, Keys, Ty, path_names};
use super::scan::{Demand, wanted};
use super::shadowing::is_binding;
use super::usages::{late_start, with_parentheses};
use super::{Place, Sink, bare};
use crate::source::head_start;
use crate::syntax::idioms::around;
use crate::work::counted;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, HasArgList, HasName};
use ra_ap_syntax::{GreenNode, NodeOrToken, SyntaxKind, SyntaxNode, TextRange, TextSize};
use std::cell::RefCell;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Deref;
use std::rc::Rc;

/// The lints of this module.
pub(super) const LINTS: &[Lint] = &[
    Lint::AsPtrCastMut,
    Lint::CollectionIsNeverRead,
    Lint::EquatableIfLet,
    Lint::NonZeroSuggestions,
    Lint::ReadZeroByteVec,
    Lint::SingleOptionMap,
];

const ANY: Demand = Demand::of(LINTS);
const ON_LETS: Demand = Demand::of(&[Lint::CollectionIsNeverRead, Lint::ReadZeroByteVec]);

/// The kinds of node that [`check`] is for.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    use SyntaxKind as K;
    matches!(kind, K::CALL_EXPR | K::CAST_EXPR | K::FN | K::LET_EXPR | K::LET_STMT)
}

/// Run the lints of this module on `node`.
pub(super) fn check(node: &SyntaxNode, config: &Config, own: &OwnMacros<'_>, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    use SyntaxKind as K;
    if !ANY.is_there() {
        return;
    }
    let sink: &mut Sink<'_> = &mut |lint, at: &SyntaxNode, start, message| {
        if is_checked(at, config, outside) {
            sink(lint, at, start, message);
        }
    };
    let at = At { node, own, outside };
    match node.kind() {
        K::CALL_EXPR if wanted(Lint::NonZeroSuggestions) && is_given_a_call(node) => at.number(sink),
        K::CAST_EXPR if wanted(Lint::AsPtrCastMut) && has_a(node, K::PTR_TYPE) => at.cast(sink),
        K::FN if wanted(Lint::SingleOptionMap) && is_one_call(node) => at.function(sink),
        K::LET_EXPR if wanted(Lint::EquatableIfLet) => at.pattern(sink),
        K::LET_STMT if ON_LETS.is_there() => at.variable(sink),
        _ => {}
    }
}

/// Can the token have one of these lints find something in the arguments of a macro of std's?
pub(super) fn may_matter(kind: SyntaxKind, text: &str) -> bool {
    match kind {
        SyntaxKind::LET_KW => wanted(Lint::EquatableIfLet) || ON_LETS.is_there(),
        SyntaxKind::IDENT => match bare(text) {
            "as_ptr" => wanted(Lint::AsPtrCastMut),
            "get" => wanted(Lint::NonZeroSuggestions),
            _ => false,
        },
        _ => false,
    }
}

/// Is one of the lints that [`may_matter`] is for on?
pub(super) fn is_on() -> bool {
    ANY.is_there()
}

type Green = <GreenNode as Deref>::Target;

/// The node that is looked at, and where it is.
struct At<'a> {
    node: &'a SyntaxNode,
    own: &'a OwnMacros<'a>,
    outside: Option<&'a Place<'a>>,
}

impl<'a> At<'a> {
    fn cx(&self) -> Cx<'a> {
        Cx::new(self.node, self.outside).exact(self.own)
    }

    /// `let Some(1) = a` in a condition.
    fn pattern(&self, sink: &mut Sink<'_>) {
        let Some(asked) = ast::LetExpr::cast(self.node.clone()) else { return };
        let (Some(pat), Some(value)) = (asked.pat(), asked.expr()) else { return };
        // Clippy looks at nothing that a macro writes.
        if matches!(value, ast::Expr::MacroExpr(_)) || !self.is_one_value(&pat) {
            return;
        }
        let is_equality = !in_const(self.node, self.outside) && {
            let cx = self.cx();
            let ty = cx.expr(&value);
            !has_no_equality(&ty, &cx) && !is_another_type(&pat, &ty)
        };
        let message = if is_equality {
            "this pattern matching can be expressed using equality"
        } else {
            "this pattern matching can be expressed using `matches!`"
        };
        sink(Lint::EquatableIfLet, self.node, head_start(self.node), message.into());
    }

    /// Does `pat` match one value alone, by its shape?
    fn is_one_value(&self, pat: &ast::Pat) -> bool {
        crate::work::step(1);
        let of = |p: Option<ast::Pat>| p.is_some_and(|p| self.is_one_value(&p));
        match pat {
            ast::Pat::ConstBlockPat(_) | ast::Pat::LiteralPat(_) | ast::Pat::PathPat(_) => true,
            ast::Pat::IdentPat(i) => self.is_a_constant(i),
            ast::Pat::ParenPat(p) => of(p.pat()),
            ast::Pat::RefPat(r) => of(r.pat()),
            ast::Pat::TuplePat(t) => t.fields().all(|p| self.is_one_value(&p)),
            ast::Pat::TupleStructPat(t) => t.fields().all(|p| self.is_one_value(&p)),
            ast::Pat::RecordPat(r) => r
                .record_pat_field_list()
                .is_some_and(|list| list.rest_pat().is_none() && list.fields().all(|f| f.name_ref().is_some() && of(f.pat()))),
            _ => false,
        }
    }

    /// Is the name `pat` that of a constant, or of a struct or a variant with nothing in it? One with a capital letter that nothing here can give is a binding.
    fn is_a_constant(&self, pat: &ast::IdentPat) -> bool {
        let at = self.outside.map(Place::outermost);
        if is_binding(pat, at) {
            return false;
        }
        let Some(name) = pat.name() else { return false };
        let name = bare(name.text());
        let at = at.unwrap_or(pat.syntax());
        // The imports of the blocks and of the module around it: no name goes from one module into another by itself.
        let is_imported = || {
            for scope in counted(at.ancestors()) {
                let kind = scope.kind();
                if !matches!(kind, SyntaxKind::STMT_LIST | SyntaxKind::ITEM_LIST | SyntaxKind::SOURCE_FILE) {
                    continue;
                }
                let mut uses = counted(scope.children()).filter(|n| n.kind() == SyntaxKind::USE);
                let gives = |u: SyntaxNode| {
                    has_token(&u, |kind, text| kind == SyntaxKind::STAR || (kind == SyntaxKind::IDENT && bare(text) == name))
                };
                if uses.any(gives) {
                    return true;
                }
                if kind != SyntaxKind::STMT_LIST {
                    break;
                }
            }
            false
        };
        name == "None" || names_a_constant(at, name) || is_imported()
    }

    /// `fn f(a: Option<u8>) -> Option<u8> { a.map(|x| x + 1) }`.
    fn function(&self, sink: &mut Sink<'_>) {
        let Some(f) = ast::Fn::cast(self.node.clone()) else { return };
        if f.ret_type().is_none() || f.async_token().is_some() {
            return;
        }
        let Some(ast::Expr::MethodCallExpr(map)) = f.body().map(ast::Expr::BlockExpr).and_then(|b| peel_blocks(b, false)) else { return };
        if map.name_ref().is_none_or(|n| bare(n.text()) != "map") {
            return;
        }
        let Some(ast::Expr::PathExpr(on)) = map.receiver().and_then(peel_parens) else { return };
        let mut arguments = map.arg_list().into_iter().flat_map(|l| l.args());
        let (Some(by), None) = (arguments.next().and_then(peel_parens), arguments.next()) else { return };
        // From inside of the body, where the parameters are.
        let cx = Cx::new(on.syntax(), self.outside).exact(self.own);
        if cx.is_local(&on) && matches!(cx.expr(&ast::Expr::PathExpr(on)), Ty::Option(_)) && self.does_more(&by) {
            sink(Lint::SingleOptionMap, self.node, head_start(self.node), "`fn` that only maps over argument".into());
        }
    }

    /// Does `by`, which a `map` is given, do more than hand what it gets to a function?
    fn does_more(&self, by: &ast::Expr) -> bool {
        let closure = match by {
            ast::Expr::PathExpr(_) | ast::Expr::MacroExpr(_) => return false,
            ast::Expr::ClosureExpr(closure) => closure,
            _ => return true,
        };
        let is_path = |e: Option<ast::Expr>| matches!(e.and_then(peel_parens), Some(ast::Expr::PathExpr(_)));
        let all_paths = |list: Option<ast::ArgList>| list.into_iter().flat_map(|l| l.args()).all(|a| is_path(Some(a)));
        let is_local = |e: ast::Expr| match peel_parens(e) {
            Some(ast::Expr::PathExpr(p)) => Cx::new(p.syntax(), self.outside).exact(self.own).is_local(&p),
            _ => false,
        };
        match closure.body().and_then(peel_parens) {
            // The body of an `async` closure is none of these to clippy.
            Some(_) if closure.async_token().is_some() => true,
            Some(ast::Expr::CallExpr(c)) => !(is_path(c.expr()) && all_paths(c.arg_list())),
            Some(ast::Expr::MethodCallExpr(m)) => !(is_path(m.receiver()) && m.arg_list().into_iter().flat_map(|l| l.args()).all(is_local)),
            // `a..=b` is a call to rustc.
            Some(ast::Expr::RangeExpr(r)) if ast::RangeItem::op_kind(&r) == Some(ast::RangeOp::Inclusive) => {
                !(is_path(ast::RangeItem::start(&r)) && is_path(ast::RangeItem::end(&r)))
            }
            Some(ast::Expr::MacroExpr(m)) => m.macro_call().is_some_and(|call| is_known_std(&call, self.own) && !is_an_empty_vec(&call)),
            Some(_) => true,
            None => false,
        }
    }

    /// `u64::from(a.get())` of a `NonZero`.
    fn number(&self, sink: &mut Sink<'_>) {
        let Some(call) = ast::CallExpr::cast(self.node.clone()) else { return };
        let mut arguments = call.arg_list().into_iter().flat_map(|l| l.args());
        let (Some(ast::Expr::MethodCallExpr(get)), None) = (arguments.next().and_then(peel_parens), arguments.next()) else { return };
        if get.name_ref().is_none_or(|n| bare(n.text()) != "get") || get.arg_list().is_some_and(|l| l.args().next().is_some()) {
            return;
        }
        let Some(ast::Expr::PathExpr(callee)) = call.expr().and_then(peel_parens) else { return };
        let names = callee.path().and_then(|p| path_names(&p)).unwrap_or_default();
        let (to, name) = match names.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
            [to, name] | ["std" | "core", "primitive", to, name] => (*to, *name),
            _ => return,
        };
        // Those of an integer that give one of its type.
        if !matches!(name, "from" | "from_be" | "from_le") {
            return;
        }
        let Some(target) = non_zero(to) else { return };
        let cx = self.cx();
        if cx.facts.declares_type(to) || !self.may_be_non_zero(target.starts_with("NonZeroU")) {
            return;
        }
        if get.receiver().is_some_and(|on| cx.expr(&on) == Ty::NonZero) {
            let message = format!("consider using `{target}::{name}()` for more efficient and type-safe conversion");
            sink(Lint::NonZeroSuggestions, self.node, late_start(self.node), message.into());
        }
    }

    /// May a `NonZero` stand where the node is? Of what is around it clippy looks at the operators: only an unsigned integer can be divided by one.
    fn may_be_non_zero(&self, is_unsigned: bool) -> bool {
        use ast::{ArithOp, BinaryOp};
        let operator = |n: &SyntaxNode| {
            let e = ast::BinExpr::cast(n.clone())?;
            // To rustc `a = b` and `a += b` are none.
            e.op_kind().filter(|op| !matches!(op, BinaryOp::Assignment { .. })).map(|op| (e, op))
        };
        let whole = with_parentheses(self.node);
        if let Some((e, BinaryOp::ArithOp(ArithOp::Div | ArithOp::Rem))) = whole.parent().and_then(|p| operator(&p))
            && e.rhs().is_some_and(|r| *r.syntax() == whole)
        {
            return is_unsigned;
        }
        !counted(around(self.node, self.outside).iter()).any(|n| operator(n).is_some())
    }

    /// `a.as_ptr() as *mut u8`.
    fn cast(&self, sink: &mut Sink<'_>) {
        let Some(cast) = ast::CastExpr::cast(self.node.clone()) else { return };
        let Some(ast::Type::PtrType(to)) = cast.ty() else { return };
        if to.mut_token().is_none() {
            return;
        }
        let Some(ast::Expr::MethodCallExpr(made)) = cast.expr().and_then(|e| peel_blocks(e, true)) else { return };
        if made.name_ref().is_none_or(|n| bare(n.text()) != "as_ptr") || made.arg_list().is_some_and(|l| l.args().next().is_some()) {
            return;
        }
        let Some(on) = made.receiver() else { return };
        let mut ty = Cx::new(made.syntax(), self.outside).exact(self.own).expr(&on).peeled();
        // None of these pointers has one of its own that is called as a method.
        while let Ty::Owner(inner, _) = ty {
            ty = inner.peeled();
        }
        if !matches!(ty, Ty::Str | Ty::String | Ty::Slice(_) | Ty::Array(..) | Ty::Vec(_)) {
            return;
        }
        let Some(of) = to.ty() else { return };
        let of = match (&of, &ty) {
            (ast::Type::InferType(_), Ty::Str | Ty::String) => "u8".to_string(),
            _ => of.syntax().text().to_string().split_whitespace().collect::<Vec<_>>().join(" "),
        };
        let message = format!("casting the result of `as_ptr` to *mut {of}");
        sink(Lint::AsPtrCastMut, self.node, late_start(self.node), message.into());
    }

    /// `let mut a = Vec::new();`.
    fn variable(&self, sink: &mut Sink<'_>) {
        let Some(stmt) = ast::LetStmt::cast(self.node.clone()) else { return };
        let Some(ast::Pat::IdentPat(pat)) = stmt.pat() else { return };
        let (Some(name), Some(list)) = (pat.name(), self.node.parent().filter(|p| p.kind() == SyntaxKind::STMT_LIST)) else { return };
        // The type of a `ref` is another than that of the value.
        if pat.ref_token().is_some() {
            return;
        }
        let names = names_of(self.node, self.outside.is_some());
        let local = Local::new(bare(name.text()), self.node, &list, &names);
        // Most variables say by how they are used that they are none of these, and a type costs more to find.
        let reads = if wanted(Lint::ReadZeroByteVec) && !names.reads.is_empty() && is_made_empty(&stmt) {
            local.statements_with_a_read()
        } else {
            Vec::new()
        };
        let writes = if wanted(Lint::CollectionIsNeverRead) { local.writes() } else { Vec::new() };
        if reads.is_empty() && writes.is_empty() {
            return;
        }
        let cx = self.cx();
        let ty = match (stmt.ty(), stmt.initializer()) {
            (Some(ty), _) => cx.ty(&ty),
            (None, Some(value)) => cx.expr(&value),
            (None, None) => return,
        };
        if !reads.is_empty() && matches!(ty, Ty::Vec(_)) && is_made_by_std(&stmt, &cx) {
            let mut walk = Reads { local: &local, found: None, is_resized: false, is_unclear: false };
            for statement in &reads {
                walk.visit(statement);
            }
            if let Some(read) = walk.found.filter(|_| !walk.is_unclear) {
                sink(Lint::ReadZeroByteVec, &read, late_start(&read), "reading zero byte data to `Vec`".into());
            }
        }
        if !writes.is_empty()
            && matches!(ty, Ty::Bag(_) | Ty::Keyed(..) | Ty::Option(_) | Ty::String | Ty::Vec(_))
            && writes.iter().all(|path| local.is_a_write(path, &ty))
        {
            sink(Lint::CollectionIsNeverRead, self.node, head_start(self.node), "collection is never read".into());
        }
    }
}

/// The name of the `NonZero` of the integer `name`.
fn non_zero(name: &str) -> Option<&'static str> {
    Some(match name {
        "i8" => "NonZeroI8",
        "i16" => "NonZeroI16",
        "i32" => "NonZeroI32",
        "i64" => "NonZeroI64",
        "i128" => "NonZeroI128",
        "isize" => "NonZeroIsize",
        "u8" => "NonZeroU8",
        "u16" => "NonZeroU16",
        "u32" => "NonZeroU32",
        "u64" => "NonZeroU64",
        "u128" => "NonZeroU128",
        "usize" => "NonZeroUsize",
        _ => return None,
    })
}

/// `e` without the parentheses and the blocks with nothing else in them around it, those that are `unsafe` too if `also_unsafe`.
fn peel_blocks(e: ast::Expr, also_unsafe: bool) -> Option<ast::Expr> {
    let mut at = peel_parens(e)?;
    while let ast::Expr::BlockExpr(block) = &at {
        let is_plain = match block.modifier() {
            None | Some(ast::BlockModifier::Label(_)) => true,
            Some(ast::BlockModifier::Unsafe(_)) => also_unsafe,
            Some(_) => false,
        };
        let list = block.stmt_list().filter(|l| is_plain && l.statements().next().is_none())?;
        at = peel_parens(list.tail_expr()?)?;
    }
    Some(at)
}

/// Is `ty` known to have no `==`: is a struct or an enum of the file in it that has no `PartialEq`?
fn has_no_equality(ty: &Ty, cx: &Cx<'_>) -> bool {
    match ty {
        Ty::Adt(name) => cx.has_a_trait(name, "PartialEq") == Some(false),
        Ty::Option(of) | Ty::Result(of) | Ty::Ref(of, _) => has_no_equality(of, cx),
        _ => false,
    }
}

/// Is `pat` a pattern of what a reference in `ty` points to, which `==` can't compare with it?
fn is_another_type(pat: &ast::Pat, ty: &Ty) -> bool {
    match (pat, ty) {
        (ast::Pat::ParenPat(p), _) => p.pat().is_some_and(|p| is_another_type(&p, ty)),
        (ast::Pat::RefPat(r), Ty::Ref(of, _)) => r.pat().is_some_and(|p| is_another_type(&p, of)),
        (ast::Pat::LiteralPat(l), Ty::Ref(of, _)) => {
            let is_text = l.literal().is_some_and(|l| matches!(l.kind(), ast::LiteralKind::String(_) | ast::LiteralKind::ByteString(_)));
            !is_text || matches!(**of, Ty::Ref(..))
        }
        (ast::Pat::IdentPat(i), Ty::Ref(..)) => i.name().is_some_and(|n| n.text() == "None"),
        (ast::Pat::TuplePat(_) | ast::Pat::TupleStructPat(_) | ast::Pat::RecordPat(_), Ty::Ref(..)) => true,
        (ast::Pat::TupleStructPat(t), Ty::Option(of) | Ty::Result(of)) => {
            let is_error = t.path().and_then(|p| p.segment()?.name_ref()).is_some_and(|n| n.text() == "Err");
            !is_error && t.fields().any(|p| is_another_type(&p, of))
        }
        _ => false,
    }
}

/// Is `call` a `vec![]`?
fn is_an_empty_vec(call: &ast::MacroCall) -> bool {
    let is_vec = call.path().and_then(|p| p.segment()?.name_ref()).is_some_and(|n| bare(n.text()) == "vec");
    is_vec && call.token_tree().is_some_and(|t| t.syntax().children_with_tokens().filter(|c| !c.kind().is_trivia()).count() == 2)
}

/// The path of the function whose call the value of `stmt` is.
fn callee_of(stmt: &ast::LetStmt) -> Option<ast::Path> {
    let Some(ast::Expr::CallExpr(call)) = stmt.initializer().and_then(peel_parens) else { return None };
    match call.expr().and_then(peel_parens)? {
        ast::Expr::PathExpr(callee) => callee.path(),
        _ => None,
    }
}

/// Is the value of `stmt` made as a new `Vec` with nothing in it is, by the names alone?
fn is_made_empty(stmt: &ast::LetStmt) -> bool {
    if let Some(ast::Expr::MacroExpr(m)) = stmt.initializer().and_then(peel_parens) {
        return m.macro_call().is_some_and(|call| is_an_empty_vec(&call));
    }
    let name = callee_of(stmt).and_then(|p| p.segment()?.name_ref());
    name.is_some_and(|n| matches!(bare(n.text()), "default" | "new" | "with_capacity"))
}

/// Is the value of `stmt`, a `Vec` by its type that [`is_made_empty`] takes for a new one, made by std?
fn is_made_by_std(stmt: &ast::LetStmt, cx: &Cx<'_>) -> bool {
    // A macro has been asked for already: the type is known by it.
    let Some(path) = callee_of(stmt) else { return true };
    if path_names(&path).is_some_and(|names| names == ["Default", "default"]) {
        return !cx.facts.declares("Default");
    }
    path.qualifier().is_some_and(|q| matches!(cx.named(&q), Some(Ty::Vec(_))))
}

/// Is a call all that is in the body of the function `node`, which writes the type that it gives? As [`is_given_a_call`], it makes no node.
fn is_one_call(node: &SyntaxNode) -> bool {
    let child = |n: &Green, kind| {
        n.children().filter_map(NodeOrToken::into_node).find(|c| SyntaxKind::from(c.kind().0) == kind).map(ToOwned::to_owned)
    };
    let green = node.green();
    let Some(body) = child(green, SyntaxKind::BLOCK_EXPR).and_then(|b| child(&b, SyntaxKind::STMT_LIST)) else { return false };
    let mut inner = body.children().filter_map(NodeOrToken::into_node).map(|n| SyntaxKind::from(n.kind().0));
    has_a(node, SyntaxKind::RET_TYPE)
        && matches!(
            (inner.next(), inner.next()),
            (Some(SyntaxKind::BLOCK_EXPR | SyntaxKind::METHOD_CALL_EXPR | SyntaxKind::PAREN_EXPR), None)
        )
}

/// Is the call `node` given one thing, itself a call of a method? It reads the green tree: most calls are looked at for nothing, and this makes no node.
fn is_given_a_call(node: &SyntaxNode) -> bool {
    let green = node.green();
    let is = |kind: SyntaxKind| move |n: &&Green| SyntaxKind::from(n.kind().0) == kind;
    let nodes = |n: &'_ Green| n.children().filter_map(NodeOrToken::into_node).count();
    green.children().filter_map(NodeOrToken::into_node).find(is(SyntaxKind::ARG_LIST)).is_some_and(|list| {
        let mut given = list.children().filter_map(NodeOrToken::into_node);
        nodes(list) == 1
            && given
                .next()
                .is_some_and(|one| matches!(SyntaxKind::from(one.kind().0), SyntaxKind::METHOD_CALL_EXPR | SyntaxKind::PAREN_EXPR))
    })
}

/// How a name is used at a place of a tree.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(super) enum Use {
    /// By an expression, where it may be only set or changed ([`may_write`]).
    Write,
    /// By any other expression.
    Read,
    /// In the tokens of a macro's call or definition, in a string between `{}` too.
    Token,
    /// By a pattern.
    Bind,
    /// By the pattern of a `let` in the block that starts at the first place, which ends at the second.
    Let(TextSize, TextSize),
}

/// What the names of one tree are used for, read once for all of its variables: a look through the rest of the block for each of them would grow with the
/// square of the block.
#[derive(Default)]
pub(super) struct Names {
    /// By the hash of the name, then by the place.
    uses: Vec<(u64, TextSize, Use)>,
    /// The bindings of the `let`s: by the hash of the name, then by where the block starts, then by where the `let` ends.
    lets: Vec<(u64, TextSize, TextSize)>,
    /// Where the blocks start that have the call of a macro as a statement, and where the first one of each is.
    macros: Vec<(TextSize, TextSize)>,
    /// The hashes of the names that any pattern binds, each once.
    bound: Vec<u64>,
    /// Where a call of a `read` or a `read_exact` starts, and ends.
    reads: Vec<TextRange>,
}

/// The names of the tree that `node` is in, which is that of a macro's arguments if `in_arguments`. Those of the last tree of each of the two kinds are kept,
/// with its root, so that no other is taken for it.
pub(super) fn names_of(node: &SyntaxNode, in_arguments: bool) -> Rc<Names> {
    type Kept = Option<(SyntaxNode, Rc<Names>)>;
    thread_local! {
        static LAST: RefCell<[Kept; 2]> = const { RefCell::new([None, None]) };
    }
    let root = node.ancestors().last().unwrap_or_else(|| node.clone());
    LAST.with(|last| {
        let mut last = last.borrow_mut();
        let [of_file, of_arguments] = &mut *last;
        let kept = if in_arguments { of_arguments } else { of_file };
        if let Some((known, names)) = kept
            && *known == root
        {
            return Rc::clone(names);
        }
        let mut names = Names::default();
        names.read(root.green(), root.text_range().start(), None, None);
        names.uses.sort_unstable();
        let lets = names.uses.iter().filter_map(|(hash, _, used)| match used {
            Use::Let(list, end) => Some((*hash, *list, *end)),
            _ => None,
        });
        names.lets = lets.collect();
        names.lets.sort_unstable();
        names.macros.sort_unstable();
        // They are sorted by the hash.
        names.bound = names.uses.iter().filter(|(.., used)| matches!(used, Use::Bind | Use::Let(..))).map(|(hash, ..)| *hash).collect();
        names.bound.dedup();
        let names = Rc::new(names);
        *kept = Some((root, Rc::clone(&names)));
        names
    })
}

fn hash_of(name: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    bare(name).hash(&mut hasher);
    hasher.finish()
}

impl Names {
    /// Read `node`, which starts at `start`. `first_in` is what it is the first node in, and `of_let` the block and the end of the `let` whose pattern it is in.
    /// It reads the green tree and makes no node.
    fn read(&mut self, node: &Green, start: TextSize, first_in: Option<&Green>, of_let: Option<(TextSize, TextSize)>) {
        crate::work::step(1);
        let kind = SyntaxKind::from(node.kind().0);
        match kind {
            SyntaxKind::ATTR | SyntaxKind::DOC_COMMENT => return,
            SyntaxKind::PATH_EXPR => {
                if let Some(name) = one_name(node) {
                    let used = if first_in.is_some_and(may_write) { Use::Write } else { Use::Read };
                    self.uses.push((hash_of(name), start, used));
                    return;
                }
            }
            SyntaxKind::METHOD_CALL_EXPR if is_called(node, |name| matches!(name, "read" | "read_exact")) => {
                self.reads.push(TextRange::at(start, node.text_len()));
            }
            _ => {}
        }
        let (mut at, mut is_first) = (start, true);
        let mut has_macro = false;
        for child in node.children() {
            match child {
                NodeOrToken::Node(inner) => {
                    let inner_kind = SyntaxKind::from(inner.kind().0);
                    if kind == SyntaxKind::IDENT_PAT && inner_kind == SyntaxKind::NAME {
                        let name = inner.children().find_map(NodeOrToken::into_token);
                        let used = of_let.map_or(Use::Bind, |(list, end)| Use::Let(list, end));
                        self.uses.extend(name.map(|n| (hash_of(n.text()), at, used)));
                    }
                    if kind == SyntaxKind::STMT_LIST && !has_macro && is_a_macro(inner) {
                        has_macro = true;
                        self.macros.push((start, at));
                    }
                    let is_let = kind == SyntaxKind::STMT_LIST && inner_kind == SyntaxKind::LET_STMT;
                    if is_let {
                        self.read_let(inner, at, start);
                    } else {
                        self.read(inner, at, is_first.then_some(node), of_let);
                    }
                    is_first &= inner_kind == SyntaxKind::ATTR;
                }
                NodeOrToken::Token(token) if kind == SyntaxKind::TOKEN_TREE => match SyntaxKind::from(token.kind().0) {
                    SyntaxKind::IDENT => self.uses.push((hash_of(token.text()), at, Use::Token)),
                    SyntaxKind::STRING if token.text().contains('{') => {
                        let words = token.text().split(|c: char| !c.is_alphanumeric() && c != '_').filter(|w| !w.is_empty());
                        self.uses.extend(words.map(|w| (hash_of(w), at, Use::Token)));
                    }
                    _ => {}
                },
                NodeOrToken::Token(_) => {}
            }
            at += child.text_len();
        }
    }

    /// Read the `let` `node`, which starts at `start`, of the block that starts at `list`.
    fn read_let(&mut self, node: &Green, start: TextSize, list: TextSize) {
        let end = start + node.text_len();
        let mut at = start;
        for child in node.children() {
            if let NodeOrToken::Node(inner) = child {
                let is_pattern = ast::Pat::can_cast(SyntaxKind::from(inner.kind().0));
                self.read(inner, at, None, is_pattern.then_some((list, end)));
            }
            at += child.text_len();
        }
    }

    /// Does any pattern of the tree bind `name`?
    pub(super) fn is_bound(&self, name: &str) -> bool {
        self.bound.binary_search(&hash_of(name)).is_ok()
    }

    /// Is `name` bound by a `let` of the block that starts at `list`, one that ends before `at`?
    fn is_bound_in(&self, name: &str, list: TextSize, at: TextSize) -> bool {
        let hash = hash_of(name);
        let first = self.lets.partition_point(|(h, l, _)| (*h, *l) < (hash, list));
        self.lets.get(first).is_some_and(|(h, l, end)| *h == hash && *l == list && *end <= at)
    }

    /// Where the last `let` of `name` ends that is in the block that starts at `list` and ends before `at`.
    pub(super) fn last_let(&self, name: &str, list: TextSize, at: TextSize) -> Option<TextSize> {
        let hash = hash_of(name);
        let after = self.lets.partition_point(|(h, l, end)| (*h, *l, *end) <= (hash, list, at));
        self.lets[..after].last().filter(|(h, l, _)| *h == hash && *l == list).map(|(.., end)| *end)
    }

    /// The uses of `name` from `start` on, in their order.
    pub(super) fn from(&self, name: &str, start: TextSize) -> impl Iterator<Item = (TextSize, Use)> {
        let hash = hash_of(name);
        let first = self.uses.partition_point(|(h, at, _)| (*h, *at) < (hash, start));
        counted(self.uses[first..].iter()).take_while(move |(h, ..)| *h == hash).map(|(_, at, used)| (*at, *used))
    }
}

/// Is the statement `node` the call of a macro?
fn is_a_macro(node: &Green) -> bool {
    let is = |n: &Green, kind| SyntaxKind::from(n.kind().0) == kind;
    is(node, SyntaxKind::MACRO_CALL)
        || is(node, SyntaxKind::MACRO_EXPR)
        || (is(node, SyntaxKind::EXPR_STMT) && node.children().filter_map(NodeOrToken::into_node).any(|n| is(n, SyntaxKind::MACRO_EXPR)))
}

/// The one name that the path in `node` is.
fn one_name(node: &Green) -> Option<&str> {
    let mut at = node;
    loop {
        let mut inner = at.children();
        match (inner.next(), inner.next()) {
            (Some(NodeOrToken::Node(one)), None) => at = one,
            (Some(NodeOrToken::Token(one)), None) => return Some(one.text()),
            _ => return None,
        }
    }
}

/// Does `is_it` say yes to the name of the method that `call` calls?
fn is_called(call: &Green, is_it: impl Fn(&str) -> bool) -> bool {
    let mut names = call.children().filter_map(NodeOrToken::into_node).filter(|n| SyntaxKind::from(n.kind().0) == SyntaxKind::NAME_REF);
    names.any(|n| n.children().any(|c| c.as_token().is_some_and(|t| is_it(bare(t.text())))))
}

/// May `node` set or change the first thing in it, and give nothing of it: a method's call, `a = b`, or parentheses?
fn may_write(node: &Green) -> bool {
    match SyntaxKind::from(node.kind().0) {
        SyntaxKind::PAREN_EXPR => true,
        SyntaxKind::BIN_EXPR => node.children().any(|c| c.as_token().is_some_and(|t| t.text() == "=")),
        SyntaxKind::METHOD_CALL_EXPR => is_called(node, |name| GIVES_NOTHING.contains(&name) || GIVES_SOMETHING.contains(&name)),
        _ => false,
    }
}

/// The variable `name` that the `let` `stmt` of the block `list` binds.
pub(super) struct Local<'a> {
    name: &'a str,
    stmt: &'a SyntaxNode,
    list: &'a SyntaxNode,
    names: &'a Names,
    /// Where the first other binding of the name is that may be meant by one of [`Local::uses`].
    bound_again: Option<TextSize>,
}

impl<'a> Local<'a> {
    pub(super) fn new(name: &'a str, stmt: &'a SyntaxNode, list: &'a SyntaxNode, names: &'a Names) -> Local<'a> {
        let mut local = Local { name, stmt, list, names, bound_again: None };
        let bound_again = local.uses().find(|(_, used)| matches!(used, Use::Bind | Use::Let(..)));
        local.bound_again = bound_again.map(|(at, _)| at);
        local
    }

    /// The expressions that name the variable, or `None` where a macro's call or definition may name it too.
    pub(super) fn paths(&self) -> Option<Vec<ast::PathExpr>> {
        // Most say so by themselves, and no node is needed for it.
        if self.uses().any(|(_, used)| used == Use::Token) {
            return None;
        }
        let mut out = Vec::new();
        for (at, used) in self.uses() {
            if matches!(used, Use::Bind | Use::Let(..)) {
                continue;
            }
            let node = self.token(at)?;
            if self.bound_again.is_none_or(|b| b > at) || self.is_seen_from(&node) {
                out.push(node.ancestors().find_map(ast::PathExpr::cast)?);
            }
        }
        Some(out)
    }

    /// The uses of the name that may mean the variable, and the other bindings of it among them: those in the block, up to the end of the next `let` of the
    /// name there.
    fn uses(&self) -> impl Iterator<Item = (TextSize, Use)> {
        let block = self.list.text_range();
        let mut end = block.end();
        self.names.from(self.name, self.stmt.text_range().end()).map_while(move |(at, used)| {
            if at >= end {
                return None;
            }
            if let Use::Let(list, of_let) = used
                && list == block.start()
            {
                end = of_let;
            }
            Some((at, used))
        })
    }

    /// The expressions that name the variable, if each may only set or change it.
    fn writes(&self) -> Vec<ast::PathExpr> {
        let mut out = Vec::new();
        // Most are read, and no node is needed to say so.
        let is_read = |(at, used): (TextSize, Use)| matches!(used, Use::Read | Use::Token) && self.bound_again.is_none_or(|b| at < b);
        if self.uses().any(is_read) {
            return out;
        }
        for (at, used) in self.uses() {
            let is_another = || self.bound_again.is_some_and(|b| b < at) && !self.token(at).is_some_and(|n| self.is_seen_from(&n));
            if matches!(used, Use::Bind | Use::Let(..)) || is_another() {
                continue;
            }
            let path = (used == Use::Write).then(|| self.token(at)?.ancestors().find_map(ast::PathExpr::cast)).flatten();
            let Some(path) = path else { return Vec::new() };
            out.push(path);
        }
        out
    }

    /// The statements of the block that name the variable, if a `read` is called in one and none before the `let` is a macro's call: clippy looks no further in
    /// the block then.
    fn statements_with_a_read(&self) -> Vec<SyntaxNode> {
        let block = self.list.text_range();
        let after = self.stmt.text_range().end();
        let first = self.names.reads.partition_point(|r| r.start() < after);
        if self.names.reads.get(first).is_none_or(|r| r.start() >= block.end()) {
            return Vec::new();
        }
        let of_block = self.names.macros.partition_point(|(list, _)| *list < block.start());
        if self.names.macros.get(of_block).is_some_and(|(list, at)| *list == block.start() && *at < after) {
            return Vec::new();
        }
        let mut out: Vec<SyntaxNode> = Vec::new();
        for (at, ..) in self.uses() {
            if out.last().is_none_or(|s| s.text_range().end() <= at) {
                let statement = self.list.child_or_token_at_range(TextRange::at(at, 1.into())).and_then(NodeOrToken::into_node);
                out.extend(statement);
            }
        }
        let has_a_read = |s: &SyntaxNode| {
            let range = s.text_range();
            let first = self.names.reads.partition_point(|r| r.start() < range.start());
            self.names.reads.get(first).is_some_and(|r| r.start() < range.end())
        };
        if out.iter().any(has_a_read) { out } else { Vec::new() }
    }

    /// What the token at `at` is in. Each step down is a binary search, where rowan's `token_at_offset` looks at every child.
    fn token(&self, at: TextSize) -> Option<SyntaxNode> {
        let mut node = self.list.clone();
        while let NodeOrToken::Node(inner) = node.child_or_token_at_range(TextRange::at(at, 1.into()))? {
            node = inner;
        }
        Some(node)
    }

    /// Is `e` the variable?
    fn is(&self, e: Option<ast::Expr>) -> bool {
        let Some(ast::Expr::PathExpr(p)) = e.and_then(peel_parens) else { return false };
        let name = p.path().filter(|p| p.qualifier().is_none()).and_then(|p| p.segment()?.name_ref());
        name.is_some_and(|n| bare(n.text()) == self.name) && self.is_seen_from(p.syntax())
    }

    /// Does the name at `node`, which is after the `let` in the block and not after another of the name there, mean this variable: is no other binding of the
    /// name nearer?
    fn is_seen_from(&self, node: &SyntaxNode) -> bool {
        use SyntaxKind as K;
        let binds = |n: &SyntaxNode| {
            counted(n.descendants()).filter_map(ast::IdentPat::cast).any(|i| i.name().is_some_and(|n| bare(n.text()) == self.name))
        };
        let at = node.text_range().start();
        if self.bound_again.is_none_or(|b| b > at) {
            return true;
        }
        let mut child = node.clone();
        for scope in counted(node.ancestors()).skip(1) {
            if scope == *self.list {
                return true;
            }
            let is_hidden = match scope.kind() {
                K::STMT_LIST => self.names.is_bound_in(self.name, scope.text_range().start(), child.text_range().start()),
                K::CLOSURE_EXPR => child.kind() != K::PARAM_LIST && scope.children().any(|c| c.kind() == K::PARAM_LIST && binds(&c)),
                K::MATCH_ARM => scope.children().any(|c| c != child && ast::Pat::can_cast(c.kind()) && binds(&c)),
                K::FOR_EXPR => {
                    let pattern = ast::ForExpr::cast(scope.clone()).and_then(|f| f.pat());
                    child.kind() == K::BLOCK_EXPR && pattern.is_some_and(|p| binds(p.syntax()))
                }
                K::IF_EXPR | K::WHILE_EXPR => {
                    let is_in_else = ast::IfExpr::cast(scope.clone()).and_then(|i| i.else_branch()).is_some_and(|e| match e {
                        ast::ElseBranch::Block(b) => *b.syntax() == child,
                        ast::ElseBranch::IfExpr(i) => *i.syntax() == child,
                    });
                    let condition = scope.children().find(|c| ast::Expr::can_cast(c.kind()));
                    // In the condition itself a `let` is seen by what follows it.
                    let lets = condition.into_iter().flat_map(|c| c.descendants()).filter_map(ast::LetExpr::cast);
                    let mut before = lets.filter(|l| l.syntax().text_range().end() <= at);
                    !is_in_else && before.any(|l| l.pat().is_some_and(|p| binds(p.syntax())))
                }
                kind => ast::Item::can_cast(kind) && !matches!(kind, K::MACRO_CALL | K::MACRO_RULES),
            };
            if is_hidden {
                return false;
            }
            child = scope;
        }
        false
    }

    /// Does `path`, the variable, stand where its value is only set or changed: `a = b`, and `a.push(b);`?
    fn is_a_write(&self, path: &ast::PathExpr, ty: &Ty) -> bool {
        let Some(parent) = with_parentheses(path.syntax()).parent() else { return false };
        if let Some(set) = ast::BinExpr::cast(parent.clone()) {
            return set.op_kind() == Some(ast::BinaryOp::Assignment { op: None }) && self.is(set.lhs());
        }
        let Some(call) = ast::MethodCallExpr::cast(parent).filter(|c| self.is(c.receiver())) else { return false };
        // A closure that is given something is one that reads it to clippy, whatever it does.
        let reads = |a: ast::Expr| match peel_parens(a) {
            Some(ast::Expr::ClosureExpr(c)) => c.param_list().is_some_and(|l| l.params().next().is_some()),
            _ => false,
        };
        if call.arg_list().into_iter().flat_map(|l| l.args()).any(reads) {
            return false;
        }
        let Some(name) = call.name_ref() else { return false };
        let name = bare(name.text());
        let gives_nothing =
            GIVES_NOTHING.contains(&name) || (name == "insert" && matches!(ty, Ty::String | Ty::Vec(_) | Ty::Keyed(_, Keys::VecDeque)));
        let is_a_statement = || with_parentheses(call.syntax()).parent().is_some_and(|p| p.kind() == SyntaxKind::EXPR_STMT);
        // One that isn't std's is a trait's of the crate, or may be.
        gives_nothing || (GIVES_SOMETHING.contains(&name) && is_a_statement())
    }
}

/// The methods of std's collections, `String` and `Option` that give a `()`, whichever of them has it.
const GIVES_NOTHING: &[&str] = &[
    "append",
    "clear",
    "clone_from",
    "clone_from_slice",
    "copy_from_slice",
    "copy_within",
    "dedup",
    "extend",
    "extend_from_slice",
    "extend_from_within",
    "fill",
    "fill_with",
    "insert_str",
    "make_ascii_lowercase",
    "make_ascii_uppercase",
    "push",
    "push_back",
    "push_front",
    "push_str",
    "reserve",
    "reserve_exact",
    "resize",
    "resize_with",
    "reverse",
    "rotate_left",
    "rotate_right",
    "set_len",
    "shrink_to",
    "shrink_to_fit",
    "sort",
    "sort_unstable",
    "swap",
    "swap_with_slice",
    "truncate",
];

/// Others of theirs, which change what is in the collection or ask for it, and give something.
const GIVES_SOMETHING: &[&str] = &[
    "capacity",
    "contains",
    "contains_key",
    "drain",
    "get",
    "get_mut",
    "get_or_insert",
    "get_or_insert_with",
    "insert",
    "is_empty",
    "is_none",
    "is_some",
    "len",
    "pop",
    "pop_back",
    "pop_first",
    "pop_front",
    "pop_last",
    "remove",
    "replace",
    "split_off",
    "swap_remove",
    "take",
    "try_reserve",
    "write",
    "write_all",
    "write_char",
    "write_str",
];

/// Has `node` a token that `is_it` says yes to?
fn has_token(node: &SyntaxNode, is_it: impl Fn(SyntaxKind, &str) -> bool) -> bool {
    let tokens = counted(node.descendants_with_tokens()).filter_map(NodeOrToken::into_token);
    tokens.into_iter().any(|t| is_it(t.kind(), t.text()))
}

/// What clippy's walk over the block of an empty `Vec` finds, in its order: it stops going into expressions at the first `read` or `resize`, and still
/// looks at each that it is given.
struct Reads<'a> {
    local: &'a Local<'a>,
    /// The last `a.read(&mut v)` that it is given.
    found: Option<SyntaxNode>,
    is_resized: bool,
    /// The arguments of a macro may resize the variable.
    is_unclear: bool,
}

impl Reads<'_> {
    fn visit_each(&mut self, node: &SyntaxNode) {
        for child in node.children() {
            self.visit(&child);
        }
    }

    fn visit(&mut self, node: &SyntaxNode) {
        crate::work::step(1);
        let Some(e) = ast::Expr::cast(node.clone()) else {
            if ast::Item::can_cast(node.kind()) && node.kind() != SyntaxKind::MACRO_CALL {
                return;
            }
            return self.visit_each(node);
        };
        match &e {
            ast::Expr::ParenExpr(_) => return self.visit_each(node),
            // Bodies of their own.
            ast::Expr::ClosureExpr(_) => return,
            ast::Expr::BlockExpr(b)
                if matches!(
                    b.modifier(),
                    Some(
                        ast::BlockModifier::Async(_)
                            | ast::BlockModifier::AsyncGen(_)
                            | ast::BlockModifier::Const(_)
                            | ast::BlockModifier::Gen(_)
                    )
                ) =>
            {
                return;
            }
            ast::Expr::MacroExpr(_) => {
                let has = |name: &str| has_token(node, |kind, text| kind == SyntaxKind::IDENT && bare(text) == name);
                self.is_unclear |= has("resize") && has(self.local.name);
                return;
            }
            ast::Expr::MethodCallExpr(call) => {
                let name = call.name_ref();
                match name.as_ref().map(|n| bare(n.text())) {
                    Some("read" | "read_exact") => {
                        let mut arguments = call.arg_list().into_iter().flat_map(|l| l.args());
                        let (Some(one), None) = (arguments.next().and_then(peel_parens), arguments.next()) else { return };
                        if let ast::Expr::RefExpr(r) = one
                            && r.mut_token().is_some()
                            && r.raw_token().is_none()
                            && self.local.is(r.expr())
                        {
                            self.found = Some(node.clone());
                            return;
                        }
                    }
                    Some("resize") if self.local.is(call.receiver()) => {
                        self.is_resized = true;
                        return;
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        if !self.is_resized && self.found.is_none() {
            self.visit_each(node);
        }
    }
}

/// What each lint of this module gets wrong ([`Lint::gap`]).
pub(crate) fn gap(lint: Lint) -> &'static str {
    match lint {
        Lint::AsPtrCastMut => {
            "a text, a slice, an array or a `Vec` is known by a written type or by what of std's makes it: one from another file or a pattern is missed, and so is the `as_ptr` of another type, \
             such as a `CStr`, a cast to `_` or to an alias, one that a macro writes or that is in the arguments of one that isn't std's, and code under a `cfg` that nagz can't tell to be on here; \
             the message has the type as it is written"
        }
        Lint::CollectionIsNeverRead => {
            "a collection is known by a written type or by what of std's makes it: one from a function of another file or that gets its type later is missed, and so is one that is named in a \
             macro's arguments (`write!(a, \"b\")`) or in code under a `cfg` that is off, one with a method that nagz doesn't know for std's, one that a macro writes or that is in the arguments of \
             one that isn't std's, and code under a `cfg` that nagz can't tell to be on here"
        }
        Lint::EquatableIfLet => {
            "whether the message says `==` or `matches!` goes by the type where it is known, and is `==` where it isn't; a name with a capital letter is taken for a constant where a `use` with a `*` may give it, and one of another file's \
             with a small one for a binding; a pattern that has a macro in it is missed, and so is one that a macro writes or that is in the arguments of one that isn't std's, and code under a \
             `cfg` that nagz can't tell to be on here"
        }
        Lint::NonZeroSuggestions => {
            "only `from`, `from_be` and `from_le` of an integer's type by its name are looked at, not another function that gives an integer; a `NonZero` is known by a written type or by its `new`: \
             one from a function of another file or a pattern is missed, and so is a call that a macro writes or that is in the arguments of one that isn't std's, and code under a `cfg` that nagz \
             can't tell to be on here"
        }
        Lint::ReadZeroByteVec => {
            "a `read` in a macro's arguments is missed, and so is every one of a `Vec` that such arguments may resize, one whose `let` is after a macro's call that writes no statement, one that a \
             macro writes or that is in the arguments of one that isn't std's, and code under a `cfg` that nagz can't tell to be on here"
        }
        Lint::SingleOptionMap => {
            "an `Option` by another name or in a pattern is missed, and so is a closure that is a call of a macro that isn't std's, a function that a macro writes or that is in the arguments of one, \
             and code under a `cfg` that nagz can't tell to be on here"
        }
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{found, places};
    use crate::Lint;

    // The places and the answers are those of clippy 1.100.1 on the same shapes (2026-12-31); of what a gap names, nagz's.

    /// How often `lint` is found in the body `body` of a function with the parameters `parameters`.
    fn count(lint: Lint, parameters: &str, body: &str) -> usize {
        let text = format!("use std::collections::*;\nuse std::num::*;\nfn f({parameters}) {{\n{body}\n}}");
        places(lint, &text).len()
    }

    #[test]
    fn a_pattern_of_one_value_is_found() {
        let of = |pat: &str| places(Lint::EquatableIfLet, &format!("fn f(a: A) {{ if let {pat} = a {{}} }}")).len();
        for pat in ["1", "-1", "\"a\"", "None", "a::b", "Some(1)", "(1, 2)", "()", "(1)", "&1", "S { a: 1 }", "S {}", "const { 1 }"] {
            assert_eq!(of(pat), 1, "{pat}");
        }
        for pat in [
            "a",
            "A",
            "Some(Inner)",
            "_",
            "Some(a)",
            "Some(_)",
            "Some(..)",
            "(1, ..)",
            "1 | 2",
            "Some(1 | 2)",
            "1..=2",
            "a @ 1",
            "[1]",
            "S { a }",
            "S { a: 1, .. }",
            "ref a",
            "m!()",
            "Some(m!())",
        ] {
            assert_eq!(of(pat), 0, "{pat}");
        }
        for (body, want) in [
            ("while let 1 = a {}", 1),
            ("const FOO: u8 = 1; if let FOO = a {}", 1),
            ("struct Foo; if let Some(Foo) = a {}", 1),
            ("use g::{Foo, h}; if let Foo = a {}", 1),
            ("use g::*; { if let Foo = a {} }", 1),
            ("const FOO: u8 = 1; println!(\"{}\", if let FOO = a { 1 } else { 2 });", 1),
            ("use g::h; if let Foo = a {}", 0),
            ("if a && let 1 = b {}", 1),
            ("if let 1 = a? {}", 1),
            ("if let 1 = vec![1].len() {}", 1),
            ("println!(\"{}\", if let 1 = a { 1 } else { 2 });", 1),
            ("if let 1 = m!() {}", 0),
            ("let 1 = a else { return };", 0),
            ("match a { 1 => {} _ => {} }", 0),
            ("matches!(a, 1);", 0),
        ] {
            assert_eq!(places(Lint::EquatableIfLet, &format!("fn f(a: A) {{ {body} }}")).len(), want, "{body}");
        }
    }

    #[test]
    fn the_message_goes_by_the_type() {
        let is_equality = |items: &str, parameters: &str, pat: &str| {
            let text = format!("{items}\nfn f({parameters}) {{ if let {pat} = a {{}} }}");
            let all = found(Lint::EquatableIfLet, &text);
            let [(_, _, message)] = all.as_slice() else { panic!("{text}: {all:?}") };
            message.ends_with("using equality")
        };
        for (items, parameters, pat, want) in [
            ("", "a: Option<u8>", "Some(1)", true),
            ("", "a: &str", "\"a\"", true),
            ("", "a: &u8", "&1", true),
            ("", "a: Other", "Other::A", true),
            ("#[derive(PartialEq)] enum E { A }", "a: E", "E::A", true),
            ("enum E { A } impl PartialEq for E { }", "a: E", "E::A", true),
            ("enum E { A }", "a: E", "E::A", false),
            ("enum E { A }", "a: Option<E>", "Some(E::A)", false),
            ("", "a: &Option<u8>", "Some(1)", false),
            ("", "a: &Option<u8>", "None", false),
            ("", "a: Option<&u8>", "Some(1)", false),
            ("", "a: Option<&str>", "Some(\"a\")", true),
        ] {
            assert_eq!(is_equality(items, parameters, pat), want, "{items} {parameters} {pat}");
        }
        let message = "this pattern matching can be expressed using `matches!`".to_string();
        assert_eq!(found(Lint::EquatableIfLet, "const fn f(a: u8) { if let 1 = a {} }"), [(1, 24, message)]);
    }

    #[test]
    fn a_function_that_only_maps_is_found() {
        let of = |body: &str| places(Lint::SingleOptionMap, &format!("fn f(a: Option<u8>, b: u8) -> Option<u8> {{ {body} }}")).len();
        for body in [
            "a.map(|x| x + 1)",
            "(a).map(|x| x + 1)",
            "{ a.map(|x| x + 1) }",
            "'l: { a.map(|x| x + 1) }",
            "a.map(|x| { g(x) })",
            "a.map(|x| g(1))",
            "a.map(|x| g(x + b))",
            "a.map(|x| x.max(FOO))",
            "a.map(|x| format!(\"{x}\"))",
            "a.map(|x| vec![x])",
            "a.map(g())",
            "a.map({ |x| x + 1 })",
        ] {
            assert_eq!(of(body), 1, "{body}");
        }
        for body in [
            "a.map(g)",
            "a.map((g))",
            "a.map(|x| g(x))",
            "a.map(|x| (g(x, b)))",
            "a.map(|x| x.max(b))",
            "a.map(|x| x..=b)",
            "a.map(|x| m!(x))",
            "a.map(|x| vec![])",
            "a.map(m!())",
            "return a.map(|x| x + 1);",
            "return a.map(|x| x + 1)",
            "unsafe { a.map(|x| x + 1) }",
            "let c = a; c.map(|x| x + 1)",
            "a.map(|x| x + 1).or(None)",
            "a.filter(|x| *x > 1)",
            "A.map(|x| x + 1)",
            "b.map(|x| x + 1)",
        ] {
            assert_eq!(of(body), 0, "{body}");
        }
        for (text, want) in [
            ("fn f(a: &Option<u8>) -> Option<u8> { a.map(|x| x + 1) }", 0),
            ("fn f(a: Option<u8>) { a.map(|x| x + 1) }", 0),
            ("async fn f(a: Option<u8>) -> Option<u8> { a.map(|x| x + 1) }", 0),
            ("trait T { fn f(a: Option<u8>) -> Option<u8>; }", 0),
            ("trait T { fn f(a: Option<u8>) -> Option<u8> { a.map(|x| x + 1) } }", 1),
            ("impl T for Option<u8> { fn f(self) -> Option<u8> { self.map(|x| x + 1) } }", 1),
        ] {
            assert_eq!(places(Lint::SingleOptionMap, text).len(), want, "{text}");
        }
        let text = "/// Docs.\n#[inline]\npub fn f(a: Option<u8>) -> Option<u8> { a.map(|x| x + 1) }";
        assert_eq!(found(Lint::SingleOptionMap, text), [(3, 1, "`fn` that only maps over argument".to_string())]);
    }

    #[test]
    fn a_read_into_an_empty_vec_is_found() {
        let of = |body: &str| {
            let text = format!("fn f(mut r: R, n: usize) {{\n{body}\n}}");
            places(Lint::ReadZeroByteVec, &text).into_iter().map(|(_, column)| column).collect::<Vec<_>>()
        };
        for (body, want) in [
            ("let mut a = Vec::new(); r.read(&mut a);", vec![25]),
            ("let mut a = Vec::with_capacity(n); r.read_exact(&mut a)?;", vec![36]),
            ("let mut a = Vec::<u8>::default(); r.read(&mut (a));", vec![35]),
            ("let mut a: Vec<u8> = Default::default(); r.read(&mut a);", vec![42]),
            ("let mut a = vec![]; r.read(&mut a);", vec![21]),
            ("let mut a = Vec::new(); if n > 1 { r.read(&mut a); }", vec![36]),
            ("let mut a = Vec::new(); { r.read(&mut a) }.unwrap()", vec![27]),
            ("let mut a = Vec::new(); a.push(1); r.read(&mut a);", vec![36]),
            // The last that is a statement by itself, or the first in one.
            ("let mut a = Vec::new(); r.read(&mut a); r.read(&mut a);", vec![41]),
            ("let mut a = Vec::new(); r.read(&mut a)?; r.read(&mut a)?;", vec![25]),
            ("let mut a = Vec::new(); r.read(&mut a); a.resize(1, 0);", vec![25]),
            ("let mut a = Vec::new(); a.resize(1, 0); r.read(&mut a);", vec![41]),
            ("let mut a = Vec::new(); a.resize(1, 0); r.read(&mut a)?;", vec![]),
            ("let mut a = vec![1]; r.read(&mut a);", vec![]),
            ("let mut a = vec![0; 3]; r.read(&mut a);", vec![]),
            ("let mut a: Vec<u8> = Vec::from([]); r.read(&mut a);", vec![]),
            ("let mut a = String::new(); r.read(&mut a);", vec![]),
            ("let mut a = Vec::new(); r.read(&a);", vec![]),
            ("let mut a = Vec::new(); r.read(&mut a, 1);", vec![]),
            ("let mut a = Vec::new(); r.read(&mut a[..]);", vec![]),
            ("let mut a = Vec::new(); r.read_to_end(&mut a);", vec![]),
            ("let mut a = Vec::new(); || r.read(&mut a);", vec![]),
            ("let mut a = Vec::new(); async { r.read(&mut a) };", vec![]),
            ("let mut a = Vec::new(); let mut a = b; r.read(&mut a);", vec![]),
            ("let mut a = Vec::new(); { let mut a = b; r.read(&mut a); }", vec![]),
            ("let mut a = Vec::new(); m!(a.resize(1, 0)); r.read(&mut a);", vec![]),
            ("println!(); let mut a = Vec::new(); r.read(&mut a);", vec![]),
            ("m! {} let mut a = Vec::new(); r.read(&mut a);", vec![]),
        ] {
            assert_eq!(of(body), want, "{body}");
        }
        let text = "struct S;\nimpl S { fn new() -> Vec<u8> { b } }\nfn f() { let mut a = S::new(); r.read(&mut a); }";
        assert_eq!(places(Lint::ReadZeroByteVec, text), []);
        let text = "fn f() { let mut a = Vec::new(); r.read(&mut a); }";
        assert_eq!(found(Lint::ReadZeroByteVec, text), [(1, 34, "reading zero byte data to `Vec`".to_string())]);
    }

    #[test]
    fn a_collection_that_is_only_written_is_found() {
        let of = |body: &str| count(Lint::CollectionIsNeverRead, "b: Option<u8>, c: Vec<u8>, d: Other", body);
        for body in [
            "let mut a = Vec::new(); a.push(1);",
            "let mut a = Vec::new(); (a).push(1)",
            "let mut a = LinkedList::new(); a.push_back(1);",
            "let mut a = HashMap::new(); a.insert(1, 2);",
            "let mut a = String::new(); let e = a.push('a');",
            "let mut a = b; a.take();",
            "let mut a = vec![1]; #[allow(unused)] a.push(1);",
            "let a: Option<u8>; a = b;",
            "let mut a = c.clone(); a = c;",
            "let mut a = vec![1]; { a.pop(); }",
            "let mut a = vec![1]; || a.push(1);",
            "let mut a = vec![1]; a.resize_with(3, || 1);",
            "let mut a = vec![1]; a.push({ let a = 1; a });",
            "let mut a = vec![1]; a.push(1); let a = 3; g(a);",
            "let mut a = vec![1]; a.push(1); |a| a + 1;",
            "let mut a = vec![1]; a.push(1); for a in d { g(a); }",
            "let mut a = vec![1]; a.push(1); if let Some(a) = d && g(a) { g(a); }",
            "let mut a = vec![1]; a.push(1); match d { a => g(a) }",
            "let mut a = vec![1]; a.push(1); println!(\"a\");",
            "let mut a = vec![1]; a.push(1); fn h(a: u8) { g(a); }",
        ] {
            assert_eq!(of(body), 1, "{body}");
        }
        for body in [
            "let mut a = vec![1];",
            "let mut a = vec![1]; a.push(1); g(a);",
            "let mut a = vec![1]; a.push(1); a",
            "let mut a = vec![1]; a.push(a.len());",
            "let mut a = vec![1]; a.push(1); println!(\"{a}\");",
            "let mut a = vec![1]; a.push(1); m!(a);",
            "let mut a = vec![1]; a.push(1); S { a };",
            "let mut a = vec![1]; a.push(1); for a in a {}",
            "let mut a = vec![1]; a.push(1); if let Some(a) = a {}",
            "let mut a = vec![1]; a.push(1); if let Some(a) = d {} else { g(a); }",
            "let mut a = vec![1]; a.push(1); macro_rules! m { () => { a } }",
            "let mut a = vec![1]; a.retain(|x| true);",
            "let mut a = vec![1]; a.unknown();",
            "let mut a = vec![1]; (&mut a).push(1);",
            "let mut a = vec![1]; a[0] = 1;",
            "let mut a = vec![1]; { a.pop() };",
            "let mut a = HashSet::new(); if a.insert(1) {}",
            "let mut a = String::new(); a += \"b\";",
            "let mut a = [1]; a.reverse();",
            "let mut a = d; a.push(1);",
            "let ref mut a = vec![1]; a.push(1);",
            "let (mut a, e) = (vec![1], 1); a.push(1);",
        ] {
            assert_eq!(of(body), 0, "{body}");
        }
        let text = "fn f() {\n    #[a] let mut a = vec![1]; a.push(1); }";
        assert_eq!(found(Lint::CollectionIsNeverRead, text), [(2, 10, "collection is never read".to_string())]);
    }

    /// With four times as many of each, the steps grow by about four: by sixteen if each variable looks at the whole block.
    #[test]
    fn the_steps_grow_with_the_size() {
        type Input = fn(usize) -> String;
        let inputs: [(&str, Input); 6] = [
            ("variables of one name", |n| "let mut v = Vec::new(); v.push(1); r.read(&mut v)?; ".repeat(n)),
            ("variables of many names", |n| (0..n).map(|i| format!("let mut v{i} = Vec::new(); v{i}.push(1); ")).collect()),
            ("reads into many", |n| (0..n).map(|i| format!("let mut v{i} = Vec::new(); r.read(&mut v{i})?; ")).collect()),
            ("one that is written often", |n| format!("let mut v = Vec::new(); {}", "v.push(1); ".repeat(n))),
            ("one that is written often where another was", |n| {
                format!("let mut v = Vec::new(); for v in 0..3 {{}} {{ {} }}", "v.push(1); ".repeat(n))
            }),
            ("one that is read into often", |n| format!("let mut v = Vec::new(); {}", "r.read(&mut v); ".repeat(n))),
        ];
        let mut config = crate::Config::default();
        for lint in super::LINTS {
            config.set(*lint, crate::Level::Warn);
        }
        for (name, input) in inputs {
            let [small, large] = [100, 400].map(|n| {
                let text = format!("fn f() {{ {} }}", input(n));
                crate::work::steps(|| drop(crate::lint_source(&text, &config)))
            });
            assert!(large < small * 6, "{name}: {small} steps, then {large}");
        }
    }

    #[test]
    fn a_non_zero_that_is_made_a_number_is_found() {
        let of = |e: &str| {
            count(Lint::NonZeroSuggestions, "x: u64, y: NonZeroU32, z: &NonZeroU32, i: NonZero<i32>, n: u32", &format!("let r = {e};"))
        };
        for e in [
            "u64::from(y.get())",
            "(u64::from(y.get()))",
            "std::primitive::u64::from(y.get())",
            "u32::from_be(y.get())",
            "i64::from(i.get())",
            "x / u64::from(y.get())",
            "x % (u64::from(y.get()))",
            "1 + x / u64::from(y.get())",
            "u64::from(NonZeroU32::new(1).unwrap().get())",
            "!u64::from(y.get())",
            "vec![u64::from(y.get())]",
        ] {
            assert_eq!(of(e), 1, "{e}");
        }
        for e in [
            "u64::from(z.get())",
            "u64::from(n)",
            "u64::from(n.get())",
            "u64::from(y)",
            "u64::from(y.get(1))",
            "f64::from(y.get())",
            "u64::try_from(y.get())",
            "u64::from(y.get()) / x",
            "x + u64::from(y.get())",
            "1 / i64::from(i.get())",
            "x / u64::from(y.get()).pow(2)",
            "1 + { u64::from(y.get()) }",
            "assert!(u64::from(y.get()) == 1)",
        ] {
            assert_eq!(of(e), 0, "{e}");
        }
        assert_eq!(count(Lint::NonZeroSuggestions, "y: NonZeroU32", "r /= u64::from(y.get());"), 1);
        assert_eq!(places(Lint::NonZeroSuggestions, "struct NonZeroU32;\nfn f(y: NonZeroU32) { u64::from(y.get()); }"), []);
        let text = "use std::num::NonZeroU32;\nfn f(y: NonZeroU32) { u64::from(y.get()); }";
        let message = "consider using `NonZeroU64::from()` for more efficient and type-safe conversion".to_string();
        assert_eq!(found(Lint::NonZeroSuggestions, text), [(2, 23, message)]);
    }

    #[test]
    fn a_pointer_that_is_made_mut_is_found() {
        let of = |body: &str| count(Lint::AsPtrCastMut, "a: String, b: &[u8], c: Box<[u8]>, d: Other", &format!("{body};"));
        for body in [
            "a.as_ptr() as *mut u8",
            "b.as_ptr() as *mut i8",
            "c.as_ptr() as *mut u8",
            "\"a\".as_ptr() as *mut u8",
            "[1].as_ptr() as *mut u8",
            "(a.as_ptr()) as *mut u8",
            "(unsafe { a.as_ptr() }) as *mut u8",
            "b.as_ptr() as *mut u8 as *mut u16",
            "println!(\"{:?}\", a.as_ptr() as *mut u8)",
        ] {
            assert_eq!(of(body), 1, "{body}");
        }
        for body in [
            "a.as_ptr() as *const i8",
            "a.as_ptr() as usize",
            "a.as_ptr() as *const u8 as *mut u8",
            "a.as_mut_ptr() as *mut u8",
            "a.as_ptr(1) as *mut u8",
            "d.as_ptr() as *mut u8",
            "as_ptr(a) as *mut u8",
        ] {
            assert_eq!(of(body), 0, "{body}");
        }
        let messages = |to: &str| found(Lint::AsPtrCastMut, &format!("fn f(a: &str) {{ (a.as_ptr()) as {to}; }}"));
        let message = |of: &str| [(1, 17, format!("casting the result of `as_ptr` to *mut {of}"))];
        assert_eq!(messages("*mut _"), message("u8"));
        assert_eq!(messages("*mut (u8,\n u8)"), message("(u8, u8)"));
    }
}
