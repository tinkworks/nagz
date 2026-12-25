//! The rules of a `macro_rules!`: which one a call matches, and what it writes, with the place that each part comes from.

use crate::nesting;
use ra_ap_syntax::ast::{self, HasModuleItem};
use ra_ap_syntax::{NodeOrToken, SyntaxKind, SyntaxNode};
use std::ops::Range;

/// The most bytes that a call may expand to, and the most tokens it may be given: one past them isn't looked into.
const LONGEST: usize = 1 << 16;
const MOST_TOKENS: usize = 4_096;

/// The most places at which an argument may end that are tried.
const MOST_ENDS: usize = 32;

/// Punctuation that rustc takes for one token, longest first.
const JOINED: [&str; 25] = [
    "<<=", ">>=", "...", "..=", "::", "->", "=>", "==", "!=", "<=", ">=", "&&", "||", "+=", "-=", "*=", "/=", "%=", "^=", "&=", "|=", "<<",
    ">>", "..", "$",
];

/// What a call can't be told of: a part of `macro_rules!` that isn't read here, or a text that isn't understood.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Unsure;

/// A token, or a group with what is in it, by its place in its text.
#[derive(Clone, Debug)]
pub(super) struct Tree {
    pub(super) at: Range<usize>,
    kind: SyntaxKind,
    inner: Option<Vec<Tree>>,
}

impl Tree {
    fn text<'t>(&self, text: &'t str) -> &'t str {
        &text[self.at.clone()]
    }

    /// The first byte of a group.
    fn opens(&self, text: &str) -> Option<u8> {
        self.inner.as_ref().and_then(|_| text.as_bytes().get(self.at.start)).copied()
    }

    fn is_name(&self, text: &str) -> bool {
        self.inner.is_none() && self.text(text).starts_with(|c: char| c.is_alphabetic() || c == '_') && !self.kind.is_literal()
    }
}

/// What is between the delimiters of `group`, a `TOKEN_TREE`. The places are from the start of the file of `group`.
pub(super) fn trees(group: &SyntaxNode) -> Vec<Tree> {
    let mut out: Vec<Tree> = Vec::new();
    let mut children = group.children_with_tokens().skip(1).peekable();
    while let Some(child) = children.next() {
        if children.peek().is_none() {
            break;
        }
        let (kind, range) = (child.kind(), child.text_range());
        let at = usize::from(range.start())..usize::from(range.end());
        match child {
            NodeOrToken::Node(node) => out.push(Tree { at, kind, inner: Some(trees(&node)) }),
            NodeOrToken::Token(token) if token.kind().is_trivia() => {}
            NodeOrToken::Token(_) => out.push(Tree { at, kind, inner: None }),
        }
    }
    out
}

/// `trees` with the punctuation that rustc joins as one token.
fn joined(trees: Vec<Tree>, text: &str) -> Vec<Tree> {
    let mut out: Vec<Tree> = Vec::new();
    let mut rest = trees.into_iter().peekable();
    while let Some(mut tree) = rest.next() {
        if let Some(inner) = tree.inner.take() {
            tree.inner = Some(joined(inner, text));
        } else if let Some(whole) = JOINED.iter().find(|j| text[tree.at.start..].starts_with(**j)).filter(|_| tree.kind.is_punct()) {
            let end = tree.at.start + whole.len();
            while rest.next_if(|next| next.inner.is_none() && next.at.end <= end).is_some() {}
            tree.at.end = end;
        }
        out.push(tree);
    }
    out
}

/// [`trees`], joined, for a call's arguments; `None` when there are too many.
pub(super) fn arguments(group: &SyntaxNode, text: &str) -> Result<Vec<Tree>, Unsure> {
    if group.descendants_with_tokens().take(MOST_TOKENS + 1).count() > MOST_TOKENS {
        return Err(Unsure);
    }
    Ok(joined(trees(group), text))
}

/// The kinds of fragment that are told apart here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fragment {
    Expr,
    Ident,
    Literal,
    Lifetime,
    Tt,
    Ty,
    Path,
    Pat,
    Block,
    Stmt,
    Meta,
    Vis,
}

fn fragment(name: &str) -> Option<Fragment> {
    Some(match name {
        "expr" | "expr_2021" => Fragment::Expr,
        "ident" => Fragment::Ident,
        "literal" => Fragment::Literal,
        "lifetime" => Fragment::Lifetime,
        "tt" => Fragment::Tt,
        "ty" => Fragment::Ty,
        "path" => Fragment::Path,
        "pat" | "pat_param" => Fragment::Pat,
        "block" => Fragment::Block,
        "stmt" => Fragment::Stmt,
        "meta" => Fragment::Meta,
        "vis" => Fragment::Vis,
        _ => return None,
    })
}

/// A part of what a rule matches, or of what it writes, where a variable has no fragment.
#[derive(Debug)]
enum Part {
    Token(Tree),
    Group(Tree, Vec<Part>),
    /// `$name:fragment`, with the name of a fragment that isn't read here as `None`.
    Variable(String, Option<Fragment>),
    /// `$( .. ) separator op`.
    Repeat(Vec<Part>, Option<Tree>, u8),
}

/// The parts of `trees`; `matcher` says whether they are what a rule matches.
fn parts(trees: &[Tree], text: &str, matcher: bool) -> Result<Vec<Part>, Unsure> {
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(tree) = trees.get(at) {
        at += 1;
        if let Some(inner) = &tree.inner {
            out.push(Part::Group(tree.clone(), parts(inner, text, matcher)?));
            continue;
        }
        if tree.text(text) != "$" {
            out.push(Part::Token(tree.clone()));
            continue;
        }
        let next = trees.get(at).ok_or(Unsure)?;
        at += 1;
        if let Some(inner) = &next.inner {
            if next.opens(text) != Some(b'(') {
                return Err(Unsure);
            }
            let operator = |t: Option<&Tree>| t.map(|t| t.text(text)).filter(|t| matches!(*t, "*" | "+" | "?")).map(|t| t.as_bytes()[0]);
            let (separator, op) = match (operator(trees.get(at)), operator(trees.get(at + 1))) {
                (Some(op), _) => (None, op),
                (None, Some(op)) => (trees.get(at).cloned(), op),
                (None, None) => return Err(Unsure),
            };
            at += 1 + usize::from(separator.is_some());
            out.push(Part::Repeat(parts(inner, text, matcher)?, separator, op));
        } else if next.is_name(text) && next.text(text) != "crate" {
            let name = next.text(text).to_string();
            let mut of = None;
            if matcher {
                let (colon, kind) = (trees.get(at).ok_or(Unsure)?, trees.get(at + 1).ok_or(Unsure)?);
                if colon.text(text) != ":" {
                    return Err(Unsure);
                }
                of = fragment(kind.text(text));
                at += 2;
            }
            out.push(Part::Variable(name, of));
        } else {
            // `$crate`, and the metavariable expressions `${..}` and `$$`.
            if next.text(text) != "crate" {
                return Err(Unsure);
            }
            out.push(Part::Token(next.clone()));
        }
    }
    Ok(out)
}

/// A rule: what it matches and what it writes.
struct Rule<'a> {
    matches: &'a Tree,
    writes: &'a Tree,
}

/// The rules of a definition, from what is between its delimiters.
fn rules<'a>(definition: &'a [Tree], text: &str) -> Result<Vec<Rule<'a>>, Unsure> {
    let mut out = Vec::new();
    for rule in definition.split(|t| t.inner.is_none() && t.text(text) == ";").filter(|r| !r.is_empty()) {
        let [matches, arrow, writes] = rule else { return Err(Unsure) };
        if matches.inner.is_none() || writes.inner.is_none() || arrow.text(text) != "=>" {
            return Err(Unsure);
        }
        out.push(Rule { matches, writes });
    }
    Ok(out)
}

/// What a variable stands for in a call.
#[derive(Clone, Debug)]
enum Bound {
    One(Fragment, Range<usize>),
    Many(Vec<Bound>),
}

type Bindings = Vec<(String, Bound)>;

/// The names of the variables in `parts`.
fn variables(parts: &[Part], out: &mut Vec<String>) {
    for part in parts {
        match part {
            Part::Variable(name, _) => out.push(name.clone()),
            Part::Group(_, inner) | Part::Repeat(inner, ..) => variables(inner, out),
            Part::Token(_) => {}
        }
    }
}

struct Matcher<'t> {
    /// The text of the definition, and that of the call.
    rule: &'t str,
    call: &'t str,
    year: u16,
}

impl Matcher<'_> {
    /// How many of `trees` the parts match, from the first; `None` when they don't. rustc refuses a call that more than one way
    /// matches, so the first one is the way.
    fn some(&self, parts: &[Part], trees: &[Tree], out: &mut Bindings) -> Result<Option<usize>, Unsure> {
        let mut at = 0;
        for part in parts {
            match part {
                Part::Token(token) => {
                    if trees.get(at).is_none_or(|t| t.inner.is_some() || t.text(self.call) != token.text(self.rule)) {
                        return Ok(None);
                    }
                    at += 1;
                }
                Part::Group(group, inner) => {
                    let Some(tree) = trees.get(at) else { return Ok(None) };
                    let Some(given) = tree.inner.as_ref().filter(|_| tree.opens(self.call) == group.opens(self.rule)) else {
                        return Ok(None);
                    };
                    if !self.all(inner, given, out)? {
                        return Ok(None);
                    }
                    at += 1;
                }
                Part::Variable(name, fragment) => {
                    let rest = trees.get(at..).unwrap_or_default();
                    let fragment = fragment.ok_or(Unsure)?;
                    let Some(taken) = self.fragment(fragment, rest)? else { return Ok(None) };
                    // A `vis` may be nothing.
                    let place = match rest.get(..taken) {
                        Some([first, .., last]) => first.at.start..last.at.end,
                        Some([one]) => one.at.clone(),
                        _ => 0..0,
                    };
                    out.push((name.clone(), Bound::One(fragment, place)));
                    at += taken;
                }
                Part::Repeat(inner, separator, op) => at += self.repeated(inner, separator.as_ref(), *op, &trees[at..], out)?,
            }
        }
        // `+` that nothing matched is told apart by its bindings: see `repeated`.
        Ok(Some(at))
    }

    fn repeated(&self, inner: &[Part], separator: Option<&Tree>, op: u8, trees: &[Tree], out: &mut Bindings) -> Result<usize, Unsure> {
        let (mut at, mut rounds) = (0, Vec::new());
        while at < trees.len() && (op != b'?' || rounds.is_empty()) {
            let mut from = at;
            if let Some(separator) = separator.filter(|_| !rounds.is_empty()) {
                if trees[at].inner.is_some() || trees[at].text(self.call) != separator.text(self.rule) {
                    break;
                }
                from += 1;
            }
            let mut bound = Vec::new();
            let Some(taken) = self.some(inner, &trees[from..], &mut bound)?.filter(|n| *n > 0) else { break };
            rounds.push(bound);
            at = from + taken;
        }
        let mut names = Vec::new();
        variables(inner, &mut names);
        for name in names {
            let of_it = rounds.iter().filter_map(|r| r.iter().find(|(n, _)| *n == name)).map(|(_, bound)| bound.clone()).collect();
            out.push((name, Bound::Many(of_it)));
        }
        if op == b'+' && rounds.is_empty() {
            // It may be another rule's.
            return Err(Unsure);
        }
        Ok(at)
    }

    /// Whether the parts match `trees` to the last.
    fn all(&self, parts: &[Part], trees: &[Tree], out: &mut Bindings) -> Result<bool, Unsure> {
        Ok(self.some(parts, trees, out)? == Some(trees.len()))
    }

    /// How many of `trees` are one `fragment`; `None` when they don't start with one.
    fn fragment(&self, fragment: Fragment, trees: &[Tree]) -> Result<Option<usize>, Unsure> {
        let Some(first) = trees.first() else { return Ok((fragment == Fragment::Vis).then_some(0)) };
        let text = first.text(self.call);
        let one = |is: bool| Ok(is.then_some(1));
        match fragment {
            Fragment::Tt => one(true),
            Fragment::Ident => one(first.is_name(self.call) && text != "_"),
            Fragment::Lifetime => one(first.kind == SyntaxKind::LIFETIME_IDENT),
            Fragment::Block => one(first.opens(self.call) == Some(b'{')),
            Fragment::Literal if text == "-" => Ok(trees.get(1).is_some_and(|t| t.kind.is_literal()).then_some(2)),
            Fragment::Literal => one(first.kind.is_literal() || matches!(text, "true" | "false")),
            Fragment::Expr if !starts_an_expression(first, text) => one(false),
            Fragment::Expr => self.shortest(trees, &["=>", ",", ";"], ("(", ")")).map(Some),
            Fragment::Stmt => self.shortest(trees, &["=>", ",", ";"], ("", ";")).map(Some),
            Fragment::Ty | Fragment::Path if first.kind.is_literal() || first.opens(self.call) == Some(b'{') => one(false),
            Fragment::Ty | Fragment::Path => {
                self.shortest(trees, &["=>", ",", ";", ":", "=", ">", ">>", "|", "{", "[", "as", "where"], ("let _: ", ";")).map(Some)
            }
            Fragment::Vis if text != "pub" => Ok(Some(0)),
            Fragment::Vis => {
                let scope = trees.get(1).filter(|t| t.opens(self.call) == Some(b'(')).and_then(|t| t.inner.as_ref()?.first());
                let scoped = scope.is_some_and(|t| matches!(t.text(self.call), "crate" | "in" | "self" | "super"));
                Ok(Some(1 + usize::from(scoped)))
            }
            // What one says of a build or a level isn't read.
            Fragment::Meta if matches!(text, "allow" | "cfg" | "cfg_attr" | "deny" | "expect" | "forbid" | "test" | "unsafe" | "warn") => {
                Err(Unsure)
            }
            Fragment::Meta if !first.is_name(self.call) => Err(Unsure),
            Fragment::Meta => self.shortest(trees, &["=>", ",", ";"], ("#[", "] let _ = 1;")).map(Some),
            Fragment::Pat => self.shortest(trees, &["=>", ",", "=", "|", "if", "in"], ("let ", " = 1;")).map(Some),
        }
    }

    /// The fewest of `trees` that are Rust between `around` and that are the last ones, or before one of `ends`: rustc asks that a
    /// rule has one of those after the fragment.
    fn shortest(&self, trees: &[Tree], ends: &[&str], around: (&str, &str)) -> Result<usize, Unsure> {
        let may_end = |n: &usize| {
            trees.get(*n).is_none_or(|t| match t.opens(self.call) {
                Some(open) => ends.iter().any(|e| e.as_bytes() == [open]),
                None => ends.contains(&t.text(self.call)),
            })
        };
        let from = trees.first().ok_or(Unsure)?.at.start;
        let whole = |n: &usize| {
            let text = trees.get(n - 1).map_or("", |last| &self.call[from..last.at.end]);
            statement(&format!("{}{text}{}", around.0, around.1), self.year).is_some()
        };
        (1..=trees.len()).filter(may_end).take(MOST_ENDS).find(whole).ok_or(Unsure)
    }
}

/// The statements of the body `text`, when they are one and there is no error in it.
fn statement(text: &str, year: u16) -> Option<ast::StmtList> {
    let list = body(text, year)?;
    let tail = list.tail_expr();
    // `(a, b)` and `()` are no expression in parentheses.
    let whole = matches!(tail, None | Some(ast::Expr::ParenExpr(_)));
    (whole && list.statements().count() + usize::from(tail.is_some()) == 1).then_some(list)
}

/// What is before the text in [`body`].
pub(super) const BEFORE: &str = "fn f() {";

/// The statements of a function's body `text`; `None` when they have an error or something is outside of them.
pub(super) fn body(text: &str, year: u16) -> Option<ast::StmtList> {
    let parse = nesting::parse(&format!("{BEFORE}{text}\n}}"), nesting::edition(year))?;
    if !parse.errors().is_empty() {
        return None;
    }
    let mut items = parse.tree().items();
    let (Some(ast::Item::Fn(f)), None) = (items.next(), items.next()) else { return None };
    f.body()?.stmt_list()
}

/// Whether an expression may start with the token `text`; `_` and `const` depend on the edition, and are taken to.
fn starts_an_expression(tree: &Tree, text: &str) -> bool {
    if tree.inner.is_some() || tree.kind.is_literal() || tree.kind == SyntaxKind::LIFETIME_IDENT {
        return true;
    }
    if tree.kind.is_punct() {
        return matches!(text, "!" | "-" | "*" | "&" | "&&" | "|" | "||" | "<" | "<<" | ".." | "..=" | "::" | "#");
    }
    !matches!(
        text,
        "as" | "else"
            | "enum"
            | "extern"
            | "fn"
            | "impl"
            | "in"
            | "let"
            | "mod"
            | "mut"
            | "pub"
            | "ref"
            | "struct"
            | "trait"
            | "type"
            | "use"
            | "where"
    )
}

/// Where a part of an expansion comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum From {
    /// The definition.
    Rule,
    /// An argument that the parser takes as one thing: an expression, a literal or a block.
    Whole,
    /// Tokens, which the parser reads as if the call were written so.
    Tokens,
    /// A name, a type, a path, a pattern or a lifetime: clippy takes no part of one for an expression of the call's.
    Other,
}

/// A part of an expansion: where it is, and the place in the text of the call or the definition.
#[derive(Clone, Debug)]
pub(super) struct Segment {
    pub(super) at: Range<usize>,
    pub(super) of: Range<usize>,
    pub(super) from: From,
}

/// What a call writes.
#[derive(Debug, Default)]
pub(super) struct Expansion {
    pub(super) text: String,
    /// In order, without a gap but for spaces.
    pub(super) segments: Vec<Segment>,
}

impl Expansion {
    fn push(&mut self, text: &str, of: Range<usize>, from: From, parenthesized: bool) -> Result<(), Unsure> {
        if text.is_empty() {
            return Ok(());
        }
        let start = self.text.len();
        if start + text.len() > LONGEST {
            return Err(Unsure);
        }
        let (open, close) = if parenthesized { ("(", ")") } else { ("", "") };
        self.text.extend([open, text, close]);
        self.segments.push(Segment { at: start..self.text.len(), of, from });
        self.text.push(' ');
        Ok(())
    }

    fn write(&mut self, parts: &[Part], bound: &Bindings, rule: &str, call: &str) -> Result<(), Unsure> {
        for part in parts {
            match part {
                Part::Token(t) => self.push(t.text(rule), t.at.clone(), From::Rule, false)?,
                Part::Group(t, inner) => {
                    let (first, last) = (t.at.start..t.at.start + 1, t.at.end - 1..t.at.end);
                    self.push(&rule[first.clone()], first, From::Rule, false)?;
                    self.write(inner, bound, rule, call)?;
                    self.push(&rule[last.clone()], last, From::Rule, false)?;
                }
                Part::Variable(name, _) => {
                    let Some((_, Bound::One(fragment, of))) = bound.iter().find(|(n, _)| n == name) else { return Err(Unsure) };
                    let text = &call[of.clone()];
                    let from = match fragment {
                        Fragment::Expr | Fragment::Literal | Fragment::Block => From::Whole,
                        Fragment::Tt | Fragment::Stmt => From::Tokens,
                        Fragment::Ident
                        | Fragment::Lifetime
                        | Fragment::Ty
                        | Fragment::Path
                        | Fragment::Pat
                        | Fragment::Meta
                        | Fragment::Vis => From::Other,
                    };
                    self.push(text, of.clone(), from, *fragment == Fragment::Expr || text.starts_with('-') && from == From::Whole)?;
                }
                Part::Repeat(inner, separator, _) => {
                    let mut names = Vec::new();
                    variables(inner, &mut names);
                    let rounds: Vec<usize> = bound
                        .iter()
                        .filter(|(n, _)| names.contains(n))
                        .filter_map(|(_, b)| if let Bound::Many(all) = b { Some(all.len()) } else { None })
                        .collect();
                    let &count = rounds.first().ok_or(Unsure)?;
                    if rounds.iter().any(|n| *n != count) {
                        return Err(Unsure);
                    }
                    for round in 0..count {
                        if let Some(separator) = separator.as_ref().filter(|_| round > 0) {
                            self.push(separator.text(rule), separator.at.clone(), From::Rule, false)?;
                        }
                        let here = bound.iter().filter(|(n, _)| names.contains(n)).map(|(n, b)| match b {
                            Bound::Many(all) => (n.clone(), all[round].clone()),
                            one @ Bound::One(..) => (n.clone(), one.clone()),
                        });
                        self.write(inner, &here.collect(), rule, call)?;
                    }
                }
            }
        }
        Ok(())
    }
}

/// A definition's text and what is between its delimiters.
pub(super) struct Definition<'t> {
    pub(super) text: &'t str,
    pub(super) trees: Vec<Tree>,
}

impl<'t> Definition<'t> {
    pub(super) fn new(group: &SyntaxNode, text: &'t str) -> Definition<'t> {
        Definition { text, trees: joined(trees(group), text) }
    }

    /// What a call with the arguments `given`, in the text `call`, writes in the edition `year`.
    pub(super) fn expand(&self, given: &[Tree], call: &str, year: u16) -> Result<Expansion, Unsure> {
        let matcher = Matcher { rule: self.text, call, year };
        for rule in rules(&self.trees, self.text)? {
            let inner = |t: &Tree, matcher| parts(t.inner.as_deref().unwrap_or_default(), self.text, matcher);
            let mut bound = Bindings::new();
            if matcher.all(&inner(rule.matches, true)?, given, &mut bound)? {
                let mut out = Expansion::default();
                out.write(&inner(rule.writes, false)?, &bound, self.text, call)?;
                return Ok(out);
            }
        }
        Err(Unsure)
    }
}

/// The arguments of a macro of std's, by their places: expressions with a `,` between them, or one and then a pattern.
pub(super) fn expressions(group: &SyntaxNode, text: &str, year: u16, pattern: bool) -> Result<Vec<Range<usize>>, Unsure> {
    let given = arguments(group, text)?;
    let matcher = Matcher { rule: "", call: text, year };
    let (mut out, mut rest) = (Vec::new(), given.as_slice());
    while !rest.is_empty() {
        let taken = matcher.shortest(rest, &[","], ("(", ")"))?;
        out.push(rest[0].at.start..rest[taken - 1].at.end);
        rest = rest.get(taken + 1..).unwrap_or_default();
        if pattern {
            // A guard after the pattern is an expression too.
            let guarded = rest.iter().any(|t| t.text(text) == "if");
            return if guarded { Err(Unsure) } else { Ok(out) };
        }
    }
    Ok(out)
}
