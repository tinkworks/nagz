//! clippy's walk over what a call writes: which of the call's expressions are in an `unsafe` block of the macro's, and in none.

use crate::expansion::rules::{BEFORE, Expansion, From, Segment, Unsure, body, expressions};
use ra_ap_syntax::ast::{self, BlockModifier, HasArgList, HasGenericArgs, HasModuleItem};
use ra_ap_syntax::{AstNode, SyntaxKind, SyntaxNode};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

/// The macros of std that evaluate their arguments where they are.
pub(crate) const IN_PLACE: [&str; 22] = [
    "addr_of",
    "addr_of_mut",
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
    "format_args",
    "matches",
    "panic",
    "print",
    "println",
    "unimplemented",
    "unreachable",
    "vec",
    "write",
    "writeln",
];

/// Where the code that is walked is: how many statements and blocks of the macro's are around it, up to the body that it is in, and
/// the innermost `unsafe` block of the macro's, by its place in the definition.
#[derive(Clone, Copy, Default)]
struct Around {
    depth: u32,
    block: Option<usize>,
}

/// An expression's place in the call: clippy takes two at one place for one metavariable.
type Key = (usize, usize);

pub(super) struct Walk<'e> {
    expansion: &'e Expansion,
    year: u16,
    own: &'e dyn Fn(&str) -> bool,
    /// The blocks that each expression of the call is in, or `None` when it is also in none.
    seen: BTreeMap<Key, Option<BTreeSet<usize>>>,
    /// The parts of the call that something here can't tell of.
    unsure: Vec<Range<usize>>,
}

/// Whether clippy finds an expression of the call's where `e` is: what rustc writes in another way, as it does `a?`, has a place of
/// its own.
fn is_plain(e: &ast::Expr) -> bool {
    match e {
        ast::Expr::ParenExpr(p) => p.expr().is_some_and(|e| !matches!(e, ast::Expr::MacroExpr(_)) && is_plain(&e)),
        ast::Expr::BlockExpr(b) => matches!(b.modifier(), None | Some(BlockModifier::Unsafe(_))),
        ast::Expr::ArrayExpr(_)
        | ast::Expr::BinExpr(_)
        | ast::Expr::CallExpr(_)
        | ast::Expr::CastExpr(_)
        | ast::Expr::ClosureExpr(_)
        | ast::Expr::FieldExpr(_)
        | ast::Expr::IfExpr(_)
        | ast::Expr::IndexExpr(_)
        | ast::Expr::Literal(_)
        | ast::Expr::MatchExpr(_)
        | ast::Expr::MethodCallExpr(_)
        | ast::Expr::PathExpr(_)
        | ast::Expr::PrefixExpr(_)
        | ast::Expr::RangeExpr(_)
        | ast::Expr::RecordExpr(_)
        | ast::Expr::RefExpr(_)
        | ast::Expr::TupleExpr(_) => true,
        _ => false,
    }
}

/// The macro that `call` names, by its last name.
pub(crate) fn called(call: &ast::MacroCall) -> Option<String> {
    Some(call.path()?.segment()?.name_ref()?.text().trim_start_matches("r#").to_string())
}

/// The last name of the path that `e` calls.
fn callee(e: &ast::Expr) -> Option<String> {
    let ast::Expr::CallExpr(call) = e else { return None };
    let Some(ast::Expr::PathExpr(callee)) = call.expr() else { return None };
    Some(callee.path()?.segment()?.name_ref()?.text().to_string())
}

/// How many of the first arguments of the function `name` are expressions for sure: some of `core::arch`'s take the others as constants,
/// which rustc makes generic arguments of (`rustc_legacy_const_generics`), and those are no part of the body.
fn sure_arguments(name: &str) -> usize {
    // Arm's end in the type of a lane: `vshrq_n_u32`.
    let lane =
        || name.rsplit('_').next().is_some_and(|t| matches!(t.trim_start_matches(char::is_alphabetic), "8" | "16" | "32" | "64" | "128"));
    match name.as_bytes() {
        [b'_', b'm', b'm', ..] if name.contains("_set") => usize::MAX,
        [b'_', b'm', b'm', ..] => 1,
        [b'_', ..] => 0,
        [b'v', ..] if name.contains('_') && lane() => 1,
        _ => usize::MAX,
    }
}

impl<'e> Walk<'e> {
    /// The places of the `unsafe` blocks in the definition that clippy reports for a call that writes `expansion`. `depth` is 1 when
    /// the call is a statement or a whole body (what it writes in the place of an item has only bodies of its own), and `own` says whether the crate has a macro of a name.
    pub(super) fn blocks(
        expansion: &'e Expansion,
        depth: u32,
        year: u16,
        own: &'e dyn Fn(&str) -> bool,
    ) -> Result<BTreeSet<usize>, Unsure> {
        let list = body(&expansion.text, year).ok_or(Unsure)?;
        let mut walk = Walk { expansion, year, own, seen: BTreeMap::new(), unsure: Vec::new() };
        walk.list(&list, Around { depth, block: None }, 0)?;
        let known = |key: &Key| walk.unsure.iter().all(|u| u.end <= key.0 || key.1 <= u.start);
        Ok(walk.seen.iter().filter(|(key, _)| known(key)).filter_map(|(_, blocks)| blocks.as_ref()).flatten().copied().collect())
    }

    /// The place of `node` in the expansion, when the text that it is in starts at `base` there.
    fn place(node: &SyntaxNode, base: usize) -> Range<usize> {
        // An expression's own attributes and comments aren't part of it for the parser that made it.
        let range = node.text_range();
        let at = |offset| (usize::from(offset) + base).saturating_sub(BEFORE.len());
        at(range.start())..at(range.end())
    }

    fn segments(&self, at: &Range<usize>) -> &'e [Segment] {
        let all = &self.expansion.segments;
        &all[all.partition_point(|s| s.at.end <= at.start)..all.partition_point(|s| s.at.start < at.end)]
    }

    /// The place in the call of what is at `at`, when rustc gives it one there: it is an argument, or starts and ends with tokens of
    /// the call's.
    fn key(&self, at: &Range<usize>) -> Result<Option<Key>, Unsure> {
        let segments = self.segments(at);
        let (Some(first), Some(last)) = (segments.first(), segments.last()) else { return Err(Unsure) };
        Ok(match (first.from, last.from) {
            (From::Tokens, From::Tokens) => {
                let (start, end) = (first.of.start + (at.start - first.at.start), last.of.end - (last.at.end - at.end));
                // The macro may write its arguments in another order.
                Some((start.min(end), start.max(end)))
            }
            (From::Whole | From::Block, From::Whole | From::Block) if segments.len() == 1 => Some((first.of.start, first.of.end)),
            (From::Tokens, From::Whole | From::Block) | (From::Whole | From::Block, From::Tokens) => return Err(Unsure),
            _ => None,
        })
    }

    /// What the call gave to the code at `at` isn't known to be anywhere.
    fn give_up_on(&mut self, at: &Range<usize>) {
        let given = self.segments(at).iter().filter(|s| s.from != From::Rule).map(|s| s.of.clone());
        self.unsure.extend(given);
    }

    fn list(&mut self, list: &ast::StmtList, around: Around, base: usize) -> Result<(), Unsure> {
        for statement in list.statements() {
            let at = Self::place(statement.syntax(), base);
            // A statement of the call's own counts for none.
            let own = self.key(&at)?.is_some();
            let inside = Around { depth: around.depth + u32::from(!own), ..around };
            match statement {
                ast::Stmt::ExprStmt(s) => {
                    if let Some(e) = s.expr() {
                        self.expr(&e, inside, base)?;
                    }
                }
                ast::Stmt::LetStmt(s) => {
                    for node in s.pat().map(|p| p.syntax().clone()).into_iter().chain(s.ty().map(|t| t.syntax().clone())) {
                        self.constants(&node, base)?;
                    }
                    if let Some(e) = s.initializer() {
                        self.expr(&e, inside, base)?;
                    }
                    if let Some(e) = s.let_else().and_then(|e| e.block_expr()).and_then(|b| b.stmt_list()) {
                        self.list(&e, inside, base)?;
                    }
                }
                ast::Stmt::Item(item) => self.item(&item, base)?,
            }
        }
        list.tail_expr().map_or(Ok(()), |e| self.expr(&e, around, base))
    }

    /// The bodies in an item, each by itself.
    fn item(&mut self, item: &ast::Item, base: usize) -> Result<(), Unsure> {
        // Its head: what is in it and no body or member. The members of an `extern` block have no body.
        for child in item.syntax().children() {
            if !matches!(child.kind(), SyntaxKind::ASSOC_ITEM_LIST | SyntaxKind::ITEM_LIST) && !ast::Expr::can_cast(child.kind()) {
                self.constants(&child, base)?;
            }
        }
        let members = |list: Option<ast::AssocItemList>| list.into_iter().flat_map(|l| l.assoc_items()).map(ast::Item::from);
        match item {
            ast::Item::Fn(f) => f.body().map_or(Ok(()), |b| self.whole(&ast::Expr::BlockExpr(b), base)),
            ast::Item::Const(c) => c.body().map_or(Ok(()), |e| self.whole(&e, base)),
            ast::Item::Static(s) => s.body().map_or(Ok(()), |e| self.whole(&e, base)),
            ast::Item::Impl(i) => members(i.assoc_item_list()).try_for_each(|i| self.item(&i, base)),
            ast::Item::Trait(t) => members(t.assoc_item_list()).try_for_each(|i| self.item(&i, base)),
            ast::Item::Module(m) => m.item_list().into_iter().flat_map(|l| l.items()).try_for_each(|i| self.item(&i, base)),
            // A macro that is called, or defined, may write it anywhere.
            ast::Item::MacroCall(_) | ast::Item::MacroRules(_) | ast::Item::MacroDef(_) => {
                self.give_up_on(&Self::place(item.syntax(), base));
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// The constants in a type, a path or a pattern, as an array's length: each is a body of its own.
    fn constants(&mut self, node: &SyntaxNode, base: usize) -> Result<(), Unsure> {
        if let Some(e) = ast::Expr::cast(node.clone()) {
            return self.whole(&e, base);
        }
        match node.kind() {
            SyntaxKind::ATTR => Ok(()),
            SyntaxKind::MACRO_CALL => {
                self.give_up_on(&Self::place(node, base));
                Ok(())
            }
            _ => node.children().try_for_each(|child| self.constants(&child, base)),
        }
    }

    /// The whole of a body, which the blocks around it don't count for.
    fn whole(&mut self, e: &ast::Expr, base: usize) -> Result<(), Unsure> {
        let own = self.key(&Self::place(e.syntax(), base))?.is_some();
        self.expr(e, Around { depth: u32::from(!own), block: None }, base)
    }

    fn see(&mut self, key: Key, around: Around) {
        match around.block {
            Some(block) => {
                if let Some(blocks) = self.seen.entry(key).or_insert_with(|| Some(BTreeSet::new())) {
                    blocks.insert(block);
                }
            }
            None => {
                self.seen.insert(key, None);
            }
        }
    }

    fn expr(&mut self, e: &ast::Expr, around: Around, base: usize) -> Result<(), Unsure> {
        let at = Self::place(e.syntax(), base);
        if let Some(key) = self.key(&at)? {
            if !is_plain(e) {
                self.give_up_on(&at);
            } else if around.depth > 0 {
                self.see(key, around);
            }
            return Ok(());
        }
        match e {
            ast::Expr::BlockExpr(b) => {
                let Some(list) = b.stmt_list() else { return Err(Unsure) };
                match b.modifier() {
                    None | Some(BlockModifier::Label(_)) => self.list(&list, around, base),
                    Some(BlockModifier::Unsafe(token)) => {
                        let start = (usize::from(token.text_range().start()) + base).saturating_sub(BEFORE.len());
                        let segment = self.segments(&(start..start + 1)).first().filter(|s| s.from == From::Rule).ok_or(Unsure)?;
                        self.list(&list, Around { depth: around.depth + 1, block: Some(segment.of.start) }, base)
                    }
                    Some(_) => {
                        self.give_up_on(&at);
                        Ok(())
                    }
                }
            }
            // A body of its own: the blocks around it don't count.
            ast::Expr::ClosureExpr(c) => {
                let Some(inner) = c.body() else { return Err(Unsure) };
                for child in c.syntax().children().filter(|child| child != inner.syntax()) {
                    self.constants(&child, base)?;
                }
                self.whole(&inner, base)
            }
            ast::Expr::CallExpr(c) => {
                let sure = callee(e).map_or(usize::MAX, |name| sure_arguments(&name));
                if let Some(function) = c.expr() {
                    self.expr(&function, around, base)?;
                }
                for (n, e) in c.arg_list().into_iter().flat_map(|l| l.args()).enumerate() {
                    // A call of another one is no constant.
                    if n < sure || callee(&e).is_some_and(|name| name.starts_with("_mm")) {
                        self.expr(&e, around, base)?;
                    } else {
                        self.give_up_on(&Self::place(e.syntax(), base));
                    }
                }
                Ok(())
            }
            ast::Expr::MacroExpr(m) => self.call(m, &at, around, base),
            // The left side is a pattern when it is no place.
            ast::Expr::BinExpr(b)
                if matches!(b.op_kind(), Some(ast::BinaryOp::Assignment { op: None }))
                    && !matches!(
                        b.lhs(),
                        Some(ast::Expr::PathExpr(_) | ast::Expr::FieldExpr(_) | ast::Expr::IndexExpr(_) | ast::Expr::PrefixExpr(_))
                    ) =>
            {
                self.give_up_on(&at);
                Ok(())
            }
            // The length is a constant.
            ast::Expr::ArrayExpr(a) if a.semicolon_token().is_some() => {
                let mut both = a.syntax().children().filter_map(ast::Expr::cast);
                let (Some(element), Some(length)) = (both.next(), both.next()) else { return Err(Unsure) };
                self.expr(&element, around, base)?;
                self.whole(&length, base)
            }
            ast::Expr::AsmExpr(_) | ast::Expr::FormatArgsExpr(_) | ast::Expr::OffsetOfExpr(_) => {
                self.give_up_on(&at);
                Ok(())
            }
            ast::Expr::MethodCallExpr(m) => {
                if let Some(list) = m.generic_arg_list() {
                    self.constants(list.syntax(), base)?;
                }
                for e in m.receiver().into_iter().chain(m.arg_list().into_iter().flat_map(|l| l.args())) {
                    self.expr(&e, around, base)?;
                }
                Ok(())
            }
            _ => self.children(e.syntax(), around, base),
        }
    }

    /// The expressions right in `node`, past what holds them.
    fn children(&mut self, node: &SyntaxNode, around: Around, base: usize) -> Result<(), Unsure> {
        for child in node.children() {
            if let Some(e) = ast::Expr::cast(child.clone()) {
                self.expr(&e, around, base)?;
                continue;
            }
            match child.kind() {
                SyntaxKind::ARG_LIST
                | SyntaxKind::MATCH_ARM_LIST
                | SyntaxKind::MATCH_ARM
                | SyntaxKind::MATCH_GUARD
                | SyntaxKind::RECORD_EXPR_FIELD_LIST => self.children(&child, around, base)?,
                SyntaxKind::RECORD_EXPR_FIELD => {
                    let field = ast::RecordExprField::cast(child.clone());
                    if field.is_some_and(|f| f.colon_token().is_none()) {
                        // `S { $x }`: the name is the expression.
                        self.give_up_on(&Self::place(&child, base));
                    } else {
                        self.children(&child, around, base)?;
                    }
                }
                // A type, a path or a pattern.
                _ => self.constants(&child, base)?,
            }
        }
        Ok(())
    }

    /// The arguments of a macro that the definition calls.
    fn call(&mut self, m: &ast::MacroExpr, at: &Range<usize>, around: Around, base: usize) -> Result<(), Unsure> {
        if self.segments(at).iter().all(|s| s.from == From::Rule) {
            return Ok(());
        }
        let call = m.macro_call().ok_or(Unsure)?;
        let in_place = called(&call).filter(|name| IN_PLACE.contains(&name.as_str()) && !(self.own)(name));
        let Some(group) = call.token_tree().filter(|_| in_place.is_some() && around.depth > 0) else {
            self.give_up_on(at);
            return Ok(());
        };
        // The text that `group` is in, as far as its places need it.
        let text = group.syntax().ancestors().last().map_or_else(String::new, |root| root.text().to_string());
        let Ok(arguments) = expressions(group.syntax(), &text, self.year, in_place.is_some_and(|name| name == "matches")) else {
            self.give_up_on(at);
            return Ok(());
        };
        for argument in arguments {
            let start = argument.start + base - BEFORE.len();
            let list = body(&text[argument.clone()], self.year).ok_or(Unsure)?;
            let Some(e) = list.tail_expr().filter(|_| list.statements().next().is_none()) else {
                self.give_up_on(&(start..start + argument.len()));
                continue;
            };
            // rustc puts a literal in the text that is printed.
            let mut inner = e.clone();
            while let ast::Expr::ParenExpr(p) = &inner {
                let Some(e) = p.expr() else { break };
                inner = e;
            }
            if matches!(inner, ast::Expr::Literal(_)) {
                self.give_up_on(&(start..start + argument.len()));
            } else {
                self.expr(&e, around, start)?;
            }
        }
        Ok(())
    }
}
