//! An attribute read as rustc's parser reads it: a path, and nothing, `= literal` or a list of the same, each with
//! where it is. The text of every attribute comes from [`attr_walk`], the one function that leaves out comments and
//! the text of a reason.

use crate::modtree::attr_walk;
use crate::work::step;
use ra_ap_syntax::ast;
use ra_ap_syntax::{SyntaxToken, TextRange};

/// One token of an attribute.
#[derive(Clone, Debug)]
struct Piece {
    text: String,
    range: TextRange,
}

/// A literal in an attribute, as it is written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::syntax) struct Lit {
    pub(in crate::syntax) text: String,
    pub(in crate::syntax) range: TextRange,
}

impl Lit {
    /// What a string literal says, `None` for any other literal.
    pub(in crate::syntax) fn string(&self) -> Option<String> {
        let text = self.text.as_str();
        if let Some(rest) = text.strip_prefix('r') {
            let hashes = rest.bytes().take_while(|&b| b == b'#').count();
            let inner = rest[hashes..].strip_prefix('"')?.strip_suffix(&rest[..hashes])?.strip_suffix('"')?;
            return Some(inner.to_string());
        }
        unescape(text.strip_prefix('"')?.strip_suffix('"')?)
    }
}

/// A string literal's text with its escapes made characters.
fn unescape(text: &str) -> Option<String> {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next()? {
            'n' => out.push('\n'),
            'r' => out.push('\r'),
            't' => out.push('\t'),
            '0' => out.push('\0'),
            '\\' => out.push('\\'),
            '\'' => out.push('\''),
            '"' => out.push('"'),
            'x' => {
                let hex: String = chars.by_ref().take(2).collect();
                out.push(char::from(u8::from_str_radix(&hex, 16).ok()?));
            }
            'u' => {
                if chars.next()? != '{' {
                    return None;
                }
                let hex: String = chars.by_ref().take_while(|&c| c != '}').filter(|&c| c != '_').collect();
                out.push(char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?);
            }
            '\n' => while chars.next_if(|c| c.is_whitespace()).is_some() {},
            '\r' => {
                chars.next_if_eq(&'\n')?;
                while chars.next_if(|c| c.is_whitespace()).is_some() {}
            }
            _ => return None,
        }
    }
    Some(out)
}

/// What follows a path.
#[derive(Clone, Debug)]
pub(in crate::syntax) enum Args {
    /// `name`
    Word,
    /// `name = literal`
    Value(Lit),
    /// `name(a, b)`
    List(Vec<Inner>),
}

/// An item of a list: a meta item or a literal.
#[derive(Clone, Debug)]
pub(in crate::syntax) enum Inner {
    Meta(Meta),
    Lit(Lit),
}

impl Inner {
    pub(in crate::syntax) fn meta(&self) -> Option<&Meta> {
        match self {
            Inner::Meta(meta) => Some(meta),
            Inner::Lit(_) => None,
        }
    }
}

/// A meta item: `cfg`, `feature = "x"`, `allow(a, b)`.
#[derive(Clone, Debug)]
pub(in crate::syntax) struct Meta {
    /// The segments of its path, without `r#`; a leading `::` is a segment of its own, called `{{root}}`.
    pub(in crate::syntax) path: Vec<String>,
    pub(in crate::syntax) range: TextRange,
    pub(in crate::syntax) args: Args,
}

impl Meta {
    /// Its name when its path is one segment.
    pub(in crate::syntax) fn ident(&self) -> Option<&str> {
        match self.path.as_slice() {
            [name] => Some(name),
            _ => None,
        }
    }

    pub(in crate::syntax) fn has_name(&self, name: &str) -> bool {
        self.ident() == Some(name)
    }

    /// The items of `name(..)`.
    pub(in crate::syntax) fn list(&self) -> Option<&[Inner]> {
        match &self.args {
            Args::List(items) => Some(items),
            _ => None,
        }
    }

    /// The string of `name = "value"`.
    pub(in crate::syntax) fn value_str(&self) -> Option<String> {
        match &self.args {
            Args::Value(lit) => lit.string(),
            _ => None,
        }
    }

    pub(in crate::syntax) fn is_word(&self) -> bool {
        matches!(self.args, Args::Word)
    }
}

/// An attribute: where it is and what it says.
#[derive(Clone, Debug)]
pub(in crate::syntax) struct Attr {
    pub(in crate::syntax) inner: bool,
    /// From the `#` to the `]`.
    pub(in crate::syntax) range: TextRange,
    /// `None` when rustc's parser wouldn't give one: `doc = include_str!("a")`, `a = 1 + 2`.
    pub(in crate::syntax) meta: Option<Meta>,
}

impl Attr {
    pub(in crate::syntax) fn of(attr: &ast::Attr) -> Attr {
        let mut pieces = Vec::new();
        let _ = attr_walk(attr, |kept, range| pieces.push(Piece { text: kept.to_string(), range }));
        step(pieces.len());
        let inner = pieces.get(1).is_some_and(|p| p.text == "!");
        let range = attr_range(&pieces);
        // `#`, `!` and `[` before it, `]` after.
        let from = if inner { 3 } else { 2 };
        let body = pieces.get(from..pieces.len().saturating_sub(1)).unwrap_or_default();
        Attr { inner, range, meta: parse(body) }
    }
}

/// The meta items that `tokens` have, those of a macro's arguments: one, and perhaps a comma after it.
pub(in crate::syntax) fn of_tokens(tokens: impl Iterator<Item = SyntaxToken>) -> Option<Meta> {
    let kept = tokens.filter(|t| !t.kind().is_trivia());
    let mut pieces: Vec<Piece> = kept.map(|t| Piece { text: t.text().to_string(), range: t.text_range() }).collect();
    step(pieces.len());
    pieces.pop_if(|last| last.text == ",");
    whole(&pieces)
}

fn attr_range(pieces: &[Piece]) -> TextRange {
    match (pieces.first(), pieces.last()) {
        (Some(first), Some(last)) => first.range.cover(last.range),
        _ => TextRange::default(),
    }
}

/// The whole of `pieces` as one meta item. rustc takes `unsafe(a)` as the attribute `a`.
fn parse(pieces: &[Piece]) -> Option<Meta> {
    if let [first, open, body @ .., close] = pieces
        && first.text == "unsafe"
        && open.text == "("
        && close.text == ")"
        && let Some(meta) = whole(body)
    {
        return Some(meta);
    }
    whole(pieces)
}

fn whole(pieces: &[Piece]) -> Option<Meta> {
    let mut parser = Parser { pieces, at: 0 };
    let meta = parser.meta()?;
    (parser.at == pieces.len()).then_some(meta)
}

/// It recurses for each level, of which rustc takes any number: [`crate::nesting`] refuses a file with too many.
struct Parser<'p> {
    pieces: &'p [Piece],
    at: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<&Piece> {
        self.pieces.get(self.at)
    }

    fn eat(&mut self, text: &str) -> Option<&Piece> {
        let piece = self.pieces.get(self.at).filter(|p| p.text == text)?;
        self.at += 1;
        Some(piece)
    }

    /// `::`, which is one token in a path and two colons in a token tree.
    fn path_separator(&mut self) -> bool {
        let is_colon = |at: usize| self.pieces.get(at).is_some_and(|p| p.text == ":");
        let width = if self.eat("::").is_some() {
            return true;
        } else if is_colon(self.at) && is_colon(self.at + 1) {
            2
        } else {
            0
        };
        self.at += width;
        width > 0
    }

    fn ident(&mut self) -> Option<String> {
        let text = self.peek().filter(|p| is_ident(&p.text))?.text.clone();
        self.at += 1;
        Some(text.strip_prefix("r#").unwrap_or(&text).to_string())
    }

    fn literal(&mut self) -> Option<Lit> {
        let first = self.peek()?;
        let sign = first.text == "-";
        let at = self.at + usize::from(sign);
        let piece = self.pieces.get(at).filter(|p| is_literal(&p.text) && (!sign || p.text.starts_with(|c: char| c.is_ascii_digit())))?;
        let range = first.range.cover(piece.range);
        let text = if sign { format!("-{}", piece.text) } else { piece.text.clone() };
        self.at = at + 1;
        Some(Lit { text, range })
    }

    fn meta(&mut self) -> Option<Meta> {
        let start = self.peek()?.range;
        let mut path = Vec::new();
        if self.path_separator() {
            path.push("{{root}}".to_string());
        }
        path.push(self.ident()?);
        while self.path_separator() {
            path.push(self.ident()?);
        }
        let mut end = self.pieces[self.at - 1].range;
        let args = if self.eat("=").is_some() {
            let lit = self.literal()?;
            end = lit.range;
            Args::Value(lit)
        } else if self.eat("(").is_some() {
            let mut items = Vec::new();
            while self.peek()?.text != ")" {
                items.push(self.inner()?);
                if self.eat(",").is_none() {
                    break;
                }
            }
            end = self.eat(")")?.range;
            Args::List(items)
        } else {
            Args::Word
        };
        Some(Meta { path, range: start.cover(end), args })
    }

    fn inner(&mut self) -> Option<Inner> {
        let before = self.at;
        if let Some(lit) = self.literal() {
            return Some(Inner::Lit(lit));
        }
        self.at = before;
        self.meta().map(Inner::Meta)
    }
}

fn is_ident(text: &str) -> bool {
    let word = text.strip_prefix("r#").unwrap_or(text);
    word.starts_with(|c: char| c.is_alphabetic() || c == '_') && !matches!(text, "true" | "false")
}

fn is_literal(text: &str) -> bool {
    matches!(text, "true" | "false")
        || text.starts_with(|c: char| c.is_ascii_digit() || matches!(c, '"' | '\''))
        || is_prefixed_string(text)
}

/// `r"a"`, `r#"a"#`, `b"a"`, `br"a"`, `c"a"`, `b'a'`, and not `r#a`, which is a name.
fn is_prefixed_string(text: &str) -> bool {
    if text.strip_prefix("r#").is_some_and(|rest| !rest.starts_with(['"', '#'])) {
        return false;
    }
    let rest = text.trim_start_matches(['b', 'c', 'r']);
    rest.len() < text.len() && text.len() - rest.len() <= 2 && rest.starts_with(['"', '#', '\''])
}

#[cfg(test)]
mod tests {
    use super::*;
    use ra_ap_syntax::{AstNode, Edition, SourceFile, TextSize};

    fn attr(text: &str) -> Attr {
        let file = SourceFile::parse(text, Edition::Edition2024).tree();
        Attr::of(&file.syntax().descendants().find_map(ast::Attr::cast).expect("an attribute"))
    }

    #[test]
    fn what_a_parser_would_read() {
        let a = attr("#[cfg_attr( unix , allow(a::b, reason = \"x\"), r#\"y\"#)]");
        let meta = a.meta.expect("a meta item");
        assert!(meta.has_name("cfg_attr"));
        let items = meta.list().expect("a list");
        assert_eq!(items.len(), 3);
        assert!(matches!(&items[2], Inner::Lit(lit) if lit.range.start() == TextSize::from(46)));
        assert!(attr("#![a]").inner);
        assert!(attr("#[a = 1 + 2]").meta.is_none());
        assert!(attr("#[doc = include_str!(\"a\")]").meta.is_none());
        assert!(attr("#[a(b,)]").meta.is_some());
        assert_eq!(attr("#[unsafe(no_mangle)]").meta.expect("unwrapped").path, ["no_mangle"]);
        assert_eq!(attr("#[must_use = \"a\\u{62}\\x63\"]").meta.expect("a value").value_str().as_deref(), Some("abc"));
        let raw = attr("#[a(r#all(), r#b = 1, r#\"c\"#, r##\"d\"##)]").meta.expect("a list");
        let names: Vec<_> = raw.list().expect("a list").iter().map(|item| item.meta().and_then(Meta::ident)).collect();
        assert_eq!(names, [Some("all"), Some("b"), None, None]);
        assert_eq!(attr("#[a(-1, true)]").meta.expect("a list").list().map(<[_]>::len), Some(2));
    }

    /// What a string literal says, in each form it can be written.
    #[test]
    fn one_rule_for_every_string_form() {
        let value = |lit: &str| attr(&format!("#[a = {lit}]")).meta.and_then(|m| m.value_str());
        assert_eq!(value("\"a\\\"b\"").as_deref(), Some("a\"b"));
        assert_eq!(value("\"a\\\n   b\"").as_deref(), Some("ab"));
        assert_eq!(value("r\"a\\b\"").as_deref(), Some("a\\b"));
        assert_eq!(value("r#\"a\"b\"#").as_deref(), Some("a\"b"));
        assert_eq!(value("r##\"a\"#b\"##").as_deref(), Some("a\"#b"));
        assert_eq!(value("r#\"\"#").as_deref(), Some(""));
        assert_eq!(value("br#\"a\"#"), None);
        assert_eq!(value("b\"a\""), None);
        assert_eq!(value("c\"a\""), None);
    }
}
