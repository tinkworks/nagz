//! What a file's own `macro_rules!` write, as trees that the lints of one file are run on, with the place in the file that each part
//! comes from. clippy looks at the code after expansion: what a macro of the crate writes is linted where its definition has it, and
//! what it is given where the call has it.
//!
//! Only a call that this can be sure of is expanded: one by its name alone, of a `macro_rules!` that is before it in a scope around
//! it, where the file gives that name to nothing else ([`OwnMacros::are_all`]), and that [`rules`] can match and write out as code
//! without an error. What another file or another crate defines isn't known here. What has a finding there is said by
//! [`Lint::within`](crate::Lint::within).

pub(crate) mod rules;

use crate::lints::Within;
use crate::nesting;
use crate::source::{attrs_within, own_attrs};
use crate::syntax::arguments::OwnMacros;
use crate::syntax::walk;
use ra_ap_syntax::ast::{self, HasName};
use ra_ap_syntax::{AstNode, SyntaxKind, SyntaxNode, TextSize};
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

/// The most calls that are expanded for one file, those in what others write among them.
const MOST_CALLS: usize = 1 << 12;

/// A part of what a call writes.
#[derive(Clone, Debug)]
struct Piece {
    at: Range<usize>,
    /// Where the file has its first byte.
    file: usize,
    /// The expansion whose definition wrote it, or 0 for what the file has as an argument.
    by: usize,
    /// Whether it is an argument for a name, a type or the like.
    is_name: bool,
}

/// What one call writes.
pub(crate) struct Expanded {
    /// A file with the code, and with what it needs around it to be parsed where the call is.
    pub(crate) root: SyntaxNode,
    pub(crate) text: String,
    /// The call in the file, which has the levels.
    pub(crate) call: SyntaxNode,
    /// The attributes around this one in what other calls write, outermost first.
    pub(crate) attrs: Rc<Vec<String>>,
    /// Whether the call is where a constant is computed.
    pub(crate) constant: bool,
    pieces: Vec<Piece>,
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

    /// `node` without the parentheses around it that the call didn't give, when it gave what is in them: rustc has the `$e` of a
    /// `($e)` where that is written.
    fn peeled(&self, node: &SyntaxNode) -> SyntaxNode {
        let inside = |n: &SyntaxNode| if n.kind() == SyntaxKind::PAREN_EXPR { n.first_child() } else { None };
        let peeled = std::iter::successors(Some(node.clone()), inside).last().unwrap_or_else(|| node.clone());
        if !self.is_given(node) && self.is_given(&peeled) { peeled } else { node.clone() }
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
            Within::Given => self.is_given(node),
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

    /// Where the file has a finding on `node` that starts at `start`. What a definition begins is there, whatever `$name` it has in
    /// it. `None` for what an argument begins and the definition goes on with, as in `$a == $b`: clippy says nothing of some of it,
    /// and rustc has the rest at the `$a` or after it.
    pub(crate) fn place(&self, node: &SyntaxNode, start: TextSize, within: Within) -> Option<TextSize> {
        let node = &self.peeled(node);
        let own = node.text_range().start();
        // What the call didn't give before what it gave is the parentheses around it.
        let is_put_around = self.piece(start.into()).is_none_or(|p| p.by != 0);
        let start = if start < own && is_put_around && self.is_given(node) { own } else { start };
        let at = usize::from(start);
        // A parenthesis of the definition's before what the call gave isn't where that starts.
        let first = self.piece(at).filter(|first| first.by == 0 || !matches!(within, Within::Given | Within::Kept))?;
        // Of the visibility that an item starts with, only that is meant.
        let is_visibility = node.children().any(|n| n.kind() == SyntaxKind::VISIBILITY && n.text_range().start() == start);
        let is_whole = !is_visibility && (start == node.text_range().start() || start == crate::source::head_start(node));
        let is_known = !is_whole || first.by != 0 && !self.nested || self.is_of_one(node);
        TextSize::try_from(first.file + at - first.at.start).ok().filter(|_| is_known)
    }
}

/// A `macro_rules!` of the file, and where it can be called by its name.
struct Known<'a> {
    name: String,
    scope: Range<TextSize>,
    group: SyntaxNode,
    definition: OnceCell<Definition<'a>>,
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

struct Expander<'a> {
    file: &'a str,
    known: Rc<Vec<Known<'a>>>,
    year: u16,
    written: usize,
    /// How much may be.
    most: usize,
    /// The calls that others are the same as but for types of numbers, by the macro, what is around them and what they are given.
    of_types: HashSet<(TextSize, Option<SyntaxNode>, Vec<String>, String)>,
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
    /// The call in the file.
    root: &'c SyntaxNode,
    attrs: Rc<Vec<String>>,
    constant: bool,
    depth: usize,
}

impl<'a> Expander<'a> {
    /// The definition that `call` is of, by where the call in the file is: a `macro_rules!` has the names of its scope.
    fn definition<'k>(&self, known: &'k [Known<'a>], call: &ast::MacroCall, root: &SyntaxNode) -> Option<&'k Definition<'a>> {
        let path = call.path().filter(|p| p.qualifier().is_none())?;
        let name = path.segment()?.name_ref()?;
        let name = name.text().trim_start_matches("r#");
        let at = root.text_range().start();
        // The last one before it is the one that the name has there.
        let known = known.iter().rfind(|k| k.name == name && k.scope.contains(&at))?;
        Some(known.definition.get_or_init(|| Definition::new(&known.group, self.file)))
    }

    /// Expand `call` and the calls in what it writes.
    fn expand(&mut self, call: &Call<'_>) -> Option<()> {
        let made = ast::MacroCall::cast(call.node.clone())?;
        let known = Rc::clone(&self.known);
        let definition = self.definition(&known, &made, call.root)?;
        self.count += 1;
        if self.count > MOST_CALLS || self.written > self.most {
            return None;
        }
        let given = made.token_tree()?;
        let written = given.syntax().text().to_string();
        // Of the same scope and under the same attributes, one is enough.
        if let Some(key) = rules::but_for_number_types(&written) {
            let is_call = |n: &SyntaxNode| matches!(n.kind(), SyntaxKind::MACRO_CALL | SyntaxKind::MACRO_EXPR | SyntaxKind::EXPR_STMT);
            let around = call.root.ancestors().find(|n| !is_call(n));
            let attrs = own_attrs(call.root).chain(call.attrs.iter().cloned()).chain(own_attrs(call.node)).collect();
            if !self.of_types.insert((definition.at(), around, attrs, key)) {
                return None;
            }
        }
        let given = rules::arguments(given.syntax(), call.text).ok()?;
        let expansion = definition.expand(&given, call.text, self.year, true).ok()?;
        self.written += expansion.text.len();
        if self.written > self.most || expansion.segments.is_empty() {
            return None;
        }
        let (before, after) = around(call.node)?;
        let text = format!("{before}{}{after}", expansion.text);
        let parse = nesting::parse(&text, nesting::edition(self.year)).filter(|p| p.errors().is_empty())?;
        let mut pieces = Vec::new();
        for segment in &expansion.segments {
            if segment.from == rules::From::Rule {
                pieces.push(Piece { at: segment.at.clone(), file: segment.of.start, by: self.count, is_name: false });
                continue;
            }
            // Without the parentheses that are put around an expression, which nobody wrote.
            let put = (segment.at.len() - segment.of.len()) / 2;
            let start = segment.at.start + put;
            let is_name = segment.from == rules::From::Other;
            let Some(outer) = call.pieces else {
                pieces.push(Piece { at: start..segment.at.end - put, file: segment.of.start, by: 0, is_name });
                continue;
            };
            let first = outer.partition_point(|p| p.at.end <= segment.of.start);
            for piece in outer[first..].iter().take_while(|p| p.at.start < segment.of.end) {
                let (from, to) = (piece.at.start.max(segment.of.start), piece.at.end.min(segment.of.end));
                pieces.push(Piece {
                    at: start + from - segment.of.start..start + to - segment.of.start,
                    file: piece.file + from - piece.at.start,
                    by: piece.by,
                    is_name: is_name || piece.is_name,
                });
            }
        }
        for piece in &mut pieces {
            piece.at = piece.at.start + before.len()..piece.at.end + before.len();
        }
        let made = Expanded {
            root: parse.tree().syntax().clone(),
            text,
            call: call.root.clone(),
            attrs: Rc::clone(&call.attrs),
            constant: call.constant,
            pieces,
            written: before.len()..before.len() + expansion.text.len(),
            nested: call.depth > 0,
        };
        if call.depth < DEEPEST {
            for node in walk::nodes(&made.root, |kind| kind == SyntaxKind::MACRO_CALL) {
                let attrs = made.attrs.iter().cloned().chain(attrs_within(&node)).collect();
                self.expand(&Call {
                    node: &node,
                    text: &made.text,
                    pieces: Some(&made.pieces),
                    root: call.root,
                    attrs: Rc::new(attrs),
                    constant: call.constant || crate::tokens::in_const_context(&node),
                    depth: call.depth + 1,
                });
            }
        }
        self.out.push(made);
        Some(())
    }
}

/// What the calls in `file`, whose text is `text`, of its own macros write.
pub(crate) fn of_file(text: &str, file: &SyntaxNode, own: &OwnMacros<'_>) -> Vec<Expanded> {
    // What a `clippy::msrv` in the file is on isn't followed into what a macro writes.
    if !text.contains("macro_rules") || text.contains("msrv") {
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
        known.push(Known { name, scope, group: group.syntax().clone(), definition: OnceCell::new() });
    }
    let mut times: HashMap<String, usize> = HashMap::new();
    for one in &known {
        *times.entry(one.name.clone()).or_default() += 1;
    }
    known.retain(|k| !unsure.contains(&k.name) && own.are_all(&k.name, times[&k.name]));
    if known.is_empty() {
        return Vec::new();
    }
    let most = MOST_WRITTEN.min(FOR_A_FILE + FOR_EACH_BYTE * text.len());
    let mut expander = Expander {
        file: text,
        known: Rc::new(known),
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
            let constant = crate::tokens::in_const_context(&node);
            expander.expand(&Call { node: &node, text, pieces: None, root: &node, attrs: Rc::default(), constant, depth: 0 });
        }
    });
    expander.out
}

#[cfg(test)]
mod tests;
