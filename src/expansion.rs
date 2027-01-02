//! What a file's own `macro_rules!` write, as trees that the lints of one file are run on, with the place in the file that each part
//! comes from. clippy looks at the code after expansion: what a macro of the crate writes is linted where its definition has it, and
//! what it is given where the call has it.
//!
//! Only a call that this can be sure of is expanded: one by a path that [`paths`] knows, or by its name alone, of a `macro_rules!` that is before it in a scope around
//! it, where the file gives that name to nothing else ([`OwnMacros::are_all`]), and that [`rules`] can match and write out as code
//! without an error. What the crate's other files define comes as [`Given`] ([`of_given`]), and so does what a library exports
//! ([`of_libraries`]): of that, only what the call gives has findings. What has a finding there is said by [`Lint::within`](crate::Lint::within).

pub(crate) mod paths;
pub(crate) mod rules;
mod telling;

use crate::Lint;
use crate::lints::Within;
use crate::nesting;
use crate::source::{attrs_within, head_start, own_attrs};
use crate::syntax::arguments::OwnMacros;
use crate::syntax::walk;
use paths::ByPath;
use ra_ap_syntax::ast::{self, HasName};
use ra_ap_syntax::{AstNode, NodeOrToken, SyntaxKind, SyntaxNode, SyntaxToken, TextRange, TextSize};
use rules::{Body, Definition};
use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;
use std::sync::{Arc, OnceLock};

/// How many calls may be in each other: a macro that calls itself for each of its tokens is as deep as they are many.
const DEEPEST: usize = 16;

/// The most bytes that the calls of one file may write. What is past them isn't looked into, so a file's work has a bound.
const MOST_WRITTEN: usize = 1 << 18;

/// The most that they may write for each byte of the file, and beside that: the work grows with the file.
const FOR_EACH_BYTE: usize = 4;
const FOR_A_FILE: usize = 1 << 14;

/// The same for [`of_items`], which few files are asked for: a `cfg_if!` writes what is left of it again for each of its branches, and a
/// crate for many systems has dozens of them.
const DEEPEST_FOR_ITEMS: usize = 64;
const FOR_EACH_BYTE_OF_ITEMS: usize = 64;

/// The same for [`of_libraries`]: a macro such as `bitflags!` writes some 30 KiB for the few lines that it is given.
const FOR_EACH_BYTE_OF_LIBRARIES: usize = 8;
const FOR_A_FILE_OF_LIBRARIES: usize = 1 << 16;

/// The most calls that are expanded for one file, those in what others write among them.
const MOST_CALLS: usize = 1 << 12;

/// The lints on an expression or a pattern of two sides that is the node of their finding: where that ends says whether a definition has a part in it.
const ON_TWO_SIDES: [Lint; 4] = [Lint::AlmostCompleteRange, Lint::DoubleComparisons, Lint::IntPlusOne, Lint::VerboseBitMask];

/// The lints of [`Within::Written`] on a literal, and on a call of `option_env!`: a definition that goes on after one changes nothing for them.
const ON_ONE_VALUE: [Lint; 13] = [
    Lint::ApproxConstant,
    Lint::DecimalLiteralRepresentation,
    Lint::LossyFloatLiteral,
    Lint::MistypedLiteralSuffixes,
    Lint::MixedCaseHexLiterals,
    Lint::NeedlessRawStringHashes,
    Lint::NeedlessRawStrings,
    Lint::OctalEscapes,
    Lint::OptionEnvUnwrap,
    Lint::SeparatedLiteralSuffix,
    Lint::UnicodeNotNfc,
    Lint::UnseparatedLiteralSuffix,
    Lint::ZeroPrefixedLiteral,
];

/// The lints that have a finding on a visibility: the others that are on an item start at the `$vis` of the definition.
const ON_VISIBILITIES: [Lint; 5] = [
    Lint::FieldScopedVisibilityModifiers,
    Lint::NeedlessPubSelf,
    Lint::PartialPubFields,
    Lint::PubWithShorthand,
    Lint::PubWithoutShorthand,
];

/// Which text something is in: 0 for the file, or the place of a [`Given`] among those of the file, from 1.
pub(crate) type Source = usize;

/// A `macro_rules!` of another file of the crate that this one may call by the name alone, or one of the crate that a path names.
#[derive(Clone, Debug)]
pub(crate) struct Given<'a> {
    pub(crate) name: &'a str,
    /// Where the name has it here, in bytes.
    pub(crate) scope: Range<u32>,
    /// The module that has it by the name, for one that a path names.
    pub(crate) by: Option<ByPath>,
    /// The definition, without its attributes. `None` when it isn't known which macro the name has there.
    pub(crate) text: Option<&'a str>,
    /// The library that exports it, for one of another crate ([`crate::library_macros`]).
    pub(crate) library: Option<InLibrary<'a>>,
}

/// Where a macro of another crate is from.
#[derive(Clone, Copy, Debug)]
pub(crate) struct InLibrary<'a> {
    /// The name that the file has for the library.
    pub(crate) name: &'a str,
    pub(crate) year: u16,
    /// Whether the calls in what it writes are of its library's macros first.
    pub(crate) inner: bool,
    pub(crate) read: Shelf<'a>,
}

/// The rules of a library's macro, which the first file that expands a call of it reads for all of them.
#[derive(Clone, Copy)]
pub(crate) struct Shelf<'a>(pub(crate) &'a OnceLock<Option<Arc<Body>>>);

/// The text of a macro says what its rules are, and whether they were read is no part of a key.
impl std::fmt::Debug for Shelf<'_> {
    fn fmt(&self, _: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        Ok(())
    }
}

/// A name that a `mod name;` of the file gives to a macro of what it loads, as an attribute there says, and where it does, in bytes: a
/// definition before that has it no more.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct HandedOn {
    pub(crate) name: String,
    pub(crate) scope: Range<u32>,
}

/// A part of what a call writes.
#[derive(Clone, Debug)]
struct Piece {
    at: Range<usize>,
    /// Where its text has its first byte.
    file: usize,
    /// The text: the file, or a definition of another one.
    text: Source,
    /// The expansion whose definition wrote it, or 0 for what the file has as an argument.
    by: usize,
    /// Whether that definition is another crate's, of which clippy says nothing.
    outside: bool,
    /// Whether it is an argument for a name, a type or the like.
    is_name: bool,
    /// Whether it is, or has, a `$b:block`.
    is_block: bool,
    /// Whether it is one token that a `$t:tt` has put here ([`rules::Expansion::single`]).
    is_single: bool,
}

impl Piece {
    /// What the definition `by` in `text` has itself.
    fn of_rule(segment: &rules::Segment, text: Source, by: usize, outside: bool) -> Piece {
        Piece { at: segment.at.clone(), file: segment.of.start, text, by, outside, is_name: false, is_block: false, is_single: false }
    }
}

/// A library's macro calls std's by a path into its own crate, as `log!` does `$crate::__private_api::format_args!(..)`. Put spaces for such a
/// path in what it wrote, up to the name, which says enough: `exports` has the names of the library's own macros.
fn name_std_s_alone(expansion: &mut rules::Expansion, exports: &dyn Fn(&str) -> bool) {
    let mut paths = Vec::new();
    for (at, _) in expansion.text.match_indices("crate :: ") {
        let mut end = at + "crate :: ".len();
        let name = loop {
            let rest = &expansion.text[end..];
            let Some((name, after)) = rest.split_once(' ') else { break None };
            if after.starts_with("! ") {
                break Some(name);
            }
            if !after.starts_with(":: ") {
                break None;
            }
            end += name.len() + " :: ".len();
        };
        let of_rule = |s: &rules::Segment| s.at.start == at && s.from == rules::From::Rule;
        if name.is_some_and(|name| crate::library_macros::OF_STD.contains(&name) && !exports(name))
            && expansion.segments.iter().any(of_rule)
        {
            paths.push(at..end);
        }
    }
    for path in paths {
        let spaces = " ".repeat(path.len());
        expansion.text.replace_range(path, &spaces);
    }
}

/// What of the arguments of `call` no library wrote, each part on a line of its own: one may be a comment.
fn given_text(call: &Call<'_>) -> Option<String> {
    let given = call.node.children().find(|n| n.kind() == SyntaxKind::TOKEN_TREE)?.text_range();
    let (from, to) = (usize::from(given.start()), usize::from(given.end()));
    let Some(pieces) = call.pieces else { return Some(call.text[from..to].to_string()) };
    let first = pieces.partition_point(|p| p.at.end <= from);
    let parts = pieces[first..].iter().take_while(|p| p.at.start < to).filter(|p| !p.outside);
    Some(parts.map(|p| &call.text[p.at.start.max(from)..p.at.end.min(to)]).collect::<Vec<_>>().join("\n"))
}

/// What `call` gives its macro.
fn made_tree<'c>(call: &Call<'c>) -> Option<&'c str> {
    Some(&call.text[call.node.children().find(|n| n.kind() == SyntaxKind::TOKEN_TREE)?.text_range()])
}

/// What one call writes.
pub(crate) struct Expanded {
    /// A file with the code, and with what it needs around it to be parsed where the call is.
    pub(crate) root: SyntaxNode,
    pub(crate) text: String,
    /// The call in the file, which has the levels.
    pub(crate) call: SyntaxNode,
    /// The call that this is of: that one, or one in what another call writes.
    pub(crate) of: SyntaxNode,
    /// The calls that this is in, each in what the one before it writes: `call` first and `of` last.
    pub(crate) calls: Rc<Vec<SyntaxNode>>,
    /// The attributes around this one in what other calls write, outermost first.
    pub(crate) attrs: Rc<Vec<String>>,
    /// Whether one of those, but for what is on a call itself, makes it test code.
    pub(crate) in_tests: bool,
    /// Whether the call is where a constant is computed.
    pub(crate) constant: bool,
    pieces: Vec<Piece>,
    /// Where a `$vis` is put that is nothing: rustc has the item or the field after it start in the definition, at the `$vis`.
    unseen: Vec<usize>,
    /// What of the text the call writes, which the rest is around.
    written: Range<usize>,
    /// Where the calls in it are that are expanded too, in order.
    passed: Vec<Range<usize>>,
    /// Whether it is written by a call that another writes: where rustc has what is of more than one definition isn't worked out.
    nested: bool,
}

impl Expanded {
    /// Whether what `call`, which this wrote, writes is known.
    pub(crate) fn expands(&self, call: &SyntaxNode) -> bool {
        let at = usize::from(call.text_range().start());
        self.passed.binary_search_by_key(&at, |range| range.start).is_ok()
    }

    fn piece(&self, at: usize) -> Option<&Piece> {
        let i = self.pieces.partition_point(|p| p.at.end <= at);
        self.pieces.get(i).filter(|p| p.at.contains(&at))
    }

    /// Who wrote each part of `node`, which this wrote ([`Piece::by`]).
    fn writers(&self, node: &SyntaxNode) -> impl Iterator<Item = usize> {
        let (from, to) = (usize::from(node.text_range().start()), usize::from(node.text_range().end()));
        let first = self.pieces.partition_point(|p| p.at.end <= from);
        self.pieces[first..].iter().take_while(move |p| p.at.start < to).map(|p| p.by)
    }

    fn is_of_one(&self, node: &SyntaxNode) -> bool {
        let mut by = self.writers(node);
        by.next().is_some_and(|one| by.all(|other| other == one))
    }

    /// Whether the call writes all of `node`: not what is around that to parse it.
    pub(crate) fn writes(&self, node: &SyntaxNode) -> bool {
        let range = node.text_range();
        self.written.start <= range.start().into() && usize::from(range.end()) <= self.written.end
    }

    /// The list that has the items which the call writes, where it is among items: other nodes may be in it too.
    pub(crate) fn list(&self) -> Option<SyntaxNode> {
        let written = TextRange::new(TextSize::try_from(self.written.start).ok()?, TextSize::try_from(self.written.end).ok()?);
        let inner = match self.root.covering_element(written) {
            NodeOrToken::Node(node) => node,
            NodeOrToken::Token(token) => token.parent()?,
        };
        let is_a_list = |n: &SyntaxNode| matches!(n.kind(), SyntaxKind::ASSOC_ITEM_LIST | SyntaxKind::SOURCE_FILE);
        inner.ancestors().find(is_a_list)
    }

    /// Whether a library's macro wrote a part of it.
    pub(crate) fn has_a_library_s(&self) -> bool {
        self.pieces.iter().any(|p| p.outside)
    }

    /// Whether a library's macro wrote one of the ends of `node`, without its attributes.
    fn is_a_library_s(&self, node: &SyntaxNode) -> bool {
        let ends = [Some(head_start(node).into()), usize::from(node.text_range().end()).checked_sub(1)];
        ends.into_iter().flatten().filter_map(|at| self.piece(at)).any(|p| p.outside)
    }

    fn is_given(&self, node: &SyntaxNode) -> bool {
        self.writers(node).all(|by| by == 0)
    }

    /// Who wrote both ends of `node`, without its attributes: rustc has a node where these are. `None` when they aren't of one, or
    /// when it starts with a `$vis`.
    fn ends(&self, node: &SyntaxNode) -> Option<usize> {
        let first = self.piece(head_start(node).into()).filter(|p| !p.is_name && !self.unseen.contains(&head_start(node).into()))?;
        let last = self.piece(usize::from(node.text_range().end()).checked_sub(1)?)?;
        (last.by == first.by).then_some(first.by)
    }

    /// Is the item `node` of the same as the block it is in, and is each item of the block before it? clippy's `items_after_statements`
    /// looks at no more of a block from the first that isn't.
    fn is_of_its_block(&self, node: &SyntaxNode) -> bool {
        let Some(list) = node.parent().filter(|n| n.kind() == SyntaxKind::STMT_LIST) else { return false };
        // The block that is put around the call stands for the one that the call is in.
        let block = if self.writes(&list) { self.ends(&list) } else { (!self.nested).then_some(0) };
        let is_item =
            |n: &SyntaxNode| ast::Item::can_cast(n.kind()) && !matches!(n.kind(), SyntaxKind::MACRO_RULES | SyntaxKind::MACRO_CALL);
        let mut before = list.children().take_while(|n| n.text_range().start() <= node.text_range().start()).filter(is_item);
        block.is_some() && before.all(|item| self.ends(&item) == block)
    }

    /// Whether the call gives all of `node`, the parentheses that it is in too: those that are written around a `$e` to keep it in one are nobody's.
    pub(crate) fn gives(&self, node: &SyntaxNode) -> bool {
        self.piece(node.text_range().start().into()).is_some() && self.is_given(node)
    }

    /// Whether `node` ends in a `$b:block` that it has more before: rustc has such a node in the definition, whoever wrote what is before.
    pub(crate) fn ends_in_a_block_put_there(&self, node: &SyntaxNode) -> bool {
        let last = usize::from(node.text_range().end()).checked_sub(1).and_then(|at| self.piece(at));
        last.is_some_and(|p| p.is_block && p.at.start > node.text_range().start().into())
    }

    /// `node` without the parentheses around it that the call didn't give, when it gave what is in them: rustc has the `$e` of a
    /// `($e)` where that is written.
    fn peeled(&self, node: &SyntaxNode) -> SyntaxNode {
        let inside = |n: &SyntaxNode| if n.kind() == SyntaxKind::PAREN_EXPR { n.first_child() } else { None };
        std::iter::successors(Some(node.clone()), inside).find(|n| self.gives(n)).unwrap_or_else(|| node.clone())
    }

    /// Whether the parentheses at `start` are the call's: of a `($e)` where the call gave `(a)` it has those, and where it gave `a` nobody has.
    pub(crate) fn gives_parentheses(&self, start: TextSize) -> bool {
        let first = self.root.token_at_offset(start).right_biased().filter(|t| t.kind() == SyntaxKind::L_PAREN);
        let Some(around) = first.and_then(|t| t.parent()) else { return false };
        let value = self.peeled(&around);
        value.first_token().is_some_and(|t| t.kind() == SyntaxKind::L_PAREN && t.parent().as_ref() == Some(&value)) && self.gives(&value)
    }

    /// The value that the call gives, where it is an expression.
    pub(crate) fn value(&self) -> Option<ast::Expr> {
        if self.of.parent()?.kind() != SyntaxKind::MACRO_EXPR {
            return None;
        }
        let function = self.root.children().find_map(ast::Fn::cast)?;
        let list = function.body()?.stmt_list()?;
        if let Some(tail) = list.tail_expr() {
            return Some(tail).filter(|tail| self.writes(tail.syntax()));
        }
        let Some(ast::Stmt::LetStmt(put)) = list.statements().next() else { return None };
        put.initializer().filter(|value| !self.writes(put.syntax()) && self.writes(value.syntax()))
    }

    /// Whether the call is given all of `value`, so that rustc has it where that is written, or its definition has a part in it, as it has in a name and in a
    /// `$b:block`. `None` where this can't tell.
    pub(crate) fn is_given_whole(&self, value: &SyntaxNode) -> Option<bool> {
        if self.writers(value).any(|by| by != 0) {
            return Some(false);
        }
        let first = self.piece(value.text_range().start().into())?;
        let is_one = usize::from(value.text_range().end()) <= first.at.end;
        if first.is_name || first.is_block { is_one.then_some(false) } else { Some(true) }
    }

    /// `value` without the parentheses around it that aren't of an argument: rustc has what is in them where that is written.
    pub(crate) fn without_put_parentheses(&self, value: ast::Expr) -> ast::Expr {
        let mut value = value;
        while let ast::Expr::ParenExpr(p) = &value
            && self.in_file(p.syntax().text_range().start()).is_none()
            && let Some(inner) = p.expr()
        {
            value = inner;
        }
        value
    }

    /// Whether `node` is a module that a definition gives its name.
    pub(crate) fn names_the_module(&self, node: &SyntaxNode) -> bool {
        let name = ast::Module::cast(node.clone()).and_then(|module| module.name());
        name.is_some_and(|name| self.piece(name.syntax().text_range().start().into()).is_some_and(|p| p.by != 0))
    }

    /// Whether the name of the item `node` is in another file than its start: rustc has no span from the one to the other.
    pub(crate) fn is_named_in_another_file(&self, node: &SyntaxNode) -> bool {
        let name = match ast::Use::cast(node.clone()) {
            // That of an import is its last one.
            Some(import) => {
                let tokens = import.syntax().descendants_with_tokens().filter_map(ra_ap_syntax::NodeOrToken::into_token);
                tokens.filter(|t| t.kind() == SyntaxKind::IDENT).last()
            }
            None => node.children().find_map(ast::Name::cast).and_then(|name| name.ident_token()),
        };
        let text_at = |at: TextSize| self.piece(at.into()).map(|p| p.text);
        name.is_some_and(|name| text_at(name.text_range().start()) != text_at(head_start(node)))
    }

    /// Where the file has what is at `at`, when that is of an argument.
    pub(crate) fn in_file(&self, at: TextSize) -> Option<TextSize> {
        let at = usize::from(at);
        let piece = self.piece(at).filter(|p| p.by == 0)?;
        TextSize::try_from(piece.file + at - piece.at.start).ok()
    }

    /// Where the file has the end of `node`, when one definition of the file's wrote both of its ends.
    pub(crate) fn end_in_the_definition(&self, node: &SyntaxNode) -> Option<TextSize> {
        let first = self.piece(node.text_range().start().into())?;
        let last = usize::from(node.text_range().end()).checked_sub(1)?;
        let of_last = self.piece(last).filter(|p| p.by == first.by && p.by != 0 && p.text == 0 && !p.outside)?;
        TextSize::try_from(of_last.file + last + 1 - of_last.at.start).ok()
    }

    /// Whether `node` is of the part `within` of what the call writes.
    pub(crate) fn has(&self, node: &SyntaxNode, within: Within) -> bool {
        use SyntaxKind as K;
        let node = &self.peeled(node);
        if !self.writes(node) {
            return false;
        }
        match within {
            Within::Written => true,
            Within::OneOf => self.is_of_one(node),
            Within::Given => {
                // clippy looks at no type of a field that a definition has a part in, or that is a `$t` alone.
                let is_field = |n: &SyntaxNode| matches!(n.kind(), K::RECORD_FIELD | K::TUPLE_FIELD);
                let field = node.parent().filter(|n| is_field(n) && ast::Type::can_cast(node.kind()));
                let is_whole = |field: SyntaxNode| {
                    let first = self.piece(field.text_range().start().into());
                    self.is_given(&field) && first.is_some_and(|p| !p.is_name)
                };
                self.is_given(node) && field.is_none_or(is_whole)
            }
            Within::GivenWhole => node.parent().is_some_and(|whole| self.writes(&whole) && self.is_given(&whole)),
            Within::InFunction => {
                let is_function = |n: &SyntaxNode| n.kind() == K::FN || crate::returns::is_a_body(n);
                self.is_given(node) && node.ancestors().skip(1).find(is_function).is_some_and(|n| self.writes(&n) && self.is_given(&n))
            }
            Within::InGivenFunction => {
                let function = node.ancestors().find(|n| n.kind() == K::FN);
                self.is_given(node) && function.is_some_and(|n| self.writes(&n) && self.is_given(&n))
            }
            Within::OfFunction => node.ancestors().skip(1).find(|n| n.kind() == K::FN).is_some_and(|n| self.writes(&n)),
            Within::InBlock => self.is_of_its_block(node),
            Within::AtBothEnds => self.ends(node).is_some(),
            Within::Kept => {
                let is_itself = |n: &SyntaxNode| matches!(n.kind(), K::MACRO_CALL | K::MACRO_EXPR | K::PAREN_EXPR | K::EXPR_STMT);
                let around = node.ancestors().skip(1).find(|n| !is_itself(n));
                // `$name!($e)` is the definition's call, whatever gave it the name.
                let is_named = self.piece(node.text_range().start().into()).is_some_and(|p| p.is_name);
                self.is_given(node) && !is_named && around.is_none_or(|n| !self.writes(&n) || self.is_given(&n))
            }
            Within::Defined => !self.nested && self.is_defined(node),
            Within::Nothing => false,
        }
    }

    /// Whether the definition alone wrote the docs of `node`, or those that `node` is one of. Of an attribute with docs it isn't known what they say.
    fn is_defined(&self, node: &SyntaxNode) -> bool {
        use SyntaxKind as K;
        let owner = if matches!(node.kind(), K::ATTR | K::DOC_COMMENT) { node.parent() } else { Some(node.clone()) };
        // The docs with a `!` are inside, in the block of a function or the list of a module.
        let is_inside = |n: &SyntaxNode| matches!(n.kind(), K::ASSOC_ITEM_LIST | K::BLOCK_EXPR | K::ITEM_LIST | K::STMT_LIST);
        let of = std::iter::successors(owner, |n| n.children().find(is_inside));
        let mut any = false;
        let all = crate::work::counted(of.flat_map(|n| n.children().collect::<Vec<_>>())).all(|n| match n.kind() {
            K::ATTR => !crate::syntax::any_token(&n, |kind, text| kind == K::IDENT as u16 && text == "doc"),
            K::DOC_COMMENT => {
                any = true;
                self.is_of_one(&n) && !self.is_given(&n)
            }
            _ => true,
        });
        any && all
    }

    /// Whether the definition goes on with the value that `first`, a token of what `given` puts there, begins, as in `$a / 8`, so that a finding
    /// there may be about both. It isn't when that ends in a bracket before the argument does.
    fn goes_on_after(&self, first: &SyntaxToken, given: &Piece) -> bool {
        use SyntaxKind as K;
        let mut depth = 0_usize;
        for token in std::iter::successors(Some(first.clone()), SyntaxToken::next_token).filter(|t| !t.kind().is_trivia()) {
            let at = usize::from(token.text_range().start());
            if at < given.at.end {
                match token.kind() {
                    K::L_PAREN | K::L_BRACK | K::L_CURLY => depth += 1,
                    K::R_PAREN | K::R_BRACK | K::R_CURLY if depth == 0 => return false,
                    K::R_PAREN | K::R_BRACK | K::R_CURLY => depth -= 1,
                    _ => {}
                }
            } else if let Some(piece) = self.piece(at) {
                let is_operator = token.kind().is_punct() && !matches!(token.text(), "," | ";" | ")" | "]" | "}" | "{" | "=>" | ":");
                return piece.by != 0 && (is_operator || token.kind() == K::AS_KW);
            }
        }
        false
    }

    /// `start`, or where what a `$e` gives starts when that is a parenthesis which is put around it in the arguments of a macro of std's, to keep
    /// it in one: those are nobody's, and each call that hands it on has its own.
    fn in_put_parentheses(&self, node: &SyntaxNode, start: TextSize) -> TextSize {
        if self.piece(start.into()).is_some() || !node.text_range().contains(start) {
            return start;
        }
        let first = node.token_at_offset(start).right_biased();
        let in_arguments = first.filter(|t| t.parent().is_some_and(|group| group.kind() == SyntaxKind::TOKEN_TREE));
        let is_put = |t: &SyntaxToken| t.kind() == SyntaxKind::L_PAREN && self.piece(t.text_range().start().into()).is_none();
        let inside = std::iter::successors(in_arguments, SyntaxToken::next_token).find(|t| !is_put(t)).map(|t| t.text_range().start());
        inside.filter(|&at| self.piece(at.into()).is_some_and(|p| p.by == 0)).unwrap_or(start)
    }

    /// Where the file, or the definition of another one, has a finding on `node` that starts at `start`. What a definition begins is there, whatever `$name` it has in
    /// it. `None` for what an argument begins and the definition goes on with, as in `$a == $b`: clippy says nothing of some of it,
    /// and rustc has the rest at the `$a` or after it. `end` is where the node of a finding in the arguments of a macro of std's ends, of which `node` is the call.
    pub(crate) fn place(&self, node: &SyntaxNode, start: TextSize, end: Option<TextSize>, lint: Lint) -> Option<(Source, TextSize)> {
        let node = &self.peeled(node);
        let own = node.text_range().start();
        // What the call didn't give before what it gave is the parentheses around it. Those that it gave are a part of it to rustc.
        let is_put_around = self.piece(start.into()).is_none_or(|p| p.by != 0);
        let start = if start < own && is_put_around && self.is_given(node) {
            let around = node.ancestors().skip(1).take_while(|n| n.kind() == SyntaxKind::PAREN_EXPR);
            around.filter(|n| self.gives(n)).last().map_or(own, |n| n.text_range().start())
        } else {
            self.in_put_parentheses(node, start)
        };
        let at = usize::from(start);
        // A parenthesis of the definition's before what the call gave isn't where that starts.
        let first = self.piece(at).filter(|first| !first.outside).filter(|first| {
            first.by == 0
                || !matches!(
                    lint.within(),
                    Within::Given | Within::GivenWhole | Within::InFunction | Within::InGivenFunction | Within::Kept
                )
        })?;
        // What starts there: the node, or a part of it such as a field. Where a lint is about the visibility that one starts with,
        // only that is meant.
        let is_inside = node.text_range().contains(start);
        let token: Option<SyntaxToken> = is_inside.then(|| node.token_at_offset(start).right_biased()).flatten();
        let of_node = token.iter().flat_map(SyntaxToken::parent_ancestors).take_while(|n| n.text_range().len() < node.text_range().len());
        let starts = |n: &SyntaxNode| start == n.text_range().start() || start == head_start(n);
        let whole = of_node.chain([node.clone()]).filter(starts).last();
        let is_visibility = |n: &SyntaxNode| n.children().any(|c| c.kind() == SyntaxKind::VISIBILITY && c.text_range().start() == start);
        // A field without a visibility starts with its name or its type, and a variant with its name: rustc has it at the `$name` when that is of an argument.
        let is_field = |n: &SyntaxNode| {
            matches!(n.kind(), SyntaxKind::RECORD_FIELD | SyntaxKind::TUPLE_FIELD | SyntaxKind::VARIANT) && !is_visibility(n)
        };
        if self.unseen.contains(&at) || first.is_name && whole.as_ref().is_some_and(is_field) {
            return None;
        }
        // An item that a `$v:vis` begins is in the definition at that too, whoever gives the rest.
        let begins_with_a_name = |n: &SyntaxNode| {
            let of = n.children().find(|c| c.kind() == SyntaxKind::VISIBILITY && c.text_range().start() == start);
            first.is_name && of.is_some_and(|vis| first.at.end <= usize::from(vis.text_range().end()))
        };
        if !ON_VISIBILITIES.contains(&lint) && first.by == 0 && whole.as_ref().is_some_and(begins_with_a_name) {
            return None;
        }
        // Such as the `a == b || a < b` of `$e && x`, but not the `$e == x || $e < x` that starts with a `p || q`.
        let is_in_the_value = || ON_TWO_SIDES.contains(&lint) && end.is_some_and(|end| usize::from(end) <= first.at.end);
        // In the arguments of a macro of std's there are only tokens: what a definition's operator follows may be one side of a value.
        if whole.as_ref().is_none_or(|n| n.kind() == SyntaxKind::TOKEN_TREE)
            && first.by == 0
            && !ON_ONE_VALUE.contains(&lint)
            && !is_in_the_value()
            && token.as_ref().is_some_and(|token| self.goes_on_after(token, first))
        {
            return None;
        }
        // clippy says nothing of an item that a library's macro has a part in, whatever is in a visibility that the call gave, nor of what
        // the functions that it writes return.
        let is_function = |n: &SyntaxNode| matches!(n.kind(), SyntaxKind::FN | SyntaxKind::CLOSURE_EXPR);
        let function = || node.ancestors().find(is_function).filter(|_| lint == Lint::ImplicitReturn);
        // Nor does it look at the names in such an `enum`.
        let of_names = || node.ancestors().find(|n| n.kind() == SyntaxKind::ENUM).filter(|_| lint == Lint::UpperCaseAcronyms);
        if whole.as_ref().is_some_and(|n| self.is_a_library_s(n)) || function().or_else(of_names).is_some_and(|n| self.is_a_library_s(&n)) {
            return None;
        }
        let is_known = whole
            .is_none_or(|n| ON_VISIBILITIES.contains(&lint) && is_visibility(&n) || first.by != 0 && !self.nested || self.is_of_one(&n));
        TextSize::try_from(first.file + at - first.at.start).ok().filter(|_| is_known).map(|at| (first.text, at))
    }
}

/// A `macro_rules!`, and where in the file it can be called by its name.
struct Known<'a> {
    name: String,
    scope: Range<TextSize>,
    /// Only a path names it, or a `use`.
    by: Option<ByPath>,
    /// See [`Given::library`].
    library: Option<InLibrary<'a>>,
    text: &'a str,
    /// Its rules, once something asks for them: a file calls few of a library's macros. `None` for one that isn't expanded.
    group: OnceCell<Option<SyntaxNode>>,
    /// The text that the definition is in.
    source: Source,
    definition: OnceCell<Option<Definition<'a>>>,
}

impl<'a> Known<'a> {
    fn new(name: String, scope: Range<TextSize>, text: &'a str, group: SyntaxNode) -> Known<'a> {
        let (group, definition) = (OnceCell::from(Some(group)), OnceCell::new());
        Known { name, scope, by: None, library: None, text, group, source: 0, definition }
    }

    /// Of another file.
    fn given(at: usize, given: &Given<'a>, year: u16) -> Known<'a> {
        let known = Known {
            name: given.name.to_string(),
            scope: TextSize::from(given.scope.start)..TextSize::from(given.scope.end),
            by: given.by.clone(),
            library: given.library,
            text: given.text.unwrap_or_default(),
            group: if given.text.is_some() { OnceCell::new() } else { OnceCell::from(None) },
            source: at + 1,
            definition: OnceCell::new(),
        };
        if known.library.is_none() {
            known.group(year);
        }
        known
    }

    /// Its rules, those of another file's read in the edition `year` where it isn't a library's.
    fn group(&self, year: u16) -> Option<&SyntaxNode> {
        let year = self.library.map_or(year, |library| library.year);
        let read = || {
            let file = nesting::parse(self.text, nesting::edition(year))?.tree();
            Some(file.syntax().children().find_map(ast::MacroRules::cast)?.token_tree()?.syntax().clone())
        };
        self.group.get_or_init(read).as_ref()
    }

    fn definition(&self, year: u16) -> Option<&Definition<'a>> {
        let read = || self.group(year).map(|group| Arc::new(Body::new(group, self.text)));
        let body = || self.library.map_or_else(read, |library| library.read.0.get_or_init(read).clone());
        self.definition.get_or_init(|| body().map(|body| Definition { text: self.text, body })).as_ref()
    }

    /// The text of its rules, or of the whole definition where they aren't read yet.
    fn rules(&self) -> Option<String> {
        self.group.get().map_or_else(|| Some(self.text.to_string()), |group| Some(group.as_ref()?.text().to_string()))
    }
}

/// A `mod` whose macros can be called after it, because of its `#[macro_use]`, and where.
struct Open {
    scope: Range<TextSize>,
    module: SyntaxNode,
    /// [`Open::names`], read when a call asks.
    names: OnceCell<Option<HashSet<String>>>,
}

impl Open {
    fn of(module: SyntaxNode) -> Option<Open> {
        if !is_macro_use(&module) {
            return None;
        }
        Some(Open { scope: scope_after(&module)?, module, names: OnceCell::new() })
    }

    /// May this give the macro `name` another definition?
    fn may_define(&self, name: &str) -> bool {
        self.names.get_or_init(|| Open::names(&self.module)).as_ref().is_none_or(|names| names.contains(name))
    }

    /// The macros that `module` defines. `None` when it may define any: in another file, or by a call that may write a `macro_rules!`.
    fn names(module: &SyntaxNode) -> Option<HashSet<String>> {
        let mut names = HashSet::new();
        let kinds = |kind| matches!(kind, SyntaxKind::MACRO_RULES | SyntaxKind::MACRO_CALL | SyntaxKind::MODULE);
        for node in walk::nodes(module, kinds) {
            let is_open = match node.kind() {
                SyntaxKind::MODULE => is_macro_use(&node) && !node.children().any(|c| c.kind() == SyntaxKind::ITEM_LIST),
                SyntaxKind::MACRO_CALL => node.parent().is_some_and(|p| p.kind() == SyntaxKind::ITEM_LIST),
                _ => false,
            };
            if is_open {
                return None;
            }
            let name = ast::MacroRules::cast(node).and_then(|rules| rules.name());
            names.extend(name.map(|n| n.text().trim_start_matches("r#").to_string()));
        }
        Some(names)
    }
}

/// Where `module` gives its macros to what is after it, if it hands them on: to the end of the `mod` around it, or further when that has the
/// attribute too.
pub(crate) fn scope_after(module: &SyntaxNode) -> Option<Range<TextSize>> {
    let out = |m: &SyntaxNode| m.ancestors().skip(1).find(|n| n.kind() == SyntaxKind::MODULE).filter(is_macro_use);
    let last = std::iter::successors(Some(module.clone()), out).last()?;
    Some(module.text_range().end()..last.parent()?.text_range().end())
}

/// `mod name;`: what that hands on is in the [`Given`]s of a file that has any.
pub(crate) fn is_in_a_file(module: &SyntaxNode) -> bool {
    !module.children().any(|c| c.kind() == SyntaxKind::ITEM_LIST)
}

/// Whether the `mod` has a `#[macro_use]`, in a `cfg_attr` or in its braces too.
fn is_macro_use(module: &SyntaxNode) -> bool {
    let inner = module.children().filter(|n| n.kind() == SyntaxKind::ITEM_LIST).flat_map(|list| list.children().collect::<Vec<_>>());
    let inner = inner.filter(|n| n.kind() == SyntaxKind::ATTR).map(|n| n.text().to_string());
    own_attrs(module).chain(inner).any(|a| a.contains("macro_use"))
}

/// What a call's place takes, as the text around it.
fn around(call: &SyntaxNode) -> Option<(String, &'static str)> {
    use SyntaxKind as K;
    let parent = call.parent()?;
    Some(match parent.kind() {
        K::SOURCE_FILE | K::ITEM_LIST | K::MACRO_ITEMS => (String::new(), ""),
        K::ASSOC_ITEM_LIST => {
            // The head of the `impl` or the `trait`, which says what its functions are.
            let of = parent.parent()?;
            let from = crate::source::head_start(&of);
            let to = parent.text_range().start();
            let head = of.text().slice(from - of.text_range().start()..to - of.text_range().start()).to_string();
            (format!("{head} {{ "), "\n}")
        }
        K::MACRO_EXPR => match parent.parent()?.kind() {
            K::EXPR_STMT | K::STMT_LIST => ("fn f() { ".to_string(), "\n}"),
            _ => ("fn f() { let _ = ".to_string(), "\n; }"),
        },
        _ => return None,
    })
}

/// A macro by its text and its place there, what is around a call of it, the attributes there, whether they make it test code ([`Expanded::in_tests`]),
/// and what it is given but for types of numbers.
type ButForTypes = (Source, TextSize, Option<SyntaxNode>, Vec<String>, bool, String);

/// Which calls are expanded, and what of that is given.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Asked {
    /// Those of the file's own macros.
    Own,
    /// What a macro of another file has a part in: the calls of one, and those in what it writes.
    Others,
    /// The same of a macro of another crate.
    Libraries,
    /// The calls that stand where the items of a module do and may write a `mod` ([`of_items`]).
    Items,
    /// Every call that stands where a module, a trait or an `impl` has its items, whoever has its macro ([`of_every`]).
    Every,
}

/// What a file's crates want of the calls of libraries' macros ([`of_libraries`]).
#[derive(Clone, Copy)]
pub(crate) struct Wanted<'a> {
    /// Whether a plain name or value that a call gives, or the value that it has, may be a finding.
    pub(crate) values: bool,
    /// The names that `clippy.toml` disallows.
    pub(crate) names: &'a [&'a str],
    /// Those of the file that are asked for, where not all are.
    pub(crate) only: Option<&'a HashSet<SyntaxNode>>,
}

/// Each call.
const EVERY: Wanted<'_> = Wanted { values: true, names: &[], only: None };

struct Expander<'a> {
    known: Rc<Vec<Known<'a>>>,
    /// Their names, each with whether only libraries have a macro by it.
    names: HashMap<String, bool>,
    scopes: paths::Scopes,
    /// The macros that the file may have in a way that `known` doesn't show, such as by what another macro writes.
    unseen: HashSet<String>,
    open: Vec<Open>,
    handed: &'a [HandedOn],
    asked: Asked,
    wanted: Wanted<'a>,
    /// The macros that may write a `mod` by themselves for [`Asked::Items`], and those that may call a library's for [`Asked::Libraries`].
    leading: HashSet<String>,
    /// Whether one of the macros asks for a type of numbers by its name ([`Definition::tells_number_types`]).
    tells_types: OnceCell<bool>,
    year: u16,
    written: usize,
    /// How much may be.
    most: usize,
    /// The calls that others are the same as but for types of numbers, by the macro, what is around them and what they are given.
    of_types: HashSet<ButForTypes>,
    /// How many calls were looked at.
    count: usize,
    out: Vec<Expanded>,
}

/// A call, and what it is in.
struct Call<'c> {
    node: &'c SyntaxNode,
    /// The text it is in, and the pieces of that when it isn't the file's.
    text: &'c str,
    pieces: Option<&'c [Piece]>,
    /// [`Expanded::unseen`] of that text.
    unseen: &'c [usize],
    /// The call in the file.
    root: &'c SyntaxNode,
    /// The calls that it is in, outermost first.
    outside: Rc<Vec<SyntaxNode>>,
    attrs: Rc<Vec<String>>,
    /// [`Expanded::in_tests`] of it.
    in_tests: bool,
    constant: bool,
    depth: usize,
    /// Whether a macro that [`Asked`] is about wrote it.
    of_others: bool,
}

/// The parts of what `expansion`, that of `call`, writes, and [`Expanded::unseen`] of it, where `before` is how much is put before it. The definition
/// is in the text `source`, its expansion is the one `by`, and `outside` says whether it is a library's.
fn pieces(
    expansion: &rules::Expansion,
    call: &Call<'_>,
    (source, by, outside): (Source, usize, bool),
    before: usize,
) -> (Vec<Piece>, Vec<usize>) {
    let mut pieces = Vec::new();
    let mut unseen = expansion.unseen.clone();
    let mut single = HashSet::new();
    for segment in &expansion.segments {
        if segment.from == rules::From::Rule {
            pieces.push(Piece::of_rule(segment, source, by, outside));
            continue;
        }
        // Without the parentheses that are put around an expression, which nobody wrote.
        let put = (segment.at.len() - segment.of.len()) / 2;
        let start = segment.at.start + put;
        let is_name = segment.from == rules::From::Other;
        let is_block = segment.from == rules::From::Block;
        // The second time that a `$t:tt` puts a token somewhere, rustc has it at that `$t`.
        let is_single = expansion.single.binary_search(&segment.at.start).is_ok();
        if is_single && !single.insert(segment.of.start) {
            unseen.push(start);
        }
        let Some(outer) = call.pieces else {
            pieces.push(Piece {
                at: start..segment.at.end - put,
                file: segment.of.start,
                text: 0,
                by: 0,
                outside: false,
                is_name,
                is_block,
                is_single,
            });
            continue;
        };
        let inside = call.unseen.iter().filter(|at| segment.of.contains(at));
        unseen.extend(inside.map(|at| start + at - segment.of.start));
        let first = outer.partition_point(|p| p.at.end <= segment.of.start);
        for piece in outer[first..].iter().take_while(|p| p.at.start < segment.of.end) {
            if is_single && piece.is_single {
                unseen.push(start);
            }
            let (from, to) = (piece.at.start.max(segment.of.start), piece.at.end.min(segment.of.end));
            pieces.push(Piece {
                at: start + from - segment.of.start..start + to - segment.of.start,
                file: piece.file + from - piece.at.start,
                text: piece.text,
                by: piece.by,
                outside: piece.outside,
                is_name: is_name || piece.is_name,
                is_block: is_block || piece.is_block,
                is_single: is_single || piece.is_single,
            });
        }
    }
    let unseen = unseen.into_iter().map(|at| at + before).collect();
    for piece in &mut pieces {
        piece.at = piece.at.start + before..piece.at.end + before;
    }
    (pieces, unseen)
}

impl<'a> Expander<'a> {
    /// The definition that `call` is of, by where the call in the file is: a `macro_rules!` has the names of its scope.
    fn definition<'k>(&self, known: &'k [Known<'a>], made: &ast::MacroCall, call: &Call<'_>) -> Option<&'k Known<'a>> {
        let path = crate::outline::segments(&made.path()?)?;
        // Most calls are of std's macros, and no library has one by such a name.
        if matches!(self.asked, Asked::Libraries | Asked::Every)
            && path
                .last()
                .is_some_and(|last| crate::library_macros::OF_STD.contains(&last.as_str()) && !known.iter().any(|k| k.name == *last))
        {
            return None;
        }
        if let Some(library) = Self::library_of(known, made, call) {
            let is_its = |name: &str| known.iter().find(|k| k.name == name && k.library.is_some_and(|l| l.name == library.name));
            match path.as_slice() {
                // `$crate::m!()`.
                [first, name] if first == "crate" => return is_its(name),
                [first, ..] if first == "crate" => return None,
                [name] if library.inner && is_its(name).is_some() => return is_its(name),
                _ => {}
            }
        }
        let by_path = || paths::named(known, &self.scopes, call, &path).or_else(|| paths::of_library(known, &self.scopes, call, &path));
        let [name] = path.as_slice() else { return by_path() };
        let at = call.root.text_range().start();
        // The last one before it is the one that the name has there.
        let Some(known) = known.iter().rfind(|k| k.by.is_none() && k.library.is_none() && k.name == *name && k.scope.contains(&at)) else {
            let may_be_another = self.unseen.contains(name) || self.open.iter().any(|o| o.scope.contains(&at) && o.may_define(name));
            return if may_be_another { None } else { by_path() };
        };
        // But for one of a `#[macro_use] mod` after it.
        let is_after = |o: &&Open| o.scope.start > known.scope.start && o.scope.contains(&at);
        if self.open.iter().filter(is_after).any(|o| o.may_define(name)) {
            return None;
        }
        // Or of a `mod` whose own file has the attribute.
        let is_handed_on = |h: &HandedOn| h.name == *name && h.scope.start > known.scope.start.into() && h.scope.contains(&u32::from(at));
        if self.handed.iter().any(is_handed_on) {
            return None;
        }
        Some(known)
    }

    /// The library whose macro wrote the name that `made` has for its own.
    fn library_of(known: &[Known<'a>], made: &ast::MacroCall, call: &Call<'_>) -> Option<InLibrary<'a>> {
        let (pieces, at) = (call.pieces?, usize::from(made.path()?.syntax().text_range().start()));
        let piece = pieces.get(pieces.partition_point(|p| p.at.end <= at)).filter(|p| p.outside && p.at.contains(&at))?;
        known.iter().find(|k| k.source == piece.text)?.library
    }

    /// Whether what `call`, of the macro `of`, writes is asked for: any, one that may write a `mod`, or one that may call a library's.
    fn is_asked(&self, of: &Known<'_>, call: &Call<'_>) -> bool {
        let text = || &call.text[call.node.text_range()];
        match self.asked {
            Asked::Own | Asked::Others | Asked::Every => true,
            Asked::Items => self.leading.contains(&of.name) || may_have_a_module(text()),
            Asked::Libraries => {
                let leads = |text: &str| crate::shared_macros::called(text).any(|name| self.leading.contains(name));
                if of.library.is_none() {
                    return call.of_others || self.leading.contains(&of.name) || made_tree(call).is_some_and(leads);
                }
                let whose = |name: &str| self.names.get(name).copied();
                self.wanted.values || given_text(call).is_none_or(|text| telling::may_tell(&text, self.wanted.names, &whose))
            }
        }
    }

    /// Expand `call` and the calls in what it writes.
    fn expand(&mut self, call: &Call<'_>) -> Option<()> {
        let made = ast::MacroCall::cast(call.node.clone())?;
        let known = Rc::clone(&self.known);
        let known_as = self.definition(&known, &made, call)?;
        let source = known_as.source;
        let of_others = call.of_others || if self.asked == Asked::Libraries { known_as.library.is_some() } else { source != 0 };
        self.count += 1;
        let definition = if self.is_asked(known_as, call) { known_as.definition(self.year)? } else { return None };
        if self.count > MOST_CALLS || self.written > self.most {
            return None;
        }
        let given = made.token_tree()?;
        let written = &call.text[given.syntax().text_range()];
        // Of the same scope and under the same attributes, one is enough.
        let tells_types = || known.iter().filter_map(|k| k.definition(self.year)).any(Definition::tells_number_types);
        let alike = !*self.tells_types.get_or_init(tells_types);
        if let Some(key) = rules::but_for_number_types(written).filter(|_| alike) {
            let is_call = |n: &SyntaxNode| matches!(n.kind(), SyntaxKind::MACRO_CALL | SyntaxKind::MACRO_EXPR | SyntaxKind::EXPR_STMT);
            let around = call.root.ancestors().find(|n| !is_call(n));
            let attrs = own_attrs(call.root).chain(call.attrs.iter().cloned()).chain(own_attrs(call.node)).collect();
            if !self.of_types.insert((source, definition.at(), around, attrs, call.in_tests, key)) {
                return None;
            }
        }
        let given = rules::arguments(given.syntax(), call.text).ok()?;
        let mut expansion = definition.expand(&given, call.text, self.year, true, alike).ok()?;
        if let Some(library) = known_as.library {
            let exports = |name: &str| known.iter().any(|k| k.name == name && k.library.is_some_and(|l| l.name == library.name));
            name_std_s_alone(&mut expansion, &exports);
        }
        self.written += expansion.text.len();
        // That a call writes none of the items around it says what is before the next one. A library may have another version.
        let is_nothing = expansion.segments.is_empty() && !(known_as.library.is_none() && is_in_a_list(call.node));
        if self.written > self.most || is_nothing {
            return None;
        }
        let (before, after) = around(call.node)?;
        let text = format!("{before}{}{after}", expansion.text);
        let parse = nesting::parse(&text, nesting::edition(self.year)).filter(|p| p.errors().is_empty())?;
        let (pieces, unseen) = pieces(&expansion, call, (source, self.count, known_as.library.is_some()), before.len());
        let mut made = Expanded {
            root: parse.tree().syntax().clone(),
            text,
            call: call.root.clone(),
            of: call.node.clone(),
            calls: Rc::new(call.outside.iter().chain([call.node]).cloned().collect()),
            attrs: Rc::clone(&call.attrs),
            in_tests: call.in_tests,
            constant: call.constant,
            pieces,
            unseen,
            written: before.len()..before.len() + expansion.text.len(),
            passed: Vec::new(),
            nested: call.depth > 0,
        };
        // The calls in it that are expanded, which have what they are given again.
        let mut passed: Vec<Range<usize>> = Vec::new();
        if call.depth < if self.asked == Asked::Items { DEEPEST_FOR_ITEMS } else { DEEPEST } {
            for node in walk::nodes(&made.root, |kind| kind == SyntaxKind::MACRO_CALL) {
                if self.asked == Asked::Items && !is_among_items(&node) || self.asked == Asked::Every && !is_in_a_list(&node) {
                    continue;
                }
                let (within, is_in_tests) = attrs_within(&node);
                let attrs = made.attrs.iter().cloned().chain(within).collect();
                let is_expanded = self.expand(&Call {
                    node: &node,
                    text: &made.text,
                    pieces: Some(&made.pieces),
                    unseen: &made.unseen,
                    root: call.root,
                    outside: Rc::clone(&made.calls),
                    attrs: Rc::new(attrs),
                    in_tests: made.in_tests || is_in_tests,
                    constant: call.constant || crate::tokens::in_const_context(&node),
                    depth: call.depth + 1,
                    of_others,
                });
                passed.extend(is_expanded.map(|()| node.text_range().start().into()..node.text_range().end().into()));
            }
        }
        let is_asked = match self.asked {
            Asked::Own | Asked::Items | Asked::Every => true,
            Asked::Others => of_others,
            // A macro that takes one token after another hands on all that it is given, once for each.
            Asked::Libraries => {
                let is_passed = |p: &Piece| p.outside || passed.iter().any(|at| at.start <= p.at.start && p.at.end <= at.end);
                of_others && (self.wanted.values || !made.pieces.iter().all(is_passed))
            }
        };
        if is_asked {
            made.passed = passed;
            self.out.push(made);
        }
        Some(())
    }
}

/// What the calls in `file`, whose text is `text`, of its own macros write, where none of those `handed` on to it has the name.
pub(crate) fn of_file(text: &str, file: &SyntaxNode, own: &OwnMacros<'_>, handed: &[HandedOn]) -> Vec<Expanded> {
    if text.contains("macro_rules") { written(text, file, own, (&[], handed), (Asked::Own, EVERY)) } else { Vec::new() }
}

/// What the calls in `file` of the macros `given` write, and the calls in that: not what [`of_file`] has.
pub(crate) fn of_given(text: &str, file: &SyntaxNode, own: &OwnMacros<'_>, given: &[Given<'_>]) -> Vec<Expanded> {
    if given.iter().any(|g| g.text.is_some()) { written(text, file, own, (given, &[]), (Asked::Others, EVERY)) } else { Vec::new() }
}

/// What the calls in `file` of the macros of libraries write, those in what other macros write among them. `others` are first the macros
/// that the file has of its crate's other files, and then those of libraries. Where no values are `wanted`, a call that gives nothing which a lint is
/// about isn't expanded.
pub(crate) fn of_libraries(
    text: &str,
    file: &SyntaxNode,
    own: &OwnMacros<'_>,
    others: (&[Given<'_>], &[HandedOn]),
    wanted: Wanted<'_>,
) -> Vec<Expanded> {
    if others.0.iter().any(|g| g.library.is_some() && g.text.is_some()) {
        written(text, file, own, others, (Asked::Libraries, wanted))
    } else {
        Vec::new()
    }
}

/// What the calls in the place of an item in `file`, of its own macros and of `others`, write, all in one: what one writes may be a call of another's. With `only`, what those calls do. `others` are as for [`of_libraries`].
pub(crate) fn of_every(
    text: &str,
    file: &SyntaxNode,
    own: &OwnMacros<'_>,
    others: (&[Given<'_>], &[HandedOn]),
    only: Option<&HashSet<SyntaxNode>>,
) -> Vec<Expanded> {
    written(text, file, own, others, (Asked::Every, Wanted { only, ..EVERY }))
}

/// Whether the call `node` stands where a module, a trait or an `impl` has its items.
fn is_in_a_list(node: &SyntaxNode) -> bool {
    is_among_items(node) || node.parent().is_some_and(|p| p.kind() == SyntaxKind::ASSOC_ITEM_LIST)
}

/// Whether the call `node` stands where a module has its items.
fn is_among_items(node: &SyntaxNode) -> bool {
    node.parent().is_some_and(|p| matches!(p.kind(), SyntaxKind::SOURCE_FILE | SyntaxKind::ITEM_LIST | SyntaxKind::MACRO_ITEMS))
}

/// Whether `text` has the word `mod`, or a `macro_rules!`: one that a macro writes takes the name from another.
fn may_have_a_module(text: &str) -> bool {
    let is_in_a_word = |c: char| c == '_' || c.is_alphanumeric();
    let is_word = |at: usize| !text[..at].ends_with(is_in_a_word) && !text[at + "mod".len()..].starts_with(is_in_a_word);
    text.contains("macro_rules") || text.match_indices("mod").any(|(at, _)| is_word(at))
}

/// The names of those of `known` that may write a `mod` whatever they are given: they have the word, or call one that does.
fn writing_modules(known: &[Known<'_>]) -> HashSet<String> {
    leading_to(known, HashSet::new(), &may_have_a_module)
}

/// The names of those of `known` that are a library's, or that may call one.
fn calling_libraries(known: &[Known<'_>]) -> HashSet<String> {
    let of_libraries = known.iter().filter(|k| k.library.is_some()).map(|k| k.name.clone()).collect();
    leading_to(known, of_libraries, &|_| false)
}

/// `out`, and the names of those of `known` whose rules `has` something, or that call one that is in it.
fn leading_to(known: &[Known<'_>], mut out: HashSet<String>, has: &dyn Fn(&str) -> bool) -> HashSet<String> {
    let mut others: Vec<(String, String)> = known.iter().filter_map(|k| Some((k.name.clone(), k.rules()?))).collect();
    loop {
        let writes = |(_, text): &(String, String)| has(text) || crate::shared_macros::called(text).any(|name| out.contains(name));
        let (more, rest): (Vec<_>, Vec<_>) = others.into_iter().partition(writes);
        if more.is_empty() {
            return out;
        }
        out.extend(more.into_iter().map(|(name, _)| name));
        others = rest;
    }
}

/// The items that the calls among the items of `file` write, of its own macros and of those `given`: for each call that may write a `mod`,
/// and each such in what one writes, the file that has them.
pub(crate) fn of_items(
    text: &str,
    file: &SyntaxNode,
    own: &OwnMacros<'_>,
    others: (&[Given<'_>], &[HandedOn]),
) -> HashMap<SyntaxNode, SyntaxNode> {
    written(text, file, own, others, (Asked::Items, EVERY)).into_iter().map(|made| (made.of, made.root)).collect()
}

/// The names among those `given` by a path that `text` defines somewhere else than where `times` counts them.
fn unseen_in(text: &str, given: &[Given<'_>], times: &HashMap<String, usize>) -> HashSet<String> {
    let mut all: HashMap<&str, usize> = HashMap::new();
    defined(text).for_each(|name| *all.entry(name).or_default() += 1);
    let by_path = given.iter().filter(|g| g.by.is_some() || g.library.is_some()).map(|g| g.name);
    by_path.filter(|name| times.get(*name) != all.get(name)).map(str::to_string).collect()
}

/// The name of each `macro_rules!` in `text`, those in what a macro writes or takes among them.
pub(crate) fn defined(text: &str) -> impl Iterator<Item = &str> {
    let after = text.split("macro_rules").skip(1).filter_map(|after| after.trim_start().strip_prefix('!'));
    let names = after.map(|after| after.trim_start().trim_start_matches("r#"));
    names.map(|after| after.split(|c: char| c != '_' && !c.is_alphanumeric()).next().unwrap_or_default())
}

fn written(
    text: &str,
    file: &SyntaxNode,
    own: &OwnMacros<'_>,
    (given, handed): (&[Given<'_>], &[HandedOn]),
    (asked, wanted): (Asked, Wanted<'_>),
) -> Vec<Expanded> {
    let of_items = asked == Asked::Items;
    // What a `clippy::msrv` in the file is on isn't followed into what a macro writes. A module has it from its own file's place.
    if !of_items && text.contains("msrv") {
        return Vec::new();
    }
    let mut known: Vec<Known<'_>> = Vec::new();
    // Those that some build doesn't have, or that aren't read.
    let mut unsure: HashSet<String> = HashSet::new();
    // One walk over the file for all three.
    let (mut modules, mut calls) = (Vec::new(), Vec::new());
    for node in walk::nodes(file, |kind| matches!(kind, SyntaxKind::MACRO_RULES | SyntaxKind::MODULE | SyntaxKind::MACRO_CALL)) {
        match node.kind() {
            SyntaxKind::MODULE => modules.push(node.clone()),
            SyntaxKind::MACRO_CALL => calls.push(node.clone()),
            _ => {}
        }
        let Some(rules) = ast::MacroRules::cast(node.clone()) else { continue };
        let Some(name) = rules.name().map(|n| n.text().trim_start_matches("r#").to_string()) else { continue };
        let (Some(around), Some(group)) = (node.parent(), rules.token_tree()) else { continue };
        if own_attrs(&node).any(|a| a.starts_with("cfg")) {
            unsure.insert(name.clone());
        }
        let scope = node.text_range().end()..around.text_range().end();
        known.push(Known::new(name, scope, text, group.syntax().clone()));
    }
    let mut times: HashMap<String, usize> = HashMap::new();
    for one in &known {
        *times.entry(one.name.clone()).or_default() += 1;
    }
    for one in &mut known {
        if unsure.contains(&one.name) || !own.are_all(&one.name, times[&one.name]) {
            one.group = OnceCell::from(None);
        }
    }
    if known.iter().all(|k| matches!(k.group.get(), Some(None))) && given.is_empty() {
        return Vec::new();
    }
    let unseen = unseen_in(text, given, &times);
    known.extend(given.iter().enumerate().map(|(at, given)| Known::given(at, given, own.year)));
    // The last one that is before a call is its macro. What another file hands on is there from the end of the `mod`.
    known.sort_by_key(|k| k.scope.start);
    let has_libraries = given.iter().any(|g| g.library.is_some());
    let (for_a_file, for_each_byte) = match asked {
        Asked::Every if has_libraries => (FOR_A_FILE_OF_LIBRARIES, FOR_EACH_BYTE_OF_LIBRARIES),
        Asked::Own | Asked::Others | Asked::Every => (FOR_A_FILE, FOR_EACH_BYTE),
        Asked::Items => (FOR_A_FILE, FOR_EACH_BYTE_OF_ITEMS),
        Asked::Libraries => (FOR_A_FILE_OF_LIBRARIES, FOR_EACH_BYTE_OF_LIBRARIES),
    };
    let most = MOST_WRITTEN.min(for_a_file + for_each_byte * text.len());
    let leading = match asked {
        Asked::Own | Asked::Others | Asked::Every => HashSet::new(),
        Asked::Items => writing_modules(&known),
        Asked::Libraries => calling_libraries(&known),
    };
    let mut names: HashMap<String, bool> = HashMap::new();
    for one in &known {
        *names.entry(one.name.clone()).or_insert(true) &= one.library.is_some();
    }
    let mut expander = Expander {
        names,
        known: Rc::new(known),
        scopes: paths::Scopes::default(),
        unseen,
        open: modules
            .into_iter()
            .filter(|m| !is_in_a_file(m) || given.is_empty() && matches!(asked, Asked::Own | Asked::Others))
            .filter_map(Open::of)
            .collect(),
        handed,
        asked,
        wanted,
        leading,
        // One of the calls that differ in types alone is enough for a finding, and not for the modules. To know whether a library's macros tell
        // types apart, all of them would be read.
        tells_types: if has_libraries || matches!(asked, Asked::Items | Asked::Libraries) { OnceCell::from(true) } else { OnceCell::new() },
        year: own.year,
        written: 0,
        most,
        of_types: HashSet::new(),
        count: 0,
        out: Vec::new(),
    };
    // One that nests too deep is no reason to refuse the file.
    nesting::watch(|| {
        for node in calls.into_iter().filter(|node| wanted.only.is_none_or(|only| only.contains(node))) {
            if of_items && !is_among_items(&node) || asked == Asked::Every && !is_in_a_list(&node) {
                continue;
            }
            let constant = crate::tokens::in_const_context(&node);
            expander.expand(&Call {
                node: &node,
                text,
                pieces: None,
                unseen: &[],
                root: &node,
                outside: Rc::default(),
                attrs: Rc::default(),
                in_tests: false,
                constant,
                depth: 0,
                of_others: false,
            });
        }
    });
    expander.out
}

#[cfg(test)]
mod tests;
