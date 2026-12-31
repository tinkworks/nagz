//! What a file's own `macro_rules!` write, as trees that the lints of one file are run on, with the place in the file that each part
//! comes from. clippy looks at the code after expansion: what a macro of the crate writes is linted where its definition has it, and
//! what it is given where the call has it.
//!
//! Only a call that this can be sure of is expanded: one by a path that [`paths`] knows, or by its name alone, of a `macro_rules!` that is before it in a scope around
//! it, where the file gives that name to nothing else ([`OwnMacros::are_all`]), and that [`rules`] can match and write out as code
//! without an error. What the crate's other files define comes as [`Given`] ([`of_given`]); what another crate does isn't known here. What
//! has a finding there is said by [`Lint::within`](crate::Lint::within).

pub(crate) mod paths;
pub(crate) mod rules;

use crate::Lint;
use crate::lints::Within;
use crate::nesting;
use crate::source::{attrs_within, head_start, own_attrs};
use crate::syntax::arguments::OwnMacros;
use crate::syntax::walk;
use paths::ByPath;
use ra_ap_syntax::ast::{self, HasName};
use ra_ap_syntax::{AstNode, SyntaxKind, SyntaxNode, SyntaxToken, TextSize};
use rules::Definition;
use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;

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

/// The most calls that are expanded for one file, those in what others write among them.
const MOST_CALLS: usize = 1 << 12;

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
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Given<'a> {
    pub(crate) name: &'a str,
    /// Where the name has it here, in bytes.
    pub(crate) scope: Range<u32>,
    /// The module that has it by the name, for one that a path names.
    pub(crate) by: Option<ByPath>,
    /// The definition, without its attributes. `None` when it isn't known which macro the name has there.
    pub(crate) text: Option<&'a str>,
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
    /// Whether it is an argument for a name, a type or the like.
    is_name: bool,
    /// Whether it is, or has, a `$b:block`.
    is_block: bool,
}

impl Piece {
    /// What the definition `by` in `text` has itself.
    fn of_rule(segment: &rules::Segment, text: Source, by: usize) -> Piece {
        Piece { at: segment.at.clone(), file: segment.of.start, text, by, is_name: false, is_block: false }
    }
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
    /// The attributes around this one in what other calls write, outermost first.
    pub(crate) attrs: Rc<Vec<String>>,
    /// Whether the call is where a constant is computed.
    pub(crate) constant: bool,
    pieces: Vec<Piece>,
    /// Where a `$vis` is put that is nothing: rustc has the item or the field after it start in the definition, at the `$vis`.
    unseen: Vec<usize>,
    /// What of the text the call writes, which the rest is around.
    written: Range<usize>,
    /// Whether it is written by a call that another writes: where rustc has what is of more than one definition isn't worked out.
    nested: bool,
}

impl Expanded {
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
    fn writes(&self, node: &SyntaxNode) -> bool {
        let range = node.text_range();
        self.written.start <= range.start().into() && usize::from(range.end()) <= self.written.end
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

    /// `node` without the parentheses around it that the call didn't give, when it gave what is in them: rustc has the `$e` of a
    /// `($e)` where that is written.
    fn peeled(&self, node: &SyntaxNode) -> SyntaxNode {
        let inside = |n: &SyntaxNode| if n.kind() == SyntaxKind::PAREN_EXPR { n.first_child() } else { None };
        let peeled = std::iter::successors(Some(node.clone()), inside).last().unwrap_or_else(|| node.clone());
        if !self.is_given(node) && self.is_given(&peeled) { peeled } else { node.clone() }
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

    /// Where the file has what is at `at`, when that is of an argument.
    pub(crate) fn in_file(&self, at: TextSize) -> Option<TextSize> {
        let at = usize::from(at);
        let piece = self.piece(at).filter(|p| p.by == 0)?;
        TextSize::try_from(piece.file + at - piece.at.start).ok()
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
            Within::InBlock => self.is_of_its_block(node),
            Within::Kept => {
                let is_itself = |n: &SyntaxNode| matches!(n.kind(), K::MACRO_CALL | K::MACRO_EXPR | K::PAREN_EXPR | K::EXPR_STMT);
                let around = node.ancestors().skip(1).find(|n| !is_itself(n));
                // `$name!($e)` is the definition's call, whatever gave it the name.
                let is_named = self.piece(node.text_range().start().into()).is_some_and(|p| p.is_name);
                self.is_given(node) && !is_named && around.is_none_or(|n| !self.writes(&n) || self.is_given(&n))
            }
            Within::Nothing => false,
        }
    }

    /// Where the file, or the definition of another one, has a finding on `node` that starts at `start`. What a definition begins is there, whatever `$name` it has in
    /// it. `None` for what an argument begins and the definition goes on with, as in `$a == $b`: clippy says nothing of some of it,
    /// and rustc has the rest at the `$a` or after it.
    pub(crate) fn place(&self, node: &SyntaxNode, start: TextSize, lint: Lint) -> Option<(Source, TextSize)> {
        let node = &self.peeled(node);
        let own = node.text_range().start();
        // What the call didn't give before what it gave is the parentheses around it.
        let is_put_around = self.piece(start.into()).is_none_or(|p| p.by != 0);
        let start = if start < own && is_put_around && self.is_given(node) { own } else { start };
        let at = usize::from(start);
        // A parenthesis of the definition's before what the call gave isn't where that starts.
        let first = self.piece(at).filter(|first| {
            first.by == 0 || !matches!(lint.within(), Within::Given | Within::GivenWhole | Within::InFunction | Within::Kept)
        })?;
        // What starts there: the node, or a part of it such as a field. Where a lint is about the visibility that one starts with,
        // only that is meant.
        let is_inside = node.text_range().contains(start);
        let token: Option<SyntaxToken> = is_inside.then(|| node.token_at_offset(start).right_biased()).flatten();
        let of_node = token.iter().flat_map(SyntaxToken::parent_ancestors).take_while(|n| n.text_range().len() < node.text_range().len());
        let starts = |n: &SyntaxNode| start == n.text_range().start() || start == head_start(n);
        let whole = of_node.chain([node.clone()]).filter(starts).last();
        let is_visibility = |n: &SyntaxNode| n.children().any(|c| c.kind() == SyntaxKind::VISIBILITY && c.text_range().start() == start);
        // A field without a visibility starts with its name or its type, and rustc has it at the `$name` when that is of an argument.
        let is_field = |n: &SyntaxNode| matches!(n.kind(), SyntaxKind::RECORD_FIELD | SyntaxKind::TUPLE_FIELD) && !is_visibility(n);
        if self.unseen.contains(&at) || first.is_name && whole.as_ref().is_some_and(is_field) {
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
    /// Its rules, with the text that they are in. `None` for one that isn't expanded.
    group: Option<(Source, &'a str, SyntaxNode)>,
    definition: OnceCell<Option<Definition<'a>>>,
}

impl<'a> Known<'a> {
    fn new(name: String, scope: Range<TextSize>, group: Option<(Source, &'a str, SyntaxNode)>) -> Known<'a> {
        Known { name, scope, by: None, group, definition: OnceCell::new() }
    }

    /// Of another file.
    fn given(at: usize, given: &Given<'a>, year: u16) -> Known<'a> {
        let group = |text: &'a str| {
            let file = nesting::parse(text, nesting::edition(year))?.tree();
            Some((at + 1, text, file.syntax().children().find_map(ast::MacroRules::cast)?.token_tree()?.syntax().clone()))
        };
        let scope = TextSize::from(given.scope.start)..TextSize::from(given.scope.end);
        Known { by: given.by.clone(), ..Known::new(given.name.to_string(), scope, given.text.and_then(group)) }
    }

    fn definition(&self) -> Option<&Definition<'a>> {
        self.definition.get_or_init(|| self.group.as_ref().map(|(_, text, group)| Definition::new(group, text))).as_ref()
    }

    /// The text that the definition is in.
    fn source(&self) -> Source {
        self.group.as_ref().map_or(0, |(source, ..)| *source)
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
        // To the end of the `mod` around it, or further when that has the attribute too.
        let out = |m: &SyntaxNode| m.ancestors().skip(1).find(|n| n.kind() == SyntaxKind::MODULE).filter(is_macro_use);
        let last = std::iter::successors(Some(module.clone()), out).last()?;
        Some(Open { scope: module.text_range().end()..last.parent()?.text_range().end(), module, names: OnceCell::new() })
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

/// A macro by its text and its place there, what is around a call of it, the attributes there and what it is given but for types of numbers.
type ButForTypes = (Source, TextSize, Option<SyntaxNode>, Vec<String>, String);

struct Expander<'a> {
    known: Rc<Vec<Known<'a>>>,
    scopes: paths::Scopes,
    /// The macros that the file may have in a way that `known` doesn't show, such as by what another macro writes.
    unseen: HashSet<String>,
    open: Vec<Open>,
    handed: &'a [HandedOn],
    /// Whether only what a macro of another file has a part in is asked for: the calls of one, and those in what it writes.
    of_others: bool,
    /// The macros that may write a `mod` by themselves, when only the calls that stand where the items of a module do and may write one are
    /// asked for ([`of_items`]).
    of_items: Option<HashSet<String>>,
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
    attrs: Rc<Vec<String>>,
    constant: bool,
    depth: usize,
    /// Whether a macro of another file wrote it.
    of_others: bool,
}

impl<'a> Expander<'a> {
    /// The definition that `call` is of, by where the call in the file is: a `macro_rules!` has the names of its scope.
    fn definition<'k>(&self, known: &'k [Known<'a>], made: &ast::MacroCall, call: &Call<'_>) -> Option<&'k Known<'a>> {
        let path = crate::outline::segments(&made.path()?)?;
        let [name] = path.as_slice() else { return paths::named(known, &self.scopes, call, &path) };
        let at = call.root.text_range().start();
        // The last one before it is the one that the name has there.
        let Some(known) = known.iter().rfind(|k| k.by.is_none() && k.name == *name && k.scope.contains(&at)) else {
            let may_be_another = self.unseen.contains(name) || self.open.iter().any(|o| o.scope.contains(&at) && o.may_define(name));
            return if may_be_another { None } else { paths::named(known, &self.scopes, call, &path) };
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

    /// Whether what `call`, of the macro `of`, writes is asked for: any, or one that may write a `mod`.
    fn is_asked(&self, of: &Known<'_>, call: &Call<'_>) -> bool {
        self.of_items.as_ref().is_none_or(|own| own.contains(&of.name) || may_have_a_module(&call.node.text().to_string()))
    }

    /// Expand `call` and the calls in what it writes.
    fn expand(&mut self, call: &Call<'_>) -> Option<()> {
        let made = ast::MacroCall::cast(call.node.clone())?;
        let known = Rc::clone(&self.known);
        let known_as = self.definition(&known, &made, call)?;
        let (definition, source) = (known_as.definition()?, known_as.source());
        let of_others = call.of_others || source != 0;
        self.count += 1;
        if !self.is_asked(known_as, call) || self.count > MOST_CALLS || self.written > self.most {
            return None;
        }
        let given = made.token_tree()?;
        let written = given.syntax().text().to_string();
        // Of the same scope and under the same attributes, one is enough.
        let tells_types = || known.iter().filter_map(Known::definition).any(Definition::tells_number_types);
        let alike = !*self.tells_types.get_or_init(tells_types);
        if let Some(key) = rules::but_for_number_types(&written).filter(|_| alike) {
            let is_call = |n: &SyntaxNode| matches!(n.kind(), SyntaxKind::MACRO_CALL | SyntaxKind::MACRO_EXPR | SyntaxKind::EXPR_STMT);
            let around = call.root.ancestors().find(|n| !is_call(n));
            let attrs = own_attrs(call.root).chain(call.attrs.iter().cloned()).chain(own_attrs(call.node)).collect();
            if !self.of_types.insert((source, definition.at(), around, attrs, key)) {
                return None;
            }
        }
        let given = rules::arguments(given.syntax(), call.text).ok()?;
        let expansion = definition.expand(&given, call.text, self.year, true, alike).ok()?;
        self.written += expansion.text.len();
        if self.written > self.most || expansion.segments.is_empty() {
            return None;
        }
        let (before, after) = around(call.node)?;
        let text = format!("{before}{}{after}", expansion.text);
        let parse = nesting::parse(&text, nesting::edition(self.year)).filter(|p| p.errors().is_empty())?;
        let mut pieces = Vec::new();
        let mut unseen = expansion.unseen;
        for segment in &expansion.segments {
            if segment.from == rules::From::Rule {
                pieces.push(Piece::of_rule(segment, source, self.count));
                continue;
            }
            // Without the parentheses that are put around an expression, which nobody wrote.
            let put = (segment.at.len() - segment.of.len()) / 2;
            let start = segment.at.start + put;
            let is_name = segment.from == rules::From::Other;
            let is_block = segment.from == rules::From::Block;
            let Some(outer) = call.pieces else {
                pieces.push(Piece { at: start..segment.at.end - put, file: segment.of.start, text: 0, by: 0, is_name, is_block });
                continue;
            };
            let inside = call.unseen.iter().filter(|at| segment.of.contains(at));
            unseen.extend(inside.map(|at| start + at - segment.of.start));
            let first = outer.partition_point(|p| p.at.end <= segment.of.start);
            for piece in outer[first..].iter().take_while(|p| p.at.start < segment.of.end) {
                let (from, to) = (piece.at.start.max(segment.of.start), piece.at.end.min(segment.of.end));
                pieces.push(Piece {
                    at: start + from - segment.of.start..start + to - segment.of.start,
                    file: piece.file + from - piece.at.start,
                    text: piece.text,
                    by: piece.by,
                    is_name: is_name || piece.is_name,
                    is_block: is_block || piece.is_block,
                });
            }
        }
        let unseen = unseen.into_iter().map(|at| at + before.len()).collect();
        for piece in &mut pieces {
            piece.at = piece.at.start + before.len()..piece.at.end + before.len();
        }
        let made = Expanded {
            root: parse.tree().syntax().clone(),
            text,
            call: call.root.clone(),
            of: call.node.clone(),
            attrs: Rc::clone(&call.attrs),
            constant: call.constant,
            pieces,
            unseen,
            written: before.len()..before.len() + expansion.text.len(),
            nested: call.depth > 0,
        };
        if call.depth < if self.of_items.is_some() { DEEPEST_FOR_ITEMS } else { DEEPEST } {
            for node in walk::nodes(&made.root, |kind| kind == SyntaxKind::MACRO_CALL) {
                if self.of_items.is_some() && !is_among_items(&node) {
                    continue;
                }
                let attrs = made.attrs.iter().cloned().chain(attrs_within(&node)).collect();
                self.expand(&Call {
                    node: &node,
                    text: &made.text,
                    pieces: Some(&made.pieces),
                    unseen: &made.unseen,
                    root: call.root,
                    attrs: Rc::new(attrs),
                    constant: call.constant || crate::tokens::in_const_context(&node),
                    depth: call.depth + 1,
                    of_others,
                });
            }
        }
        if of_others || !self.of_others {
            self.out.push(made);
        }
        Some(())
    }
}

/// What the calls in `file`, whose text is `text`, of its own macros write, where none of those `handed` on to it has the name.
pub(crate) fn of_file(text: &str, file: &SyntaxNode, own: &OwnMacros<'_>, handed: &[HandedOn]) -> Vec<Expanded> {
    if text.contains("macro_rules") { written(text, file, own, (&[], handed), false) } else { Vec::new() }
}

/// What the calls in `file` of the macros `given` write, and the calls in that: not what [`of_file`] has.
pub(crate) fn of_given(text: &str, file: &SyntaxNode, own: &OwnMacros<'_>, given: &[Given<'_>]) -> Vec<Expanded> {
    if given.iter().any(|g| g.text.is_some()) { written(text, file, own, (given, &[]), false) } else { Vec::new() }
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
    let text = |k: &Known<'_>| k.group.as_ref().map(|(_, _, group)| (k.name.clone(), group.text().to_string()));
    let mut others: Vec<(String, String)> = known.iter().filter_map(text).collect();
    let mut out: HashSet<String> = HashSet::new();
    loop {
        let writes =
            |(_, text): &(String, String)| may_have_a_module(text) || crate::shared_macros::called(text).any(|name| out.contains(name));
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
    written(text, file, own, others, true).into_iter().map(|made| (made.of, made.root)).collect()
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
    of_items: bool,
) -> Vec<Expanded> {
    // What a `clippy::msrv` in the file is on isn't followed into what a macro writes. A module has it from its own file's place.
    if !of_items && text.contains("msrv") {
        return Vec::new();
    }
    let mut known: Vec<Known<'_>> = Vec::new();
    // Those that some build doesn't have, or that aren't read.
    let mut unsure: HashSet<String> = HashSet::new();
    for node in walk::nodes(file, |kind| kind == SyntaxKind::MACRO_RULES) {
        let Some(rules) = ast::MacroRules::cast(node.clone()) else { continue };
        let Some(name) = rules.name().map(|n| n.text().trim_start_matches("r#").to_string()) else { continue };
        let (Some(around), Some(group)) = (node.parent(), rules.token_tree()) else { continue };
        if own_attrs(&node).any(|a| a.starts_with("cfg")) {
            unsure.insert(name.clone());
        }
        let scope = node.text_range().end()..around.text_range().end();
        known.push(Known::new(name, scope, Some((0, text, group.syntax().clone()))));
    }
    let mut times: HashMap<String, usize> = HashMap::new();
    for one in &known {
        *times.entry(one.name.clone()).or_default() += 1;
    }
    for one in &mut known {
        if unsure.contains(&one.name) || !own.are_all(&one.name, times[&one.name]) {
            one.group = None;
        }
    }
    if known.iter().all(|k| k.group.is_none()) && given.is_empty() {
        return Vec::new();
    }
    let is_seen = |name: &str| times.get(name).copied().unwrap_or_default() == defined(text).filter(|n| *n == name).count();
    let by_path: HashSet<&str> = given.iter().filter(|g| g.by.is_some()).map(|g| g.name).collect();
    let unseen = by_path.into_iter().filter(|name| !is_seen(name)).map(str::to_string).collect();
    known.extend(given.iter().enumerate().map(|(at, given)| Known::given(at, given, own.year)));
    // The last one that is before a call is its macro. What another file hands on is there from the end of the `mod`.
    known.sort_by_key(|k| k.scope.start);
    let for_each_byte = if of_items { FOR_EACH_BYTE_OF_ITEMS } else { FOR_EACH_BYTE };
    let most = MOST_WRITTEN.min(FOR_A_FILE + for_each_byte * text.len());
    let writes = of_items.then(|| writing_modules(&known));
    let mut expander = Expander {
        known: Rc::new(known),
        scopes: paths::Scopes::default(),
        unseen,
        open: walk::nodes(file, |kind| kind == SyntaxKind::MODULE)
            .filter(|m| given.is_empty() || !is_in_a_file(m))
            .filter_map(Open::of)
            .collect(),
        handed,
        of_others: !given.is_empty() && !of_items,
        of_items: writes,
        // One of the calls that differ in types alone is enough for a finding, and not for the modules.
        tells_types: if of_items { OnceCell::from(true) } else { OnceCell::new() },
        year: own.year,
        written: 0,
        most,
        of_types: HashSet::new(),
        count: 0,
        out: Vec::new(),
    };
    // One that nests too deep is no reason to refuse the file.
    nesting::watch(|| {
        for node in walk::nodes(file, |kind| kind == SyntaxKind::MACRO_CALL) {
            if of_items && !is_among_items(&node) {
                continue;
            }
            let constant = crate::tokens::in_const_context(&node);
            expander.expand(&Call {
                node: &node,
                text,
                pieces: None,
                unseen: &[],
                root: &node,
                attrs: Rc::default(),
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
