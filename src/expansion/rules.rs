//! The rules of a `macro_rules!`: which one a call matches, and what it writes, with the place that each part comes from.

use crate::nesting;
use ra_ap_syntax::ast::{self, HasModuleItem};
use ra_ap_syntax::{Edition, NodeOrToken, SyntaxKind, SyntaxNode, TextSize};
use std::ops::Range;
use std::sync::{Arc, OnceLock};

/// The most bytes that a call may expand to, and the most tokens it may be given: one past them isn't looked into.
const LONGEST: usize = 1 << 16;
/// The same where all of a file's calls have a bound ([`super::MOST_WRITTEN`]).
const LONGEST_WIDE: usize = super::MOST_WRITTEN;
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
pub(crate) struct Unsure;

/// A token, or a group with what is in it, by its place in its text.
#[derive(Clone, Debug)]
pub(crate) struct Tree {
    pub(crate) at: Range<usize>,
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

/// What is between the delimiters of `group`, a `TOKEN_TREE`. The places are from the start of the file of `group`. `None` when more than `left`
/// nodes and tokens are in it, which this counts down.
fn trees(group: &SyntaxNode, left: &mut usize) -> Option<Vec<Tree>> {
    let mut out: Vec<Tree> = Vec::new();
    let mut children = group.children_with_tokens();
    *left = left.checked_sub(usize::from(children.next().is_some()))?;
    let mut next = children.next();
    while let Some(child) = next {
        *left = left.checked_sub(1)?;
        next = children.next();
        if next.is_none() {
            break;
        }
        let (kind, range) = (child.kind(), child.text_range());
        let at = usize::from(range.start())..usize::from(range.end());
        match child {
            NodeOrToken::Node(node) => out.push(Tree { at, kind, inner: Some(trees(&node, left)?) }),
            NodeOrToken::Token(token) if token.kind().is_trivia() => {}
            NodeOrToken::Token(_) => out.push(Tree { at, kind, inner: None }),
        }
    }
    Some(out)
}

/// `trees` with the punctuation that rustc joins as one token.
fn joined(trees: Vec<Tree>, text: &str) -> Vec<Tree> {
    let mut out: Vec<Tree> = Vec::new();
    let mut rest = trees.into_iter().peekable();
    while let Some(mut tree) = rest.next() {
        if let Some(inner) = tree.inner.take() {
            tree.inner = Some(joined(inner, text));
        } else if tree.kind.is_punct()
            && let Some(whole) = JOINED.iter().find(|j| text[tree.at.start..].starts_with(**j))
        {
            let end = tree.at.start + whole.len();
            while rest.next_if(|next| next.inner.is_none() && next.at.end <= end).is_some() {}
            tree.at.end = end;
        }
        out.push(tree);
    }
    out
}

/// [`trees`], joined, for a call's arguments; `None` when there are too many.
pub(crate) fn arguments(group: &SyntaxNode, text: &str) -> Result<Vec<Tree>, Unsure> {
    // The group is one of them.
    let trees = trees(group, &mut (MOST_TOKENS - 1)).ok_or(Unsure)?;
    Ok(joined(trees, text))
}

/// The edition whose keywords are looked for: the one that has the most.
pub(super) const KEYWORDS: Edition = Edition::Edition2024;

/// Whether `token` is the name of a type of numbers.
pub(super) fn is_number_type(token: &str) -> bool {
    let size = token.strip_prefix(['i', 'u', 'f']);
    size.is_some_and(|size| matches!(size, "8" | "16" | "32" | "64" | "128" | "size")) && token != "f8" && token != "fsize"
}

/// Words that a lint may have something to say of where a call gives them, beside the keywords: names that aren't to be used.
pub(super) const TELLING: [&str; 3] = ["baz", "foo", "quux"];

/// `text`, which a macro is given, with one sign for every type of integers; `None` when a lint may find something in it. A macro that
/// is given two texts that are the same then writes the same but for those, unless a rule asks for one of them
/// ([`Definition::tells_number_types`]), and no lint that looks there
/// ([`crate::Lint::within`]) tells one of them from another: what one of the two writes is enough. Types of floats stay as they are, as
/// `lossy_float_literal` is about how much one holds.
pub(crate) fn but_for_number_types(text: &str) -> Option<String> {
    let mut out = String::new();
    let mut rest = text;
    let mut any = false;
    while let Some(first) = rest.chars().next() {
        let end = rest.find(|c: char| !c.is_alphanumeric() && c != '_').unwrap_or(rest.len());
        if end == 0 {
            if !(first.is_whitespace() || matches!(first, ',' | ':' | ';' | '.' | '(' | ')' | '<' | '>' | '=' | '@')) {
                return None;
            }
            out.push(first);
            rest = &rest[first.len_utf8()..];
            continue;
        }
        let word = &rest[..end];
        let is_plain =
            word.len() > 1 && first.is_alphabetic() && !TELLING.contains(&word) && SyntaxKind::from_keyword(word, KEYWORDS).is_none();
        if is_number_type(word) {
            any = true;
            out.push_str(if first == 'f' { word } else { "#" });
        } else if is_plain || matches!(word, "0" | "1") {
            out.push_str(word);
        } else {
            return None;
        }
        rest = &rest[end..];
    }
    any.then_some(out)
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
    /// One without a `|` outside of parentheses, which `pat` was before edition 2021.
    PatParam,
    Block,
    Stmt,
    Meta,
    Vis,
    Item,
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
        "pat" => Fragment::Pat,
        "pat_param" => Fragment::PatParam,
        "block" => Fragment::Block,
        "stmt" => Fragment::Stmt,
        "meta" => Fragment::Meta,
        "vis" => Fragment::Vis,
        "item" => Fragment::Item,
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

/// A rule: what it matches and what it writes, each read once and only when a call comes to it.
struct Rule {
    matches: Tree,
    writes: Tree,
    matcher: OnceLock<Result<Vec<Part>, Unsure>>,
    writer: OnceLock<Result<Vec<Part>, Unsure>>,
}

impl Rule {
    fn matcher(&self, text: &str) -> Result<&[Part], Unsure> {
        let read = || parts(self.matches.inner.as_deref().unwrap_or_default(), text, true);
        self.matcher.get_or_init(read).as_deref().map_err(|unsure| *unsure)
    }

    fn writer(&self, text: &str) -> Result<&[Part], Unsure> {
        let read = || parts(self.writes.inner.as_deref().unwrap_or_default(), text, false);
        self.writer.get_or_init(read).as_deref().map_err(|unsure| *unsure)
    }
}

/// The rules of a definition, from what is between its delimiters.
fn rules(definition: &[Tree], text: &str) -> Result<Vec<Rule>, Unsure> {
    let mut out = Vec::new();
    for rule in definition.split(|t| t.inner.is_none() && t.text(text) == ";").filter(|r| !r.is_empty()) {
        let [matches, arrow, writes] = rule else { return Err(Unsure) };
        if matches.inner.is_none() || writes.inner.is_none() || arrow.text(text) != "=>" {
            return Err(Unsure);
        }
        out.push(Rule { matches: matches.clone(), writes: writes.clone(), matcher: OnceLock::new(), writer: OnceLock::new() });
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

/// The variable of a `#[$name:meta]` that `parts` start with, which a doc comment is one of too.
fn doc_slot<'p>(parts: &'p [Part], text: &str) -> Option<&'p str> {
    let [Part::Token(pound), Part::Group(group, inner), ..] = parts else { return None };
    let [Part::Variable(name, fragment)] = inner.as_slice() else { return None };
    let may = pound.text(text) == "#" && group.opens(text) == Some(b'[') && matches!(fragment, None | Some(Fragment::Meta));
    may.then_some(name)
}

fn is_doc(kind: SyntaxKind) -> bool {
    matches!(kind, SyntaxKind::INNER_DOC_COMMENT | SyntaxKind::OUTER_DOC_COMMENT)
}

struct Matcher<'t> {
    /// The text of the definition, and that of the call.
    rule: &'t str,
    call: &'t str,
    year: u16,
    /// Whether an `item`, and an attribute that says something of a build or a level, may be a fragment.
    wide: bool,
}

impl Matcher<'_> {
    /// How many of `trees` the parts match, from the first; `None` when they don't. rustc refuses a call that more than one way
    /// matches, so the first one is the way.
    fn some(&self, parts: &[Part], trees: &[Tree], out: &mut Bindings) -> Result<Option<usize>, Unsure> {
        let mut at = 0;
        let mut places = 0..parts.len();
        while let Some(i) = places.next() {
            let part = &parts[i];
            if let Some(tree) = trees.get(at).filter(|t| is_doc(t.kind)) {
                if let Some(name) = doc_slot(&parts[i..], self.rule) {
                    out.push((name.to_string(), Bound::One(Fragment::Meta, tree.at.clone())));
                    at += 1;
                    places.next();
                    continue;
                }
                // It is the tokens of a `#[doc = ".."]`, which aren't written here.
                if matches!(part, Part::Token(t) if matches!(t.text(self.rule), "#" | "!") || is_doc(t.kind)) {
                    return Err(Unsure);
                }
            }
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
                Part::Repeat(inner, separator, op) => {
                    let Some(taken) = self.repeated(inner, separator.as_ref(), *op, &trees[at..], out)? else { return Ok(None) };
                    at += taken;
                }
            }
        }
        Ok(Some(at))
    }

    fn repeated(
        &self,
        inner: &[Part],
        separator: Option<&Tree>,
        op: u8,
        trees: &[Tree],
        out: &mut Bindings,
    ) -> Result<Option<usize>, Unsure> {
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
        // One that a `+` needs isn't there: the call is another rule's.
        Ok((op != b'+' || !rounds.is_empty()).then_some(at))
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
            Fragment::Item if !self.wide => Err(Unsure),
            Fragment::Item => self.item(trees),
            Fragment::Meta
                if !self.wide
                    && matches!(text, "allow" | "cfg" | "cfg_attr" | "deny" | "expect" | "forbid" | "test" | "unsafe" | "warn") =>
            {
                Err(Unsure)
            }
            Fragment::Meta if !first.is_name(self.call) => Err(Unsure),
            Fragment::Meta => self.shortest(trees, &["=>", ",", ";"], ("#[", "] let _ = 1;")).map(Some),
            Fragment::Pat if self.year >= 2021 => {
                self.shortest(trees, &["=>", ",", "=", "if", "in"], ("let _ = match 1 { ", " => 1 };")).map(Some)
            }
            Fragment::Pat | Fragment::PatParam => self.shortest(trees, &["=>", ",", "=", "|", "if", "in"], ("let ", " = 1;")).map(Some),
        }
    }

    /// How many of `trees` are one item, which ends in a `;` or a `}`; `None` when they don't start with one.
    fn item(&self, trees: &[Tree]) -> Result<Option<usize>, Unsure> {
        let first = trees.first().ok_or(Unsure)?;
        if first.kind.is_literal() || first.inner.is_some() {
            return Ok(None);
        }
        let ends = |n: &usize| trees[n - 1].opens(self.call) == Some(b'{') || trees[n - 1].text(self.call) == ";";
        let is_one = |n: &usize| {
            let text = &self.call[first.at.start..trees[n - 1].at.end];
            let list = statement(text, self.year);
            list.is_some_and(|l| matches!(l.statements().next(), Some(ast::Stmt::Item(_)))) || is_a_call(text, self.year)
        };
        (1..=trees.len()).filter(ends).take(MOST_ENDS).find(is_one).map(Some).ok_or(Unsure)
    }

    /// The fewest of `trees` that are Rust between `around` and that are the last ones, or before one of `ends`: rustc asks that a
    /// rule has one of those after the fragment.
    fn shortest(&self, trees: &[Tree], ends: &[&str], around: (&str, &str)) -> Result<usize, Unsure> {
        // Of `$($t:ty)*`, one is after another: a type doesn't go on with a name.
        let is_type = around.0 == "let _: " && self.wide && self.year >= 2018;
        let may_end = |n: &usize| {
            trees.get(*n).is_none_or(|t| match t.opens(self.call) {
                Some(open) => ends.iter().any(|e| e.as_bytes() == [open]),
                None => ends.contains(&t.text(self.call)) || is_type && t.is_name(self.call),
            })
        };
        let from = trees.first().ok_or(Unsure)?.at.start;
        let whole = |n: &usize| {
            // A name is all of these, but for a keyword.
            if *n == 1 && trees[0].kind == SyntaxKind::IDENT && around == ("(", ")") {
                return true;
            }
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

/// Whether `text` is one item that is a macro's call, which among statements is an expression.
fn is_a_call(text: &str, year: u16) -> bool {
    if !text.contains('!') {
        return false;
    }
    let Some(parse) = nesting::parse(text, nesting::edition(year)).filter(|p| p.errors().is_empty()) else { return false };
    let mut items = parse.tree().items();
    matches!((items.next(), items.next()), (Some(ast::Item::MacroCall(_)), None))
}

/// What is before the text in [`body`].
pub(crate) const BEFORE: &str = "fn f() {";

/// The statements of a function's body `text`; `None` when they have an error or something is outside of them.
pub(crate) fn body(text: &str, year: u16) -> Option<ast::StmtList> {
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
pub(crate) enum From {
    /// The definition.
    Rule,
    /// An argument that the parser takes as one thing: an expression or a literal.
    Whole,
    /// A block that the parser takes as one thing.
    Block,
    /// Tokens, which the parser reads as if the call were written so.
    Tokens,
    /// A name, a type, a path, a pattern or a lifetime: clippy takes no part of one for an expression of the call's.
    Other,
}

/// A part of an expansion: where it is, and the place in the text of the call or the definition.
#[derive(Clone, Debug)]
pub(crate) struct Segment {
    pub(crate) at: Range<usize>,
    pub(crate) of: Range<usize>,
    pub(crate) from: From,
}

/// What a call writes.
#[derive(Debug, Default)]
pub(crate) struct Expansion {
    pub(crate) text: String,
    /// In order, without a gap but for spaces.
    pub(crate) segments: Vec<Segment>,
    /// Where a `$vis` is put that the call gave nothing for.
    pub(crate) unseen: Vec<usize>,
    /// Where a `$t:tt` of one token is put, but for one that is all of a `$($t)*`: rustc has only the first such use of a token where the call has it.
    pub(crate) single: Vec<usize>,
    /// Whether what is written is all of a `$( .. )*`.
    is_bare: bool,
    /// See [`Matcher::wide`]. A number or a name has no parentheses around it then: the length of an array may be one.
    wide: bool,
    /// Whether one round is written for all that differ only in types of numbers.
    alike: bool,
}

/// Whether `text` is a name, a number or a field of a name.
fn is_atom(text: &str) -> bool {
    text.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '.')) && !text.contains("..")
}

impl Expansion {
    fn push(&mut self, text: &str, of: Range<usize>, from: From, parenthesized: bool) -> Result<(), Unsure> {
        if text.is_empty() {
            return Ok(());
        }
        let start = self.text.len();
        if start + text.len() > if self.wide { LONGEST_WIDE } else { LONGEST } {
            return Err(Unsure);
        }
        let (open, close) = if parenthesized { ("(", ")") } else { ("", "") };
        self.text.extend([open, text, close]);
        let ends_a_line = text.starts_with("//");
        self.segments.push(Segment { at: start..self.text.len(), of, from });
        self.text.push(if ends_a_line { '\n' } else { ' ' });
        Ok(())
    }

    fn write(&mut self, parts: &[Part], bound: &Bindings, rule: &str, call: &str) -> Result<(), Unsure> {
        let mut places = 0..parts.len();
        while let Some(i) = places.next() {
            let part = &parts[i];
            if let Some(name) = doc_slot(&parts[i..], rule)
                && let Some((_, Bound::One(Fragment::Meta, of))) = bound.iter().find(|(n, _)| n == name)
                && call[of.clone()].starts_with('/')
            {
                self.push(&call[of.clone()], of.clone(), From::Other, false)?;
                places.next();
                continue;
            }
            match part {
                Part::Token(t) => self.push(t.text(rule), t.at.clone(), From::Rule, false)?,
                Part::Group(t, inner) => {
                    let (first, last) = (t.at.start..t.at.start + 1, t.at.end - 1..t.at.end);
                    self.push(&rule[first.clone()], first, From::Rule, false)?;
                    let around = std::mem::take(&mut self.is_bare);
                    self.write(inner, bound, rule, call)?;
                    self.is_bare = around;
                    self.push(&rule[last.clone()], last, From::Rule, false)?;
                }
                Part::Variable(name, _) => {
                    let Some((_, Bound::One(fragment, of))) = bound.iter().find(|(n, _)| n == name) else { return Err(Unsure) };
                    let text = &call[of.clone()];
                    if text.is_empty() {
                        self.unseen.push(self.text.len());
                    }
                    let from = match fragment {
                        Fragment::Expr | Fragment::Literal => From::Whole,
                        Fragment::Block => From::Block,
                        Fragment::Tt | Fragment::Stmt | Fragment::Item => From::Tokens,
                        Fragment::Ident
                        | Fragment::Lifetime
                        | Fragment::Ty
                        | Fragment::Path
                        | Fragment::Pat
                        | Fragment::PatParam
                        | Fragment::Meta
                        | Fragment::Vis => From::Other,
                    };
                    if *fragment == Fragment::Tt && !self.is_bare && !text.starts_with(['(', '[', '{']) {
                        self.single.push(self.text.len());
                    }
                    self.push(
                        text,
                        of.clone(),
                        from,
                        *fragment == Fragment::Expr && !(self.wide && is_atom(text)) || text.starts_with('-') && from == From::Whole,
                    )?;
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
                    // One round for all that have other types of numbers, in the reading that is for lints, where each is a whole item or
                    // statement: of `$($t)*` each may be one token.
                    let is_whole = separator.is_none()
                        && match inner.last() {
                            Some(Part::Group(group, _)) => inner.len() > 1 && group.opens(rule) == Some(b'{'),
                            Some(Part::Token(token)) => token.text(rule) == ";",
                            _ => false,
                        };
                    let key = |b: &Bound| if let Bound::One(_, at) = b { but_for_number_types(&call[at.clone()]) } else { None };
                    let mut seen: Vec<Vec<String>> = Vec::new();
                    for round in 0..count {
                        let all = bound.iter().filter(|(n, _)| self.alike && is_whole && names.contains(n));
                        let given = all.filter_map(|(_, b)| if let Bound::Many(all) = b { all.get(round) } else { None });
                        if let Some(keys) = given.map(key).collect::<Option<Vec<String>>>().filter(|keys| !keys.is_empty()) {
                            if seen.contains(&keys) {
                                continue;
                            }
                            seen.push(keys);
                        }
                        if let Some(separator) = separator.as_ref().filter(|_| round > 0) {
                            self.push(separator.text(rule), separator.at.clone(), From::Rule, false)?;
                        }
                        let here = bound.iter().filter(|(n, _)| names.contains(n)).map(|(n, b)| match b {
                            Bound::Many(all) => (n.clone(), all[round].clone()),
                            one @ Bound::One(..) => (n.clone(), one.clone()),
                        });
                        let around = std::mem::replace(&mut self.is_bare, separator.is_none() && inner.len() == 1);
                        self.write(inner, &here.collect(), rule, call)?;
                        self.is_bare = around;
                    }
                }
            }
        }
        Ok(())
    }
}

/// What is between the delimiters of a definition, by its places in the text.
pub(crate) struct Body {
    trees: Vec<Tree>,
    at: TextSize,
    rules: OnceLock<Result<Vec<Rule>, Unsure>>,
}

impl Body {
    pub(crate) fn new(group: &SyntaxNode, text: &str) -> Body {
        let trees = trees(group, &mut usize::MAX.clone()).unwrap_or_default();
        Body { trees: joined(trees, text), at: group.text_range().start(), rules: OnceLock::new() }
    }
}

/// A definition's text and what is between its delimiters, which the files that call a library's macro have together.
pub(crate) struct Definition<'t> {
    pub(crate) text: &'t str,
    pub(crate) body: Arc<Body>,
}

impl<'t> Definition<'t> {
    pub(crate) fn new(group: &SyntaxNode, text: &'t str) -> Definition<'t> {
        Definition { text, body: Arc::new(Body::new(group, text)) }
    }

    /// Where it is, which tells it from the file's others.
    pub(crate) fn at(&self) -> TextSize {
        self.body.at
    }

    /// Whether a rule asks for a type of numbers by its name: calls that differ only in those may be of different rules then.
    pub(crate) fn tells_number_types(&self) -> bool {
        fn has_one(tree: &Tree, text: &str) -> bool {
            tree.inner.as_ref().map_or_else(|| is_number_type(tree.text(text)), |inner| inner.iter().any(|t| has_one(t, text)))
        }
        self.rules().is_ok_and(|rules| rules.iter().any(|rule| has_one(&rule.matches, self.text)))
    }

    fn rules(&self) -> Result<&[Rule], Unsure> {
        self.body.rules.get_or_init(|| rules(&self.body.trees, self.text)).as_deref().map_err(|unsure| *unsure)
    }

    /// What a call with the arguments `given`, in the text `call`, writes in the edition `year`. With `alike`, rounds that differ only in
    /// types of numbers are written once.
    pub(crate) fn expand(&self, given: &[Tree], call: &str, year: u16, wide: bool, alike: bool) -> Result<Expansion, Unsure> {
        let matcher = Matcher { rule: self.text, call, year, wide };
        for rule in self.rules()? {
            let mut bound = Bindings::new();
            if matcher.all(rule.matcher(self.text)?, given, &mut bound)? {
                let mut out = Expansion { wide, alike, ..Expansion::default() };
                out.write(rule.writer(self.text)?, &bound, self.text, call)?;
                return Ok(out);
            }
        }
        Err(Unsure)
    }
}

/// The arguments of a macro of std's, by their places: expressions with a `,` between them, or one and then a pattern.
pub(crate) fn expressions(group: &SyntaxNode, text: &str, year: u16, pattern: bool) -> Result<Vec<Range<usize>>, Unsure> {
    let given = arguments(group, text)?;
    let matcher = Matcher { rule: "", call: text, year, wide: false };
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
