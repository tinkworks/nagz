//! The lints on numbers, operators and paths in what a macro makes: the body of a `macro_rules!` that is called, and what a
//! macro that isn't std's does with its arguments. Clippy looks at the code after expansion, so it sees both; the syntax tier
//! sees neither.
//!
//! For the lints in [`ADDED`] this adds to what the syntax tier finds. `modulo_one` is of the types ([`super::TYPED`]), and only
//! what a macro's definition writes is from here.
//!
//! What is all of a macro's arguments is reported where they are written. Of `$x % 1` the definition has the `%`, so the whole is
//! there ([`super::spans`]). The levels are those at the call.

use super::bodies::Verdict;
use super::spans::{At, Expansion, Spans, expression, tokens};
use super::{calls, consts, stores};
use crate::Lint;
use crate::suggest::Told;
use crate::syntax::{
    CMP_NULL, PARENS, is_parenthesized_bound, is_zero_cast, known_constants, may_lose_parens, parenthesized, peel_parens, zero_to,
};
use ra_ap_hir_def::expr_store::{ExprOrPatSource, ExpressionStore, ExpressionStoreSourceMap, path::Path as HirPath};
use ra_ap_hir_def::hir::type_ref::TypeRef;
use ra_ap_hir_def::hir::{BinaryOp, CmpOp, Expr, ExprId, Literal};
use ra_ap_hir_def::nameres::crate_def_map;
use ra_ap_hir_def::resolver::{HasResolver, TypeNs};
use ra_ap_hir_def::signatures::{FunctionSignature, StructSignature};
use ra_ap_hir_def::{AdtId, CallableDefId, ExpressionStoreOwnerId, HasModule, StructId};
use ra_ap_hir_expand::{InFile, MacroCallId, resolve_span};
use ra_ap_hir_ty::InferenceResult;
use ra_ap_hir_ty::next_solver::TyKind;
use ra_ap_ide_db::RootDatabase;
use ra_ap_ide_db::base_db::{Crate, CrateOrigin, LangCrateOrigin};
use ra_ap_rustc_lexer::{FrontmatterAllowed, LiteralKind, TokenKind, tokenize};
use ra_ap_syntax::ast::RangeItem;
use ra_ap_syntax::{AstNode, NodeOrToken, SyntaxKind, SyntaxNode, SyntaxToken, TextRange, TextSize, ast};
use ra_ap_vfs::FileId;
use std::borrow::Cow;
use std::collections::HashSet;

/// The lints whose findings in what macros make are added to those of the syntax tier.
pub(crate) const ADDED: &[Lint] = &[
    Lint::ApproxConstant,
    Lint::CmpNull,
    Lint::DefaultInsteadOfIterEmpty,
    Lint::ExplicitWrite,
    Lint::ManualCStrLiterals,
    Lint::NeedlessParensOnRangeLiterals,
    Lint::PrintLiteral,
    Lint::PrintWithNewline,
    Lint::PrintlnEmptyString,
    Lint::UselessConcat,
    Lint::WriteLiteral,
    Lint::WriteWithNewline,
    Lint::WritelnEmptyString,
    Lint::ZeroPtr,
];

/// Something of a lint in what a macro makes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Made {
    pub(crate) lint: Lint,
    /// Where clippy points, or nothing when this can't tell.
    pub(crate) at: Option<At>,
    /// None when rust-analyzer has no answer.
    pub(crate) message: Option<Cow<'static, str>>,
    /// The minor version of Rust 1 that the crate's `msrv` has to allow, or 0.
    pub(crate) since: u32,
    /// Where the call is, or the arguments when it is all from there: this has the levels.
    pub(crate) call: TextRange,
    pub(crate) constant: bool,
    /// See [`super::bodies::Site::of_crate`].
    pub(crate) of_crate: bool,
    /// See [`super::bodies::Site::attrs`].
    pub(crate) attrs: Vec<String>,
    /// See [`super::bodies::Site::paths`].
    pub(crate) paths: super::disallowed::Paths,
    /// See [`super::bodies::Site::told`].
    pub(crate) told: Told,
}

/// What is known of a body before a lint is asked.
pub(super) struct Of<'a> {
    pub(super) db: &'a RootDatabase,
    pub(super) def: ExpressionStoreOwnerId,
    pub(super) body: &'a ExpressionStore,
    pub(super) map: &'a ExpressionStoreSourceMap,
    pub(super) spans: &'a Spans,
}

/// One finding in an expansion: the node that has it, its lint, what it says and since when.
pub(super) struct Seen {
    pub(super) lint: Lint,
    /// None for a call that has no expression of its own here: whether it is a constant's, none of its lints asks.
    pub(super) expr: Option<ExprId>,
    pub(super) node: InFile<SyntaxNode>,
    /// None when it can't be told whether the lint is right.
    pub(super) message: Option<Cow<'static, str>>,
    pub(super) since: u32,
    pub(super) place: Option<At>,
    /// See [`super::bodies::Site::told`].
    pub(super) told: Told,
}

impl Of<'_> {
    /// What the lints of [`ADDED`] among `lints` find in what macros make, and where the numbers and names are that they looked at in
    /// macros' arguments.
    pub(super) fn read(&self, lints: &[Lint]) -> (Vec<Seen>, Vec<(FileId, TextSize)>) {
        let (mut out, mut read, mut done) = (Vec::new(), Vec::new(), HashSet::new());
        if !lints.iter().any(|l| ADDED.contains(l)) {
            return (out, read);
        }
        for (expr, _) in self.body.exprs() {
            let Ok(source) = self.map.expr_syntax(expr) else { continue };
            let Some(call) = source.file_id.macro_file() else {
                out.extend(self.on_a_call(expr, &source));
                if lints.contains(&Lint::NeedlessParensOnRangeLiterals) {
                    out.extend(self.on_called_bounds(expr, &source));
                }
                continue;
            };
            let node = source.value.syntax_node_ptr().to_node(&source.file_id.parse_or_expand(self.db));
            // Two expressions may be of one node: a `(1)` is its `1`.
            if !done.insert((source.file_id, node.text_range(), node.kind())) {
                continue;
            }
            read.extend(self.looked_at(call, &node));
            let within = Expansion { db: self.db, spans: self.spans, call };
            let of = |lint, place, message: Option<Cow<'static, str>>, since| Seen {
                lint,
                expr: Some(expr),
                node: InFile::new(source.file_id, node.clone()),
                message,
                since,
                place,
                told: Told::Nothing,
            };
            let place = || expression(self.db, self.spans, &InFile::new(source.file_id, node.clone()));
            match node.kind() {
                SyntaxKind::LITERAL => {
                    let Some(token) = node.first_token() else { continue };
                    if matches!(token.kind(), SyntaxKind::FLOAT_NUMBER | SyntaxKind::INT_NUMBER) {
                        out.extend(
                            known_constants(token.text())
                                .map(|(message, since)| of(Lint::ApproxConstant, within.written_whole(&node), Some(message.into()), since)),
                        );
                    }
                }
                SyntaxKind::CAST_EXPR => {
                    let message = self.zero(expr, &node);
                    // Clippy leaves this one alone in what a macro of another crate writes, and only this one.
                    if let Some(message) = message.filter(|_| !self.is_of_another_crate(call, &node)) {
                        // Constants could not call `ptr::null` before 1.24.
                        out.push(of(Lint::ZeroPtr, place().map(|(at, _)| at), Some(message.into()), if self.is_const() { 24 } else { 0 }));
                    }
                }
                SyntaxKind::RANGE_EXPR => {
                    let Some(range) = ast::RangeExpr::cast(node.clone()) else { continue };
                    for (operand, literal) in parenthesized(&range) {
                        if let Some(at) = with_parens(&within, &operand, &literal) {
                            out.push(of(Lint::NeedlessParensOnRangeLiterals, Some(at), Some(PARENS.into()), 0));
                        }
                    }
                    let range = InFile::new(source.file_id, range);
                    out.extend(
                        self.called_bounds(&range).map(|at| of(Lint::NeedlessParensOnRangeLiterals, Some(at), Some(PARENS.into()), 0)),
                    );
                }
                SyntaxKind::BIN_EXPR if lints.contains(&Lint::CmpNull) => match self.compares_null(expr) {
                    Verdict::Fires(message) => out.push(of(Lint::CmpNull, place().map(|(at, _)| at), Some(message.into()), 0)),
                    Verdict::Unknown => out.push(of(Lint::CmpNull, place().map(|(at, _)| at), None, 0)),
                    Verdict::Quiet => {}
                },
                // The place is worked out for a call of `Empty`'s alone: it takes the arguments around each of its tokens.
                SyntaxKind::CALL_EXPR if lints.contains(&Lint::DefaultInsteadOfIterEmpty) && self.is_of_empty(expr) => {
                    let place = place();
                    if !place.is_some_and(|(_, by_definition)| by_definition && has_type_argument(&within, &node)) {
                        let std = if crate_def_map(self.db, self.def.krate(self.db)).is_no_std() { "core" } else { "std" };
                        let message = format!("`{std}::iter::empty()` is the more idiomatic way");
                        out.push(of(Lint::DefaultInsteadOfIterEmpty, place.map(|(at, _)| at), Some(message.into()), 0));
                    }
                }
                _ => {}
            }
        }
        out.extend(self.calls(lints, &mut read));
        out.retain(|seen| lints.contains(&seen.lint));
        (out, read)
    }

    /// Whether rustc has the expression `expr` in a macro's definition: of one that is `written` in a file, or in arguments, it can be by a
    /// `$name` in the definition.
    pub(super) fn is_of_a_definition(&self, expr: ExprId, written: bool) -> bool {
        let Ok(source) = self.map.expr_syntax(expr) else { return !written };
        let Some(call) = source.file_id.macro_file().filter(|_| written) else { return !written };
        let node = source.value.syntax_node_ptr().to_node(&source.file_id.parse_or_expand(self.db));
        Expansion { db: self.db, spans: self.spans, call }.place(&node).is_none_or(|(_, by_definition)| by_definition)
    }

    /// What is found of an expression that is written in a file and has a macro's call for an operand: `zero!() as *const u8`. The
    /// syntax tier can't see what the call makes.
    fn on_a_call(&self, expr: ExprId, source: &ExprOrPatSource) -> Option<Seen> {
        let operands = match &self.body[expr] {
            Expr::Cast { expr, .. } => [*expr, *expr],
            Expr::BinaryOp { lhs, rhs, op: Some(BinaryOp::CmpOp(CmpOp::Eq { .. })) } => [*lhs, *rhs],
            _ => return None,
        };
        let is_made = |of: ExprId| self.map.expr_syntax(of).is_ok_and(|source| source.file_id.is_macro());
        if !operands.into_iter().any(is_made) {
            return None;
        }
        let node = source.value.syntax_node_ptr().to_node(&source.file_id.parse_or_expand(self.db));
        let (lint, message, since) = match node.kind() {
            SyntaxKind::CAST_EXPR => (Lint::ZeroPtr, Some(self.zero(expr, &node)?), if self.is_const() { 24 } else { 0 }),
            _ => match self.compares_null(expr) {
                Verdict::Fires(message) => (Lint::CmpNull, Some(message), 0),
                Verdict::Unknown => (Lint::CmpNull, None, 0),
                Verdict::Quiet => return None,
            },
        };
        let node = InFile::new(source.file_id, node);
        let place = expression(self.db, self.spans, &node).map(|(at, _)| at);
        Some(Seen { lint, expr: Some(expr), node, message: message.map(Cow::from), since, place, told: Told::Nothing })
    }

    /// The bounds that macros make of a range that is written in a file: `five!()..9`.
    fn on_called_bounds(&self, expr: ExprId, source: &ExprOrPatSource) -> Vec<Seen> {
        if !ast::RangeExpr::can_cast(source.value.syntax_node_ptr().kind()) {
            return Vec::new();
        }
        let node = source.value.syntax_node_ptr().to_node(&source.file_id.parse_or_expand(self.db));
        let Some(range) = ast::RangeExpr::cast(node.clone()) else { return Vec::new() };
        let seen = |at| Seen {
            lint: Lint::NeedlessParensOnRangeLiterals,
            expr: Some(expr),
            node: InFile::new(source.file_id, node.clone()),
            message: Some(PARENS.into()),
            since: 0,
            place: Some(at),
            told: Told::Nothing,
        };
        self.called_bounds(&InFile::new(source.file_id, range)).map(seen).collect()
    }

    /// Where rustc has the literals that are all a macro makes for a bound of `range`, with the parentheses that are a part of them, for
    /// those that have some.
    fn called_bounds(&self, range: &InFile<ast::RangeExpr>) -> impl Iterator<Item = At> {
        let bounds = [(range.value.start(), true), (range.value.end(), false)];
        bounds.into_iter().filter_map(|(bound, is_start)| {
            let bound = peel_parens(bound?).filter(|e| matches!(e, ast::Expr::MacroExpr(_)))?;
            let made = self.map.node_expr(range.with_value(&bound))?.as_expr()?;
            let source = self.map.expr_syntax(made).ok().filter(|_| matches!(self.body[made], Expr::Literal(_)))?;
            let node = source.map(|ptr| ptr.syntax_node_ptr().to_node(&source.file_id.parse_or_expand(self.db)));
            let literal = ast::Literal::cast(node.value.clone()).filter(|literal| may_lose_parens(literal, is_start))?;
            let within = Expansion { db: self.db, spans: self.spans, call: node.file_id.macro_file()? };
            let alone = within.written_whole(literal.syntax())?;
            expression(self.db, self.spans, &node).map(|(at, _)| at).filter(|at| *at != alone)
        })
    }

    /// What clippy says of the cast `expr`, at `node`, if it is a literal 0's to a pointer.
    fn zero(&self, expr: ExprId, node: &SyntaxNode) -> Option<&'static str> {
        let Expr::Cast { expr: from, .. } = self.body[expr] else { return None };
        let is_zero = matches!(self.body[from], Expr::Literal(Literal::Int(0, _) | Literal::Uint(0, _)));
        ast::CastExpr::cast(node.clone())?.ty().filter(|_| is_zero).and_then(|ty| zero_to(&ty))
    }

    /// What clippy says of the comparison `expr`: something if one side of it is a null and the other isn't.
    fn compares_null(&self, expr: ExprId) -> Verdict {
        let Expr::BinaryOp { lhs, rhs, op: Some(BinaryOp::CmpOp(CmpOp::Eq { .. })) } = &self.body[expr] else { return Verdict::Quiet };
        match (self.is_null(*lhs), self.is_null(*rhs)) {
            (Some(one), Some(other)) if one != other => Verdict::Fires(CMP_NULL),
            (Some(_), Some(_)) => Verdict::Quiet,
            _ => Verdict::Unknown,
        }
    }

    /// The places of the numbers and names in `node` itself that [`may_matter`] looks for, when a macro's arguments have them.
    fn looked_at(&self, call: MacroCallId, node: &SyntaxNode) -> Vec<(FileId, TextSize)> {
        if !matches!(node.kind(), SyntaxKind::LITERAL | SyntaxKind::PATH_EXPR | SyntaxKind::METHOD_CALL_EXPR) {
            return Vec::new();
        }
        // Of a method's call, its name: the rest are nodes of their own.
        let method = ast::MethodCallExpr::cast(node.clone()).map(|call| call.name_ref().map(|name| name.syntax().clone()));
        let of = method.unwrap_or_else(|| Some(node.clone()));
        let is_name = |t: &str| matches!(t, "null" | "null_mut" | "Empty") || calls::is_looked_for(t);
        let tokens = of.iter().flat_map(tokens).filter(|t| t.kind() != SyntaxKind::IDENT || is_name(t.text()));
        let map = call.expansion_span_map(self.db);
        let spans = tokens.map(|t| map.span_at(t.text_range().start())).filter(|span| span.ctx.is_root());
        let places = spans.map(|span| resolve_span(self.db, span)).map(|range| (range.file_id.file_id(self.db), range.range.start()));
        places.collect()
    }

    /// See [`stores::infer`].
    pub(super) fn infer(&self, expr: ExprId) -> Option<&InferenceResult<'_>> {
        stores::infer(self.db, self.def, self.body, expr)
    }

    /// Whether the body only runs, or may run, when a constant is computed.
    fn is_const(&self) -> bool {
        stores::is_const(self.db, self.def)
    }

    /// Whether the definition that wrote some of `node` is of another crate than the body.
    fn is_of_another_crate(&self, call: MacroCallId, node: &SyntaxNode) -> bool {
        let map = call.expansion_span_map(self.db);
        let made = tokens(node).filter_map(|t| map.span_at(t.text_range().start()).ctx.outer_expn(self.db));
        let mut krates = made.map(|by| MacroCallId::from(by).loc(self.db).def.krate);
        krates.any(|krate| krate != self.def.krate(self.db))
    }

    /// Whether `expr` is a call of `ptr::null` or `ptr::null_mut`. None when its callee has no type.
    fn is_null(&self, expr: ExprId) -> Option<bool> {
        let Expr::Call { callee, args } = &self.body[expr] else { return Some(false) };
        if !args.is_empty() || !matches!(self.body[*callee], Expr::Path(_)) {
            return Some(false);
        }
        let ty = self.infer(*callee)?.expr_ty(*callee);
        match ty.inner().internee {
            TyKind::FnDef(of, _) => Some(match of.0 {
                CallableDefId::FunctionId(f) => {
                    matches!(FunctionSignature::of(self.db, f).name.as_str(), "null" | "null_mut")
                        && is_core(self.db, f.krate(self.db))
                        && f.module(self.db).name(self.db).is_some_and(|name| name.as_str() == "ptr")
                }
                _ => false,
            }),
            _ if super::bodies::is_unknown(ty) => None,
            _ => Some(false),
        }
    }

    /// Whether the call `expr` is a function of std's `iter::Empty`, by its own name or by one that a `use` gives it: an alias of the type
    /// is another path for clippy.
    fn is_of_empty(&self, expr: ExprId) -> bool {
        let Expr::Call { callee, args } = &self.body[expr] else { return false };
        args.is_empty()
            && self.type_of_path(expr, *callee).is_some_and(|of| {
                StructSignature::of(self.db, of).name.as_str() == "Empty"
                    && is_core(self.db, of.krate(self.db))
                    && of.module(self.db).name(self.db).is_some_and(|name| name.as_str() == "empty")
            })
    }

    /// The struct that `callee`, in `expr`, names a function of.
    pub(super) fn type_of_path(&self, expr: ExprId, callee: ExprId) -> Option<StructId> {
        let Expr::Path(path) = &self.body[callee] else { return None };
        let mut resolver = self.def.resolver(self.db);
        let _ = resolver.update_to_inner_scope(self.db, self.def, expr);
        let of = match path.type_anchor() {
            Some(anchor) => match &self.body[anchor] {
                TypeRef::Path(inner) if path.segments().len() == 1 => resolver.resolve_path_in_type_ns_fully(self.db, inner),
                _ => None,
            },
            None => resolver.resolve_path_in_type_ns_fully(self.db, &HirPath::qualifier(path)?),
        };
        match of {
            Some(TypeNs::AdtId(AdtId::StructId(of))) => Some(of),
            _ => None,
        }
    }
}

/// Whether the call `node` is `<$t>::default()`, with a type from the arguments: it and the call are of two places, and clippy asks for
/// one.
fn has_type_argument(within: &Expansion<'_>, node: &SyntaxNode) -> bool {
    let callee = ast::CallExpr::cast(node.clone()).and_then(|call| match call.expr()? {
        ast::Expr::PathExpr(callee) => callee.path()?.qualifier()?.segment()?.type_anchor(),
        _ => None,
    });
    let ty = callee.and_then(|anchor| anchor.syntax().children().find_map(ast::Type::cast));
    ty.is_some_and(|ty| within.is_type_argument(ty.syntax()))
}

/// Where `literal` is with those of the parentheses around it in `operand` that are around it where it is written, too, if there are any:
/// in `($a)..` of a macro, they aren't.
fn with_parens(within: &Expansion<'_>, operand: &ast::Expr, literal: &ast::Literal) -> Option<At> {
    let alone = within.written_whole(literal.syntax())?;
    let mut at = alone;
    let around = literal.syntax().ancestors().skip(1).take_while(|n| operand.syntax().text_range().contains_range(n.text_range()));
    for parens in around {
        let ((file, from), (other, to)) = (within.written(&parens.first_token()?), within.written(&parens.last_token()?));
        if file == at.0 && other == at.0 && from.start() <= at.1.start() && at.1.end() <= to.end() {
            at.1 = from.cover(to);
        }
    }
    (at != alone).then_some(at)
}

/// Whether `krate` is core, which has what std hands on.
pub(super) fn is_core(db: &RootDatabase, krate: Crate) -> bool {
    matches!(krate.data(db).origin, CrateOrigin::Lang(LangCrateOrigin::Core))
}

pub(super) fn is_std(db: &RootDatabase, krate: Crate) -> bool {
    matches!(krate.data(db).origin, CrateOrigin::Lang(LangCrateOrigin::Std))
}

/// Whether a macro's arguments with the tokens of `within` may have something of `lints`.
pub(crate) fn may_matter(mut within: impl Iterator<Item = SyntaxToken>, lints: &[Lint]) -> bool {
    within.any(|token| lints_of(&token).iter().any(|lint| lints.contains(lint)))
}

/// The lints that `token`, in a macro's arguments, may be a part of a finding of.
pub(crate) fn lints_of(token: &SyntaxToken) -> Vec<Lint> {
    if token.kind() == SyntaxKind::IDENT && calls::is_looked_for(token.text()) {
        return calls::lints_of(token);
    }
    lint_of(token).into_iter().collect()
}

fn lint_of(token: &SyntaxToken) -> Option<Lint> {
    use SyntaxKind as K;
    match token.kind() {
        K::FLOAT_NUMBER | K::INT_NUMBER if known_constants(token.text()).next().is_some() => Some(Lint::ApproxConstant),
        K::INT_NUMBER if is_zero_cast(token) => Some(Lint::ZeroPtr),
        K::INT_NUMBER | K::FLOAT_NUMBER | K::CHAR | K::BYTE if is_parenthesized_bound(token) => Some(Lint::NeedlessParensOnRangeLiterals),
        K::IDENT if matches!(token.text(), "null" | "null_mut") => {
            let compares = |t: SyntaxToken| matches!(t.kind(), K::EQ2 | K::NEQ | K::EQ | K::BANG);
            token.parent()?.children_with_tokens().filter_map(NodeOrToken::into_token).any(compares).then_some(Lint::CmpNull)
        }
        K::IDENT if token.text() == "Empty" => {
            let mut after = std::iter::successors(token.next_token(), SyntaxToken::next_token).take(12);
            after.any(|t| t.text() == "default").then_some(Lint::DefaultInsteadOfIterEmpty)
        }
        _ => None,
    }
}

/// Whether `text` calls a macro that isn't one of std's.
pub(super) fn calls_a_macro(text: &str) -> bool {
    text.match_indices('!').any(|(at, _)| {
        let name = text[..at].trim_end();
        let name = &name[name.trim_end_matches(|c: char| c == '_' || c.is_alphanumeric()).len()..];
        let opens = text[at + 1..].trim_start().starts_with(['(', '[', '{']);
        opens && !name.is_empty() && !crate::printing::keeps_arguments(name)
    })
}

/// Whether what macros make of `code` may have something of `lints` that is in it: a body without it isn't read. A lint that is on
/// alone has nothing else to let its bodies through.
pub(super) fn has_a_part(code: &SyntaxNode, lints: &[Lint]) -> bool {
    let is_number = |t: &SyntaxToken| matches!(t.kind(), SyntaxKind::FLOAT_NUMBER | SyntaxKind::INT_NUMBER);
    // Not from the text: that of an expansion has no space in `return 3.14159`.
    let mut numbers = code.descendants_with_tokens().filter_map(NodeOrToken::into_token).filter(is_number);
    has_a_word(&code.text().to_string(), lints)
        || (lints.contains(&Lint::ApproxConstant) && numbers.any(|t| known_constants(t.text()).next().is_some()))
}

/// [`has_a_part`] of the text of a file, which isn't parsed for it.
pub(super) fn text_has_a_part(text: &str, lints: &[Lint]) -> bool {
    has_a_word(text, lints) || (lints.contains(&Lint::ApproxConstant) && numbers(text).any(|n| known_constants(n).next().is_some()))
}

/// [`has_a_part`] for the lints that a word or an operator tells.
fn has_a_word(text: &str, lints: &[Lint]) -> bool {
    let has = |lint| lints.contains(&lint);
    (has(Lint::ZeroPtr) && text.contains("as"))
        || (has(Lint::NeedlessParensOnRangeLiterals) && text.contains('('))
        // The operator too: a `use` may give `null` any name.
        || (has(Lint::CmpNull) && ["null", "==", "!="].iter().any(|part| text.contains(part)))
        || (has(Lint::DefaultInsteadOfIterEmpty) && text.contains("default"))
        || calls::has_a_word(text, lints)
}

/// Whether the `macro_rules!` `definition` may write something of `lints` that its arguments don't have.
pub(super) fn may_write(definition: &SyntaxNode, lints: &[Lint]) -> bool {
    let lints: Vec<Lint> = lints.iter().copied().filter(|lint| !calls::is_of_arguments(*lint)).collect();
    let has = |lint| lints.contains(&lint);
    let text = definition.text().to_string();
    has_a_part(definition, &lints)
        || (super::awaits::LINTS.iter().any(|lint| has(*lint)) && text.contains("await"))
        || (has(Lint::ModuloOne) && text.contains('%'))
        || (has(super::bounds::LINT) && text.contains('['))
        || super::shapes::may_write_a_comparison(&text, &lints)
        || super::shapes::may_write_a_result(&text, &lints)
        || ((has(Lint::NeedlessParensOnRangeLiterals) || has(Lint::ReversedEmptyRanges)) && text.contains(".."))
}

/// The numbers in `text`, as rustc's lexer has them.
fn numbers(text: &str) -> impl Iterator<Item = &str> {
    let mut at = 0;
    tokenize(text, FrontmatterAllowed::Yes).filter_map(move |token| {
        let start = at;
        at += token.len as usize;
        matches!(token.kind, TokenKind::Literal { kind: LiteralKind::Int { .. } | LiteralKind::Float { .. }, .. }).then(|| &text[start..at])
    })
}

/// See [`Made`]: a remainder that a macro's definition wrote, or a part of.
pub(super) fn remainder(of: &Of<'_>, expr: ExprId, right: ExprId) -> Option<Seen> {
    let source = of.map.expr_syntax(expr).ok()?;
    source.file_id.macro_file()?;
    let needs_types = consts::literal(of.body, right).is_none() && consts::may_fold(of.body, right);
    let infer = if needs_types { of.infer(right) } else { None };
    let consts = infer.map(|infer| consts::Consts::new(of.db, of.def, (of.body, of.map), infer));
    let message = match super::bodies::remainder(of.body, right, consts) {
        Verdict::Fires(message) => Some(message.into()),
        Verdict::Quiet => return None,
        Verdict::Unknown => None,
    };
    let node = InFile::new(source.file_id, source.value.syntax_node_ptr().to_node(&source.file_id.parse_or_expand(of.db)));
    let place = expression(of.db, of.spans, &node).map(|(at, _)| at);
    Some(Seen { lint: Lint::ModuloOne, expr: Some(expr), node, message, since: 0, place, told: Told::Nothing })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A body that calls none is left out, and what macros make of it with it. An `if !(a)` counts as a call: it costs a reading.
    #[test]
    fn a_call_of_a_macro_is_seen_in_any_text() {
        for text in ["same!(1)", "a::b! { }", "é_1![1]", "\"…\" same !(x)", "(m!(1))", "assert!(own!(1))"] {
            assert!(calls_a_macro(text), "{text}");
        }
        for text in ["", "a != (b)", "!(a)", "\"…!(\"", "assert!(a)", "println!(\"!\")"] {
            assert!(!calls_a_macro(text), "{text}");
        }
    }

    /// A number is one wherever it is, and a file's text and its tree say the same.
    #[test]
    fn a_number_is_seen_beside_anything() {
        let has = |code: &str| {
            let text = format!("macro_rules! m {{ () => {{ {code} }}; }} fn f() {{ {code}; }}");
            let tree = crate::nesting::tree(&text).expect("a tree");
            let parts: Vec<bool> = tree.syntax().children().map(|item| has_a_part(&item, &[Lint::ApproxConstant])).collect();
            assert_eq!(parts, [text_has_a_part(&text, &[Lint::ApproxConstant]); 2], "{code}");
            parts[0]
        };
        for code in
            ["3.14159", "3.14159_f64.sqrt()", "0.0..3.14159", "3.14159..4.0", "return 3.14159", "-3.14159", "é(3.14159)", "[3.14159]"]
        {
            assert!(has(code), "{code}");
        }
        for code in ["1.5", "0.0..1.5", "\"3.14159\"", "x3.a", "/* 3.14159 */ 1"] {
            assert!(!has(code), "{code}");
        }
    }

    /// A renamed `null` leaves the operator.
    #[test]
    fn a_comparison_may_be_of_a_null() {
        for text in ["p==nil()", "p != nil()", "$p == $q", "null()"] {
            assert!(text_has_a_part(text, &[Lint::CmpNull]), "{text}");
        }
        assert!(!text_has_a_part("p = nil()", &[Lint::CmpNull]));
    }
}
