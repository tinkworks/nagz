//! Where rustc says that an expression is which a macro makes: a port of what `Span::to` (`rustc_span/src/lib.rs`) and the parser
//! (`interpolated_or_expr_span` and its callers in `rustc_parse/src/parser/expr.rs`) of 1.100.1 make of the spans of its tokens.
//!
//! A token of the definition is there. One of the arguments is where it is written, and rustc knows the `$name` that it came by, and
//! takes that when it joins it with something of the definition. So `$x % 1` starts at `$x`, and `$x.$f % 1` at `$f` for a
//! `$f:ident` and at the `%` for two `:tt`s. rust-analyzer doesn't keep the `$name`: it is read off the definition, between the
//! tokens around it that the definition wrote.

use ra_ap_hir_expand::attrs::AttrId;
use ra_ap_hir_expand::{AstId, HirFileId, InFile, MacroCallId, MacroCallKind, MacroCallLoc, MacroDefId, MacroDefKind, resolve_span};
use ra_ap_ide_db::RootDatabase;
use ra_ap_ide_db::base_db::{Crate, SourceDatabase};
use ra_ap_syntax::ast::RangeItem;
use ra_ap_syntax::{AstNode, NodeOrToken, SyntaxKind, SyntaxNode, SyntaxToken, TextRange, TextSize, ast};
use ra_ap_vfs::FileId;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

/// A file and a place in it.
pub(crate) type At = (FileId, TextRange);

/// How a macro takes an argument.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// `tt`: the token as it is.
    Token,
    /// `ident` and `lifetime`: a token that stands where the `$name` does.
    Name,
    /// The others: tokens in delimiters that aren't seen, which stand where the `$name` does.
    Group,
}

/// A `$name` that has its own place beside the others of [`Kind::Group`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Whole {
    Statement,
    Block,
}

/// The `$name` that a token of the arguments came by.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Variable {
    Of {
        kind: Kind,
        at: TextRange,
        is_path: bool,
        /// It is a `stmt` or a `block`.
        whole: Option<Whole>,
    },
    /// A `$($name)*` of single tokens: rustc doesn't keep the name of those.
    Untold,
    /// This can't tell which.
    Unknown,
}

/// Whether an outer macro's `$name` gave a token on: see [`Expansion::outer`].
enum Outer {
    None,
    By(Kind),
    Unknown,
}

/// A rustc `Span`: of the definition, or of the arguments.
#[derive(Clone, Copy, Debug)]
enum Span {
    Definition(TextRange),
    /// With the place of the `$name` that is all of it.
    Argument(TextRange, Option<TextRange>),
}

impl Span {
    /// `Span::to`.
    fn to(self, end: Span) -> Span {
        let (from, to) = match (self, end) {
            (Span::Argument(a, of), Span::Argument(b, _)) => return Span::Argument(a.cover(b), of.filter(|_| a == b)),
            (Span::Definition(a), Span::Definition(b)) => (Some(a), Some(b)),
            (Span::Definition(a), Span::Argument(_, b)) => (Some(a), b),
            (Span::Argument(_, a), Span::Definition(b)) => (a, Some(b)),
        };
        // One that can't be where the other is leaves the definition's.
        let (from, to) = (from.or(to), to.or(from));
        from.zip(to).map_or(self, |(from, to)| Span::Definition(from.cover(to)))
    }
}

/// What was worked out of the expansions that were asked for, on any thread: many bodies may be of one.
#[derive(Default)]
pub(super) struct Spans(Mutex<HashMap<MacroCallId, Arc<OnceLock<Arc<Writers>>>>>);

/// Who wrote the tokens of an expansion.
#[derive(Default)]
struct Writers {
    /// The `$name` that each token of the arguments came by, by where it starts, for those that can be told.
    variables: HashMap<TextSize, Variable>,
    /// The file that has the first token of the definition's.
    definition: Option<FileId>,
}

/// One macro call's expansion.
pub(super) struct Expansion<'a> {
    pub(super) db: &'a RootDatabase,
    pub(super) spans: &'a Spans,
    pub(super) call: MacroCallId,
}

/// The tokens of `node` but spaces and comments.
pub(super) fn tokens(node: &SyntaxNode) -> impl Iterator<Item = SyntaxToken> + use<> {
    node.descendants_with_tokens().filter_map(NodeOrToken::into_token).filter(|t| !t.kind().is_trivia())
}

/// What is written of a macro's call where it is called: all of a `name!(..)` but its attributes and its `;`, an attribute with its `#[ ]`, or
/// the name in a `derive`.
pub(super) fn call_tokens(db: &RootDatabase, call: &MacroCallLoc) -> Option<Vec<SyntaxToken>> {
    match &call.kind {
        MacroCallKind::FnLike { ast_id, .. } => {
            let node = ast_id.to_node(db);
            let parts = [node.path()?.syntax().clone(), node.token_tree()?.syntax().clone()];
            Some(parts.iter().flat_map(tokens).collect())
        }
        MacroCallKind::Attr { ast_id, censored_attr_ids, .. } => {
            let (around, own) = censored_attr_ids.invoc_attr().find_attr_range(db, call.krate, *ast_id);
            // With its `#[ ]`, unless a `cfg_attr` has it.
            let is_own = around.syntax().children().any(|of| of == *own.syntax());
            Some(tokens(if is_own { around.syntax() } else { own.syntax() }).collect())
        }
        MacroCallKind::Derive { ast_id, derive_attr_index, derive_index, .. } => {
            derive_tokens(db, call.krate, *ast_id, *derive_attr_index, *derive_index).map(|(_, name)| name)
        }
    }
}

/// The `derive` that `attr` is on the type `of`, and what is written of its macro number `index`.
pub(super) fn derive_tokens(
    db: &RootDatabase,
    krate: Crate,
    of: AstId<ast::Adt>,
    attr: AttrId,
    index: u32,
) -> Option<(SyntaxNode, Vec<SyntaxToken>)> {
    let (_, own) = attr.find_attr_range(db, krate, of);
    let names = own.syntax().descendants().find(|n| n.kind() == SyntaxKind::TOKEN_TREE)?;
    let inner: Vec<_> = tokens(&names).filter(|t| !matches!(t.kind(), SyntaxKind::L_PAREN | SyntaxKind::R_PAREN)).collect();
    let name = inner.split(|t| t.kind() == SyntaxKind::COMMA).nth(index as usize)?.to_vec();
    Some((own.syntax().clone(), name))
}

/// Where rustc says that what `file` has from `first` to `last` is, and whether a macro has it: an item, or a call.
pub(super) fn ends(db: &RootDatabase, spans: &Spans, file: HirFileId, first: &SyntaxToken, last: &SyntaxToken) -> Option<(At, bool)> {
    let Some(call) = file.macro_file() else {
        let range = TextRange::new(first.text_range().start(), last.text_range().end());
        return Some(((file.original_file(db).file_id(db), range), false));
    };
    let within = Expansion { db, spans, call };
    if let Some(from) = within.by_proc_macro(first) {
        let to = within.by_proc_macro(last).unwrap_or_else(|| within.written(last));
        let at = if from.0 == to.0 && from.1.start() <= to.1.end() { (from.0, from.1.cover(to.1)) } else { from };
        return Some((super::disallowed::with_dollar(db, at), true));
    }
    let (at, by_definition) = within.between(first, last)?;
    // What one macro writes and hands to another is an argument there, and no file's.
    let by_macro = [first, last].iter().any(|end| within.writer(end).is_some());
    Some((super::disallowed::with_dollar(db, at), by_definition || by_macro))
}

/// What `expr` goes on from, with a `.b`, a `(..)`, a `[..]` or a `?`.
fn goes_on_from(expr: &ast::Expr) -> Option<ast::Expr> {
    match expr {
        ast::Expr::FieldExpr(e) => e.expr(),
        ast::Expr::MethodCallExpr(e) => e.receiver(),
        ast::Expr::CallExpr(e) => e.expr(),
        ast::Expr::IndexExpr(e) => e.base(),
        ast::Expr::TryExpr(e) => e.expr(),
        ast::Expr::AwaitExpr(e) => e.expr(),
        _ => None,
    }
}

/// The call of a proc macro, around what `file` has, that rust-analyzer means by the place `at`: it has a span of the call at the macro's function, whose
/// file has no code that such a macro may be given.
pub(super) fn called_at(db: &RootDatabase, file: HirFileId, at: At) -> Option<MacroCallId> {
    let mut calls = std::iter::successors(file.macro_file(), |call| call.loc(db).kind.file_id().macro_file());
    calls.find(|call| match call.loc(db).def.kind {
        MacroDefKind::ProcMacro(definition, ..) => {
            definition.file_id.file_id().is_some_and(|of| of.file_id(db) == at.0)
                && definition.to_node(db).syntax().text_range().contains_range(at.1)
        }
        _ => false,
    })
}

fn solid(token: &SyntaxToken, step: fn(&SyntaxToken) -> Option<SyntaxToken>) -> impl Iterator<Item = SyntaxToken> + use<> {
    std::iter::successors(step(token), step).filter(|t| !t.kind().is_trivia())
}

/// The parentheses around the expression `node`, innermost first, through the calls of macros that make it.
fn parens_around(db: &RootDatabase, node: &InFile<SyntaxNode>) -> impl Iterator<Item = InFile<SyntaxNode>> {
    use SyntaxKind as K;
    let around = node.as_ref().ancestors_with_macros(db).skip(1);
    let around = around.take_while(|n| matches!(n.kind(), K::PAREN_EXPR | K::MACRO_EXPR | K::MACRO_CALL | K::MACRO_STMTS));
    around.filter(|n| n.kind() == K::PAREN_EXPR)
}

/// Whether [`expression`] may say more of `node` than where its own tokens are.
pub(super) fn has_parens(db: &RootDatabase, node: &InFile<SyntaxNode>) -> bool {
    parens_around(db, node).next().is_some()
}

/// [`expression`] without the parentheses around it: rustc's `range_span`.
pub(super) fn without_parens(db: &RootDatabase, spans: &Spans, node: &InFile<SyntaxNode>) -> Option<(At, bool)> {
    match node.file_id.macro_file() {
        Some(call) => Expansion { db, spans, call }.place(&node.value),
        None => Some(((node.file_id.original_file(db).file_id(db), node.value.text_range()), false)),
    }
}

/// Where rustc says that the expression `node` is, and whether a definition has it. The parentheses around it are a part of it when they are
/// around it where it is written: not a definition's around a `$name`. None when this can't tell.
pub(super) fn expression(db: &RootDatabase, spans: &Spans, node: &InFile<SyntaxNode>) -> Option<(At, bool)> {
    let place_of = |node: &InFile<SyntaxNode>| without_parens(db, spans, node);
    let mut place = place_of(node)?;
    for parens in parens_around(db, node) {
        let is_put_around = |call| parens.value.first_token().is_some_and(|t| Expansion { db, spans, call }.is_put_around(&t));
        if parens.file_id.macro_file().is_some_and(is_put_around) {
            continue;
        }
        // Those that an outer macro's `$name:expr` got are the arguments of this one, and have no place: nobody wrote them.
        let Some(outer) = place_of(&parens) else { continue };
        match outer {
            outer if outer.0.0 == place.0.0 && outer.0.1.contains_range(place.0.1) => place = outer,
            _ => break,
        }
    }
    Some(place)
}

impl Expansion<'_> {
    /// Where `token` is written: what a proc macro put at its call is there.
    pub(super) fn written(&self, token: &SyntaxToken) -> At {
        self.by_proc_macro(token).unwrap_or_else(|| self.resolved(token))
    }

    /// Where rust-analyzer has `token`. It has what a proc macro put at its call at the macro's function.
    fn resolved(&self, token: &SyntaxToken) -> At {
        let range = resolve_span(self.db, self.call.expansion_span_map(self.db).span_at(token.text_range().start()));
        (range.file_id.file_id(self.db), range.range)
    }

    /// The macro whose definition wrote `token`: none for what a file has.
    pub(super) fn writer(&self, token: &SyntaxToken) -> Option<MacroCallId> {
        self.call.expansion_span_map(self.db).span_at(token.text_range().start()).ctx.outer_expn(self.db).map(MacroCallId::from)
    }

    /// Whether rustc has `node` in a file and not in what a macro makes, by its ends: it is from the arguments of the outermost call, and no
    /// definition puts it together.
    pub(super) fn is_given(&self, node: &SyntaxNode) -> bool {
        let is_a_file_s = |token: Option<SyntaxToken>| token.is_some_and(|t| self.writer(&t).is_none());
        if !is_a_file_s(tokens(node).next()) || !is_a_file_s(tokens(node).last()) {
            return false;
        }
        // The braces of a block are of one token tree, and most of what is asked here is one.
        node.kind() == SyntaxKind::STMT_LIST || !matches!(self.span(node), Some(Span::Definition(_)))
    }

    /// Where rustc has the ends of `part`, an argument of the call of a std macro that has `beside` too: in the definition that wrote
    /// `beside`, for what that has a `$name` for, but not when one that isn't a name is all of `part`.
    pub(super) fn ends_beside(&self, part: &SyntaxNode, beside: &SyntaxToken) -> Option<(At, At)> {
        let (first, last) = (tokens(part).next()?, tokens(part).last()?);
        let written = (self.written(&first), self.written(&last));
        let Some(call) = self.writer(beside) else { return Some(written) };
        let by = Expansion { db: self.db, spans: self.spans, call };
        let root = HirFileId::from(call).parse_or_expand(self.db);
        // A token is where it is written, whatever number of calls it went through.
        let there = |token: &SyntaxToken| tokens(&root).find(|t| t.kind() == token.kind() && by.written(t) == self.written(token));
        let (Some(from), Some(to)) = (there(&first), there(&last)) else { return Some(written) };
        let file = by.definition_file()?;
        let all: Vec<_> = tokens(part).filter_map(|t| there(&t)).collect();
        // `$e.0` is put together by the definition, whatever `$e` is.
        let is_mixed = all.iter().any(|t| by.is_by_definition(t));
        let names: Vec<_> = all.iter().map(|t| by.variable(t)).collect();
        let is_one = !is_mixed
            && names.windows(2).all(|pair| pair[0] == pair[1])
            && matches!(names.first(), Some(Variable::Of { kind: Kind::Group, .. }));
        let end = |token: &SyntaxToken, written: At| match by.variable(token) {
            Variable::Of { kind, at, .. } if !is_one && (is_mixed || kind != Kind::Token) && !by.is_by_definition(token) => (file, at),
            _ => written,
        };
        Some((end(&from, written.0), end(&to, written.1)))
    }

    /// The macros that wrote `token`, innermost first: rustc's `macro_backtrace`.
    pub(super) fn writers(&self, token: &SyntaxToken) -> Vec<MacroDefId> {
        let mut out = Vec::new();
        let mut context = self.call.expansion_span_map(self.db).span_at(token.text_range().start()).ctx;
        while let Some(call) = context.outer_expn(self.db) {
            let of = MacroCallId::from(call).loc(self.db);
            out.push(of.def);
            context = of.ctxt;
        }
        out
    }

    /// Whether the definition wrote `token`, and not the arguments.
    pub(super) fn is_by_definition(&self, token: &SyntaxToken) -> bool {
        self.writer(token) == Some(self.call) && !self.is_put_around(token)
    }

    /// Whether `token` is a parenthesis that nobody wrote: rust-analyzer puts them around the `x + 1` of a `$name:expr`, and says that
    /// they are where the definition has the name.
    pub(super) fn is_put_around(&self, token: &SyntaxToken) -> bool {
        matches!(token.kind(), SyntaxKind::L_PAREN | SyntaxKind::R_PAREN)
            && self.writer(token) == Some(self.call)
            && !self.is_a_proc_macro_s()
            && self.in_definition(token, false).is_some_and(|t| t.kind() != token.kind())
    }

    /// The tokens of `node` that somebody wrote.
    fn written_tokens(&self, node: &SyntaxNode) -> Vec<SyntaxToken> {
        tokens(node).filter(|t| !self.is_put_around(t)).collect()
    }

    /// Whether the text `at` begins and ends as `node` does: what a proc macro put at something else doesn't.
    pub(super) fn is_there(&self, node: &SyntaxNode, (file, range): At) -> bool {
        let Some(text) = self.db.file_text(file).text(self.db).get(range.start().into()..range.end().into()) else { return false };
        let all = self.written_tokens(node);
        let (Some(first), Some(last)) = (all.first(), all.last()) else { return false };
        // It may have more parentheses around it there.
        let is_around = |c: char| matches!(c, '(' | ')') || c.is_whitespace();
        [text, text.trim_start_matches(is_around)].iter().any(|text| text.starts_with(first.text()))
            && [text, text.trim_end_matches(is_around)].iter().any(|text| text.ends_with(last.text()))
    }

    /// Where all of the tokens of `node` are written, if that is one place.
    pub(super) fn written_whole(&self, node: &SyntaxNode) -> Option<At> {
        let all = self.written_tokens(node);
        let (first, last) = (all.first()?, all.last()?);
        let writer = self.writer(first);
        let ((file, from), (other, to)) = (self.written(first), self.written(last));
        let is_one = file == other && from.start() <= to.end() && all.iter().all(|t| self.writer(t) == writer);
        is_one.then(|| (file, from.cover(to)))
    }

    /// Where rustc says that the expression `node` is, and whether the definition has it. None when this can't tell.
    pub(super) fn place(&self, node: &SyntaxNode) -> Option<(At, bool)> {
        if !tokens(node).any(|t| self.is_by_definition(&t)) {
            // All from the arguments. A `$name` or two may be all that the definition has of it.
            let variables: Vec<_> = tokens(node).map(|t| self.variable(&t)).collect();
            let is_one = variables.windows(2).all(|v| v[0] == v[1]) || variables.contains(&Variable::Unknown);
            if is_one {
                return Some((self.written_whole(node)?, false));
            }
        }
        match self.span(node)? {
            Span::Definition(range) => {
                let of = self.definition_file()?;
                Some(((of, range), true))
            }
            Span::Argument(..) => Some((self.written_whole(node).or_else(|| self.given_by_a_proc_macro(node))?, false)),
        }
    }

    /// Where rustc has the expression `node` in a file, though a proc macro made it with a token of its own in the middle: only its ends count, and what
    /// they are joined through. None for what isn't such a one.
    pub(super) fn given_by_a_proc_macro(&self, node: &SyntaxNode) -> Option<At> {
        if !self.is_a_proc_macro_s() || !matches!(self.span(node), Some(Span::Argument(..))) {
            return None;
        }
        self.joined(&[tokens(node).next()?, tokens(node).last()?])
    }

    /// Where what is from one of `ends` to the other is. None for what a macro has a part in, or two files.
    pub(super) fn joined(&self, ends: &[SyntaxToken; 2]) -> Option<At> {
        let ((file, from), (other, to)) = (self.written(&ends[0]), self.written(&ends[1]));
        let is_one = file == other && from.start() <= to.end() && ends.iter().all(|end| self.writer(end).is_none());
        is_one.then(|| (file, from.cover(to)))
    }

    /// Where rustc says that an item from `first` to `last` is, without the attributes above it, and whether the definition has it.
    pub(super) fn between(&self, first: &SyntaxToken, last: &SyntaxToken) -> Option<(At, bool)> {
        let ends = (self.written(first), self.written(last));
        let is_given = !self.is_by_definition(first) && !self.is_by_definition(last) && self.variable(first) == self.variable(last);
        let whole = || (ends.0.0 == ends.1.0 && ends.0.1.start() <= ends.1.1.end()).then(|| (ends.0.0, ends.0.1.cover(ends.1.1)));
        if is_given {
            return Some((whole()?, false));
        }
        match self.token(first)?.to(self.token(last)?) {
            Span::Definition(range) => Some(((self.definition_file()?, range), true)),
            Span::Argument(..) => Some((whole()?, false)),
        }
    }

    /// Whether the type `ty` in `<$t>::f()` is a `$t:ty`, or something else that has another place than the definition.
    pub(super) fn is_type_argument(&self, ty: &SyntaxNode) -> bool {
        let is_path = |t| matches!(self.variable(&t), Variable::Of { is_path: true, .. });
        !tokens(ty).any(|t| self.is_by_definition(&t) || is_path(t))
    }

    /// Where rustc has `token`, which a proc macro wrote: where the macro says, or at its call, which is a `derive`'s name, an attribute, or
    /// all of a call. None when no proc macro wrote it.
    pub(super) fn by_proc_macro(&self, token: &SyntaxToken) -> Option<At> {
        let context = self.call.expansion_span_map(self.db).span_at(token.text_range().start()).ctx;
        // What a `macro_rules!` that a proc macro wrote has in its definition is that proc macro's.
        let contexts = std::iter::successors(Some(context), |context| (!context.is_root()).then(|| context.parent(self.db)));
        let by = contexts.map_while(|context| context.outer_expn(self.db)).find_map(|of| {
            let call = MacroCallId::from(of).loc(self.db);
            let MacroDefKind::ProcMacro(definition, ..) = call.def.kind else { return None };
            Some((call, definition))
        });
        // rust-analyzer has a span of the call at the macro's function.
        let written = self.resolved(token);
        let call = match by {
            Some((_, definition)) if definition.file_id.file_id().is_none_or(|of| of.file_id(self.db) != written.0) => {
                return Some(written);
            }
            Some((call, _)) => call,
            // One that has the names of the arguments is no macro's to rustc, wherever it is.
            None => called_at(self.db, self.call.into(), written)?.loc(self.db),
        };
        // What is there of the call, in its file or in what a macro made.
        let parts = call_tokens(self.db, call)?;
        if let MacroCallKind::FnLike { ast_id, .. } = &call.kind
            && let Some(by) = self.around(call.kind.file_id())
            && by.by_proc_macro(parts.first()?).is_none()
        {
            return Some(by.place(ast_id.to_node(self.db).syntax())?.0);
        }
        let place = |token: &SyntaxToken| match (self.around(call.kind.file_id()), call.kind.file_id()) {
            (Some(by), _) => by.by_proc_macro(token).unwrap_or_else(|| by.written(token)),
            (None, file) => (file.original_file(self.db).file_id(self.db), token.text_range()),
        };
        let (from, to) = (place(parts.first()?), place(parts.last()?));
        (from.0 == to.0).then(|| (from.0, from.1.cover(to.1)))
    }

    /// Whether `token`, which a proc macro put at something that it was given, may be in a definition to rustc: what came by an outer macro's `$name:expr`
    /// is a group to the proc macro, with a place of its own where the definition has the name. rust-analyzer gives it that of the tokens in it.
    pub(super) fn may_be_a_group_s(&self, token: &SyntaxToken) -> bool {
        let calls = std::iter::successors(Some(self.call), |call| call.loc(self.db).kind.file_id().macro_file());
        let Some(by) = calls.map(|call| call.loc(self.db)).find(|call| matches!(call.def.kind, MacroDefKind::ProcMacro(..))) else {
            return false;
        };
        let Some(outer) = self.around(by.kind.file_id()) else { return false };
        let at = self.written(token);
        let root = HirFileId::from(outer.call).parse_or_expand(self.db);
        let mut there = tokens(&root).filter(|t| !outer.is_by_definition(t) && outer.written(t) == at);
        there.any(|t| matches!(outer.variable(&t), Variable::Of { kind: Kind::Group, .. } | Variable::Unknown))
    }

    /// Whether a proc macro made this: it has no `$name`s.
    fn is_a_proc_macro_s(&self) -> bool {
        matches!(self.call.loc(self.db).def.kind, MacroDefKind::ProcMacro(..))
    }

    /// The expansion that `file` is, if it is one.
    fn around(&self, file: HirFileId) -> Option<Expansion<'_>> {
        file.macro_file().map(|call| Expansion { db: self.db, spans: self.spans, call })
    }

    /// The macro whose definition rustc has the expression `node` in, or none for a file: its `SyntaxContext`.
    pub(super) fn context(&self, node: &SyntaxNode) -> Option<MacroCallId> {
        match self.place(node) {
            Some((_, true)) => Some(self.call),
            _ => self.writer(&self.written_tokens(node).into_iter().next()?),
        }
    }

    /// Whether the definition has a `$name:ident` or a `$name:path` for `token`: rustc has what that begins in the definition.
    pub(super) fn is_a_name(&self, token: &SyntaxToken) -> bool {
        !self.is_by_definition(token)
            && matches!(self.variable(token), Variable::Of { kind: Kind::Name, .. } | Variable::Of { is_path: true, .. })
    }

    /// Where the definition has the `$name:path` that is all of the expression or type `node`: rustc has it there, and not in the arguments.
    pub(super) fn path_argument(&self, node: &SyntaxNode) -> Option<At> {
        let (first, last) = (tokens(node).next()?, tokens(node).last()?);
        let Variable::Of { is_path: true, at, .. } = self.variable(&first) else { return None };
        let is_of_it = |t: &SyntaxToken| matches!(self.variable(t), Variable::Of { at: of, .. } if of == at);
        // An argument in it, as the `u8` of a `Vec<u8>`, is where it is written.
        let beside = [solid(&first, SyntaxToken::prev_token).next(), solid(&last, SyntaxToken::next_token).next()];
        let is_all = tokens(node).all(|t| is_of_it(&t)) && !beside.iter().flatten().any(is_of_it);
        is_all.then(|| Some((self.definition_file()?, at)))?
    }

    /// Whether rustc has what `token`, from the arguments, begins in the definition though that has nothing beside the `$name`: a name, a path or a
    /// block, and of a statement that `token` `starts_a_statement` any `$name` that the parser takes whole, but a `stmt`.
    pub(super) fn is_put_there(&self, token: &SyntaxToken, starts_a_statement: bool) -> bool {
        if !matches!(self.call.loc(self.db).def.kind, MacroDefKind::Declarative(..)) || self.is_by_definition(token) {
            return false;
        }
        match self.variable(token) {
            Variable::Of { kind: Kind::Name, .. } | Variable::Of { is_path: true, .. } | Variable::Of { whole: Some(Whole::Block), .. } => {
                true
            }
            Variable::Of { kind: Kind::Token, .. } | Variable::Of { whole: Some(Whole::Statement), .. } | Variable::Untold => false,
            Variable::Of { .. } | Variable::Unknown => starts_a_statement,
        }
    }

    /// Whether the definition has a `$name:ident` for `token`.
    pub(super) fn is_an_ident(&self, token: &SyntaxToken) -> bool {
        !self.is_by_definition(token) && matches!(self.variable(token), Variable::Of { kind: Kind::Name, .. })
    }

    /// Where rustc has the type or the start of a path `node`, whose last name `name` [`is_an_ident`](Self::is_an_ident). A type is where the
    /// definition has it; one that `is_before` another name is joined with the name alone, which rustc has at the first use of the `$name`, unless
    /// an outer macro's `$name` gave it. None when this can't tell.
    pub(super) fn named_type(&self, node: &SyntaxNode, name: &SyntaxToken, is_before: bool) -> Option<At> {
        let Variable::Of { at, .. } = self.variable(name) else { return None };
        let ends = (self.token(&tokens(node).next()?)?, self.token(&tokens(node).last()?)?);
        let Span::Definition(range) = ends.0.to(ends.1) else { return None };
        let range = match self.outer(name) {
            Outer::Unknown if is_before => return None,
            Outer::None if is_before => range.cover(self.first_use(at)?),
            _ => range,
        };
        Some((self.definition_file()?, range))
    }

    /// The file of the definition.
    fn definition_file(&self) -> Option<FileId> {
        self.written_by_all().definition.or_else(|| Some(self.arm()?.1))
    }

    /// The span of a token, as the parser has it: that of one in a `$name:expr` is the `$name`'s.
    fn token(&self, token: &SyntaxToken) -> Option<Span> {
        let (_, range) = self.written(token);
        if self.is_by_definition(token) {
            return Some(Span::Definition(range));
        }
        match self.variable(token) {
            Variable::Of { kind: Kind::Token, at, .. } => Some(Span::Argument(range, Some(at))),
            Variable::Of { at, .. } => Some(Span::Definition(at)),
            Variable::Untold => Some(Span::Argument(range, None)),
            Variable::Unknown => None,
        }
    }

    /// `interpolated_or_expr_span`: an expression that ends in a `$name` starts what goes on from it there.
    fn interpolated(&self, node: &SyntaxNode) -> Option<Span> {
        let last = tokens(node).last()?;
        if !self.is_by_definition(&last)
            && let Variable::Of { kind: Kind::Name | Kind::Group, at, .. } = self.variable(&last)
        {
            return Some(Span::Definition(at));
        }
        self.span(node)
    }

    fn span(&self, node: &SyntaxNode) -> Option<Span> {
        let (first, last) = (tokens(node).next()?, tokens(node).last()?);
        if !self.is_by_definition(&first)
            && let of @ Variable::Of { kind: Kind::Group, at, .. } = self.variable(&first)
            && tokens(node).all(|t| !self.is_by_definition(&t) && self.variable(&t) == of)
        {
            let all = self.written_tokens(node);
            return Some(Span::Argument(self.written(all.first()?).1.cover(self.written(all.last()?).1), Some(at)));
        }
        let ends = || match (self.token(&first)?, self.token(&last)?) {
            // A `( .. )` that is a `$name:tt` is one token tree.
            (Span::Argument(a, of), Span::Argument(b, other)) if of == other && first.kind() == SyntaxKind::L_PAREN => {
                Some(Span::Argument(a.cover(b), of))
            }
            (first, last) => Some(first.to(last)),
        };
        // `parse_expr_dot_or_call_with`: each of `a.b().c[0]?` starts where the `a` does.
        let from = |base: Option<ast::Expr>, end: &SyntaxToken| {
            let first = std::iter::successors(base, goes_on_from).last()?;
            Some(self.interpolated(first.syntax())?.to(self.token(end)?))
        };
        // `mk_expr_sp`.
        let operator = |left: Option<ast::Expr>, operator: Option<SyntaxToken>, right: &SyntaxNode| {
            Some(self.interpolated(left?.syntax())?.to(self.token(&operator?)?).to(self.span(right)?))
        };
        match ast::Expr::cast(node.clone()) {
            Some(ast::Expr::BinExpr(e)) => operator(e.lhs(), e.op_token(), e.rhs()?.syntax()),
            Some(ast::Expr::RangeExpr(e)) if e.start().is_some() && e.end().is_some() => {
                Some(self.bound(e.start()?.syntax())?.to(self.token(&e.op_token()?)?).to(self.bound(e.end()?.syntax())?))
            }
            Some(ast::Expr::CastExpr(e)) => operator(e.expr(), e.as_token(), e.ty()?.syntax()),
            Some(ast::Expr::PrefixExpr(e)) => Some(self.token(&first)?.to(self.interpolated(e.expr()?.syntax())?)),
            Some(ast::Expr::RefExpr(e)) => Some(self.token(&first)?.to(self.interpolated(e.expr()?.syntax())?)),
            Some(e) if goes_on_from(&e).is_some() => from(goes_on_from(&e), &last),
            _ => ends(),
        }
    }

    /// A bound of a range, which `parse_expr_range` takes as it is. Of one that is all of a `$name`, rustc knows only the first place that it
    /// came by: an outer macro's `$name`, which is no place here, or an earlier use of the same one.
    fn bound(&self, node: &SyntaxNode) -> Option<Span> {
        let span = self.span(node)?;
        let Span::Argument(range, Some(at)) = span else { return Some(span) };
        let first = tokens(node).find(|t| !self.is_put_around(t))?;
        let Variable::Of { kind, .. } = self.variable(&first) else { return None };
        let place = match (self.outer(&first), kind) {
            (Outer::Unknown, _) => return None,
            // A token that is there twice is taken for one of the second place.
            (Outer::By(Kind::Token) | Outer::None, Kind::Token) => Some(at),
            (Outer::By(_), _) => None,
            (Outer::None, _) => Some(self.first_use(at)?),
        };
        Some(Span::Argument(range, place))
    }

    /// The `$name` of an outer macro that gave on `token`, which is from the arguments.
    fn outer(&self, token: &SyntaxToken) -> Outer {
        let mut call = self.call;
        while let Some(outer) = call.loc(self.db).kind.file_id().macro_file() {
            let by = Expansion { db: self.db, spans: self.spans, call: outer };
            let root = HirFileId::from(outer).parse_or_expand(self.db);
            let there = tokens(&root).find(|t| t.kind() == token.kind() && by.written(t) == self.written(token));
            // One that isn't there is the inner definition's.
            let Some(there) = there.filter(|t| !by.is_by_definition(t)) else { return Outer::None };
            match by.variable(&there) {
                Variable::Of { kind, .. } => return Outer::By(kind),
                Variable::Unknown => return Outer::Unknown,
                // rustc keeps no place for one of a `$($t)*`.
                Variable::Untold => call = outer,
            }
        }
        Outer::None
    }

    /// Where the arm has the `$name` at `at` for the first time.
    fn first_use(&self, at: TextRange) -> Option<TextRange> {
        let (arm, _) = self.arm()?;
        let all: Vec<SyntaxToken> = tokens(&arm).collect();
        let mut uses = all
            .windows(2)
            .filter(|w| w[0].kind() == SyntaxKind::DOLLAR)
            .map(|w| (w[0].text_range().cover(w[1].text_range()), w[1].text().to_owned()));
        let name = uses.clone().find(|(range, _)| *range == at)?.1;
        uses.find(|(_, other)| *other == name).map(|(range, _)| range)
    }

    /// The token of the definition that `token` is a copy of, or the last of them: a `==` is two there.
    fn in_definition(&self, token: &SyntaxToken, last: bool) -> Option<SyntaxToken> {
        let range = resolve_span(self.db, self.call.expansion_span_map(self.db).span_at(token.text_range().start()));
        let mut at = HirFileId::from(range.file_id).parse_or_expand(self.db).token_at_offset(range.range.start()).right_biased()?;
        let end = at.text_range().start() + token.text_range().len();
        while last && at.text_range().end() < end {
            at = at.next_token()?;
        }
        Some(at)
    }

    /// What the arm that made this has between its delimiters, and its file, when the definition is written in one.
    fn arm(&self) -> Option<(SyntaxNode, FileId)> {
        let MacroDefKind::Declarative(id, _) = self.call.loc(self.db).def.kind else { return None };
        let node = id.to_node(self.db);
        let file = id.file_id.file_id()?.file_id(self.db);
        let arm = self.call.expansion_span_map(self.db).matched_arm?;
        let ast::Macro::MacroRules(rules) = node else { return None };
        let arms = rules.token_tree()?.syntax().children().filter(|n| n.kind() == SyntaxKind::TOKEN_TREE);
        Some((arms.skip(1).step_by(2).nth(usize::try_from(arm).ok()?)?, file))
    }

    /// The `$name` that `token`, one of the arguments', came by.
    fn variable(&self, token: &SyntaxToken) -> Variable {
        self.written_by_all().variables.get(&token.text_range().start()).cloned().unwrap_or(Variable::Unknown)
    }

    /// Who wrote each token of the expansion: worked out for all of them at once, since one takes what is around it up to the definition's.
    fn written_by_all(&self) -> Arc<Writers> {
        let mut all = self.spans.0.lock().unwrap_or_else(PoisonError::into_inner);
        let of = Arc::clone(all.entry(self.call).or_default());
        drop(all);
        Arc::clone(of.get_or_init(|| Arc::new(self.find_writers())))
    }

    fn find_writers(&self) -> Writers {
        let root = HirFileId::from(self.call).parse_or_expand(self.db);
        let mut out = Writers::default();
        // The tokens of the arguments since the last that the definition wrote, and that one.
        let (mut run, mut start) = (Vec::new(), None);
        for token in tokens(&root) {
            if !self.is_by_definition(&token) {
                run.push(token);
                continue;
            }
            if out.definition.is_none() {
                out.definition = Some(self.written(&token).0);
            }
            self.find_variables(&run, start.as_ref(), Some(&token), &mut out.variables);
            run.clear();
            start = Some(token);
        }
        self.find_variables(&run, start.as_ref(), None, &mut out.variables);
        out
    }

    /// Puts in `out` the `$name` of each of `run`, the tokens of the arguments between `start` and `end`, which the definition wrote.
    fn find_variables(
        &self,
        run: &[SyntaxToken],
        start: Option<&SyntaxToken>,
        end: Option<&SyntaxToken>,
        out: &mut HashMap<TextSize, Variable>,
    ) {
        if run.is_empty() {
            return;
        }
        if self.is_a_proc_macro_s() {
            out.extend(run.iter().map(|token| (token.text_range().start(), Variable::Untold)));
            return;
        }
        let Some(names) = self.names_between(start, end) else { return };
        let mut add = |token: &SyntaxToken, name: &Variable| {
            out.insert(token.text_range().start(), name.clone());
        };
        if let [(name, _)] = names.as_slice() {
            for token in run {
                add(token, name);
            }
            return;
        }
        // Each is one token tree but one, at most: those before and after that one are counted from the ends.
        let trees = trees_of(run);
        let Some(count) = trees.last().map(|last| last + 1) else { return };
        let long: Vec<usize> = (0..names.len()).filter(|&i| names[i].1).collect();
        let have_one_each = names.len() == count && names.iter().all(|(name, _)| matches!(name, Variable::Of { .. }));
        for (token, tree) in run.iter().zip(trees) {
            let at = match long.as_slice() {
                // Each has a token tree, but for a `$($name)*`.
                _ if have_one_each => Some(tree),
                [long] if tree < *long => Some(tree),
                [long] if tree + names.len() > count + long => (tree + names.len()).checked_sub(count),
                [long] => Some(*long),
                _ => None,
            };
            if let Some((name, _)) = at.and_then(|at| names.get(at)) {
                add(token, name);
            }
        }
    }

    /// The variables that the definition has between `start` and `end`, two tokens of it in the expansion, or from or to an end of the arm.
    fn names_between(&self, start: Option<&SyntaxToken>, end: Option<&SyntaxToken>) -> Option<Vec<(Variable, bool)>> {
        let (start, end) = match (start, end) {
            (Some(start), Some(end)) => (self.in_definition(start, true)?, self.in_definition(end, false)?),
            (Some(start), None) => {
                let start = self.in_definition(start, true)?;
                let body = arm_around(&start)?;
                (start, body.last_token()?)
            }
            (None, Some(end)) => {
                let end = self.in_definition(end, false)?;
                (arm_around(&end)?.first_token()?, end)
            }
            (None, None) => {
                let body = self.arm()?.0;
                (body.first_token()?, body.last_token()?)
            }
        };
        let until = |from: &SyntaxToken| solid(from, SyntaxToken::next_token).take_while(|t| *t != end).collect::<Vec<_>>();
        let between = if start.text_range().start() < end.text_range().start() {
            until(&start)
        } else {
            // Another round of a `$( .. ),*`: what is before `end` in it is there again.
            let is_repetition = |tree: &SyntaxNode| {
                tree.kind() == SyntaxKind::TOKEN_TREE
                    && tree
                        .first_token()
                        .and_then(|t| solid(&t, SyntaxToken::prev_token).next())
                        .is_some_and(|t| t.kind() == SyntaxKind::DOLLAR)
            };
            until(&end.parent_ancestors().find(is_repetition)?.first_token()?)
        };
        names_of(&between)
    }
}

/// The variables among `tokens`, which are all that is between two others in an arm's body, and whether each may stand for more than
/// one token tree. None when there is something else.
fn names_of(tokens: &[SyntaxToken]) -> Option<Vec<(Variable, bool)>> {
    use SyntaxKind as K;
    let is_end = |t: Option<&SyntaxToken>| t.is_some_and(|t| matches!(t.kind(), K::STAR | K::PLUS | K::QUESTION));
    let mut out = Vec::new();
    // What a separator that the first token is after leaves of its `$( .. ),*`.
    let mut at = usize::from(is_end(tokens.first()));
    while let Some(token) = tokens.get(at) {
        let next = tokens.get(at + 1);
        match (token.kind(), next.map(SyntaxToken::kind)) {
            (K::DOLLAR, Some(K::L_PAREN)) => {
                if let [dollar, name, close, end, ..] = tokens.get(at + 2..)?
                    && dollar.kind() == K::DOLLAR
                    && close.kind() == K::R_PAREN
                    && is_end(Some(end))
                {
                    // `$($name)*`: one place for them all, and rustc keeps none.
                    let is_token = matches!(variable_of(dollar, name)?, Variable::Of { kind: Kind::Token, .. });
                    out.push((if is_token { Variable::Untold } else { Variable::Unknown }, true));
                    at += 6;
                } else {
                    at += 2;
                }
            }
            (K::DOLLAR, Some(_)) => {
                let name = variable_of(token, next?)?;
                let is_long = matches!(name, Variable::Of { kind: Kind::Group, .. });
                out.push((name, is_long));
                at += 2;
            }
            (K::R_PAREN, _) if is_end(next) => at += 2,
            (K::R_PAREN, None) => at += 1,
            (K::R_PAREN, _) if is_end(tokens.get(at + 2)) => at += 3,
            _ => return None,
        }
    }
    Some(out)
}

/// Which token tree of `tokens` each of them is in, from 0.
fn trees_of(tokens: &[SyntaxToken]) -> Vec<usize> {
    use SyntaxKind as K;
    let (mut depth, mut tree) = (0usize, 0);
    let mut out = Vec::new();
    for token in tokens {
        if matches!(token.kind(), K::R_PAREN | K::R_BRACK | K::R_CURLY) {
            depth = depth.saturating_sub(1);
        }
        out.push(tree);
        if matches!(token.kind(), K::L_PAREN | K::L_BRACK | K::L_CURLY) {
            depth += 1;
        }
        if depth == 0 {
            tree += 1;
        }
    }
    out
}

/// The `{ .. }` of the arm of a `macro_rules!` that `token` is in.
fn arm_around(token: &SyntaxToken) -> Option<SyntaxNode> {
    let trees: Vec<SyntaxNode> = token.parent_ancestors().filter(|n| n.kind() == SyntaxKind::TOKEN_TREE).collect();
    // The outermost is of all the arms, unless a macro writes this one: then it is further in.
    trees.into_iter().rev().find(|tree| {
        let arrow: Vec<SyntaxKind> =
            tree.first_token().iter().flat_map(|t| solid(t, SyntaxToken::prev_token).take(2)).map(|t| t.kind()).collect();
        matches!(arrow.as_slice(), [SyntaxKind::FAT_ARROW, _] | [SyntaxKind::R_ANGLE, SyntaxKind::EQ]) && has_variables(tree)
    })
}

/// Whether the matcher before the arm's body `body` is there.
fn has_variables(body: &SyntaxNode) -> bool {
    body.prev_sibling().is_some_and(|matcher| matcher.kind() == SyntaxKind::TOKEN_TREE)
}

/// What `$name` in an arm is, by the arm's matcher.
fn variable_of(dollar: &SyntaxToken, name: &SyntaxToken) -> Option<Variable> {
    let matcher = arm_around(dollar)?.prev_sibling()?;
    let all: Vec<SyntaxToken> = tokens(&matcher).collect();
    let kind = all.windows(4).find_map(|w| {
        (w[0].kind() == SyntaxKind::DOLLAR && w[1].text() == name.text() && w[2].kind() == SyntaxKind::COLON)
            .then(|| w[3].text().to_owned())
    })?;
    let is_path = kind == "path";
    let whole = match kind.as_str() {
        "stmt" => Some(Whole::Statement),
        "block" => Some(Whole::Block),
        _ => None,
    };
    let kind = match kind.as_str() {
        "tt" => Kind::Token,
        "ident" | "lifetime" => Kind::Name,
        _ => Kind::Group,
    };
    Some(Variable::Of { kind, at: dollar.text_range().cover(name.text_range()), is_path, whole })
}
