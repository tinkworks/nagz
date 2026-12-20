//! The links in a doc comment's Markdown, and which of them are intra-doc links, as rustdoc 1.100.1 decides it
//! (`html/markdown.rs`'s `markdown_links` and `passes/collect_intra_doc_links.rs`'s `preprocess_link`).

use pulldown_cmark::{BrokenLink, CowStr, Event, LinkType, Options, Parser, Tag};
use std::collections::BTreeMap;
use std::ops::Range;

/// A link in Markdown.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Link {
    pub(super) kind: LinkType,
    /// What it points at: the text itself for a reference that is defined nowhere (`[Foo]`).
    pub(super) dest: String,
    /// Where rustdoc underlines it: the destination if it finds it, else the whole link.
    pub(super) range: Range<usize>,
}

/// The namespaces of a path, as rustc has them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Ns {
    Types,
    Values,
    Macros,
}

/// What a disambiguator (`struct@`, `()`, `!`) says a link is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Dis {
    Primitive,
    /// A kind of item, by the word rustdoc uses for it.
    Kind(&'static str),
    Namespace(Ns),
}

impl Dis {
    pub(super) fn ns(self) -> Ns {
        match self {
            Dis::Namespace(ns) => ns,
            Dis::Kind("constant" | "static" | "function" | "field") => Ns::Values,
            Dis::Kind("macro" | "derive macro") => Ns::Macros,
            Dis::Primitive | Dis::Kind(_) => Ns::Types,
        }
    }
}

/// An intra-doc link: the path to resolve.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct DocPath {
    pub(super) path: String,
    pub(super) dis: Option<Dis>,
    pub(super) fragment: Option<String>,
}

/// The links of `md` in rustdoc's order: those in the text, then the definitions (`[x]: path`) nothing uses.
pub(super) fn links(md: &str) -> Vec<Link> {
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_SMART_PUNCTUATION;
    let mut callback = |l: BrokenLink<'_>| Some((CowStr::from(l.reference.into_string()), CowStr::from("")));
    let events = Parser::new_with_broken_link_callback(md, options, Some(&mut callback)).into_offset_iter();
    let mut definitions: BTreeMap<String, (bool, String, Range<usize>)> =
        events.reference_definitions().iter().map(|(label, d)| (label.to_owned(), (false, d.dest.to_string(), d.span.clone()))).collect();
    let mut out = Vec::new();
    for (event, span) in events {
        let Event::Start(Tag::Link { link_type, dest_url, id, .. }) = event else { continue };
        let range = match link_type {
            LinkType::ReferenceUnknown | LinkType::ShortcutUnknown => last_bracketed(md, span, b'[', b']'),
            LinkType::CollapsedUnknown => first_bracketed(md, span),
            LinkType::Inline => last_bracketed(md, span, b'(', b')'),
            LinkType::Reference | LinkType::Collapsed | LinkType::Shortcut => match definitions.get_mut(&id[..]) {
                Some((used, _, at)) => {
                    *used = true;
                    definition_dest(md, at.clone())
                }
                None => span,
            },
            // `<https://..>` and `<a@b.c>`.
            _ => continue,
        };
        out.push(Link { kind: link_type, dest: dest_url.into_string(), range });
    }
    for (used, dest, at) in definitions.into_values() {
        if !used {
            out.push(Link { kind: LinkType::Reference, dest, range: definition_dest(md, at) });
        }
    }
    out
}

/// What is inside the last `open`..`close` pair of `span`, or `span` when there is none.
fn last_bracketed(md: &str, span: Range<usize>, open: u8, close: u8) -> Range<usize> {
    let bytes = md.as_bytes();
    let Some(end) = span.clone().rev().find(|&i| bytes[i] == close) else { return span };
    let mut nesting = 1;
    for i in (span.start..end).rev() {
        if bytes[i] == close {
            nesting += 1;
        } else if bytes[i] == open {
            nesting -= 1;
        }
        if nesting == 0 {
            return i + 1..end;
        }
    }
    span
}

/// What is inside the first `[`..`]` pair of `span`, or `span` when there is none.
fn first_bracketed(md: &str, span: Range<usize>) -> Range<usize> {
    let bytes = md.as_bytes();
    let Some(start) = span.clone().find(|&i| bytes[i] == b'[') else { return span };
    let mut nesting = 0;
    for (i, byte) in bytes.iter().enumerate().take(span.end).skip(start) {
        match byte {
            b'[' => nesting += 1,
            b']' => nesting -= 1,
            _ => {}
        }
        if nesting == 0 {
            return start + 1..i;
        }
    }
    span
}

/// The destination in a definition, `[label]: <dest> "title"`.
fn definition_dest(md: &str, span: Range<usize>) -> Range<usize> {
    let text = &md[span.clone()];
    let mut depth = 0;
    let Some(colon) = text.bytes().position(|b| {
        match b {
            b'[' => depth += 1,
            b']' => depth -= 1,
            _ => {}
        }
        b == b':' && depth == 0
    }) else {
        return span;
    };
    let rest = &text[colon + 1..];
    let Some(skipped) = rest.find(|c: char| !c.is_ascii_whitespace()) else { return span };
    let (rest, start) = (&rest[skipped..], span.start + colon + 1 + skipped);
    match rest.strip_prefix('<').and_then(|r| r.find('>')) {
        Some(len) => start + 1..start + 1 + len,
        None => start..start + rest.find(|c: char| c.is_ascii_whitespace()).unwrap_or(rest.len()),
    }
}

/// rustdoc's `preprocess_link`: `None` for a link that isn't an intra-doc link, `Some(Err)` with rustdoc's message
/// for one that is and can't be read.
pub(super) fn preprocess(l: &Link) -> Option<Result<DocPath, String>> {
    let can_be_url = !matches!(l.kind, LinkType::ShortcutUnknown | LinkType::CollapsedUnknown | LinkType::ReferenceUnknown);
    if l.dest.is_empty() || (can_be_url && l.dest.contains('/')) {
        return None;
    }
    let stripped = l.dest.replace('`', "");
    let mut parts = stripped.split('#');
    let link = parts.next().unwrap_or("").trim();
    if link.is_empty() {
        return None;
    }
    let fragment = parts.next().map(str::to_owned);
    if parts.next().is_some() {
        return Some(Err(format!("`{}` contains multiple anchors", l.dest)));
    }
    let outside = |s: &str, allowed: &str| s.contains(|c: char| !(c.is_alphanumeric() || allowed.contains(c)));
    let (dis, path) = match disambiguate(link) {
        Ok((dis, path)) => (dis, path.trim()),
        Err(_) if can_be_url && outside(link, ":_<>, !*&;@()") => return None,
        Err(why) => return Some(Err(why)),
    };
    // A shortcut link without backticks is easily written by accident: rustdoc ignores it unless it looks like a path.
    let shortcut = l.kind == LinkType::ShortcutUnknown;
    if (can_be_url || (shortcut && !l.dest.contains('`'))) && outside(path, ":_<>, !*&;") {
        return None;
    }
    // `[!NOTE]`
    if shortcut
        && let Some(word) = l.dest.strip_prefix('!')
        && !word.is_empty()
        && word.chars().all(|c| c.is_ascii_alphabetic())
    {
        return None;
    }
    match strip_generics(path) {
        Err(Malformed) => Some(Err(format!("unresolved link to `{path}`"))),
        Ok(path) if path.contains(' ') => None,
        Ok(path) => Some(Ok(DocPath { path, dis, fragment })),
    }
}

/// rustdoc's `Disambiguator::from_str`: the disambiguator, if there is one, and the path without it.
fn disambiguate(link: &str) -> Result<(Option<Dis>, &str), String> {
    const SUFFIXES: &[(&str, Dis)] = &[
        ("!()", Dis::Kind("macro")),
        ("!{}", Dis::Kind("macro")),
        ("![]", Dis::Kind("macro")),
        ("()", Dis::Kind("function")),
        ("!", Dis::Kind("macro")),
    ];
    let Some((prefix, rest)) = link.split_once('@') else {
        let found = SUFFIXES.iter().find_map(|&(s, d)| Some((d, link.strip_suffix(s).filter(|p| !p.is_empty())?)));
        return Ok(found.map_or((None, link), |(d, path)| (Some(d), path)));
    };
    let dis = match prefix {
        "struct" => Dis::Kind("struct"),
        "enum" => Dis::Kind("enum"),
        "trait" => Dis::Kind("trait"),
        "union" => Dis::Kind("union"),
        "module" | "mod" => Dis::Kind("module"),
        "const" | "constant" => Dis::Kind("constant"),
        "static" => Dis::Kind("static"),
        "function" | "fn" | "method" => Dis::Kind("function"),
        "derive" => Dis::Kind("derive macro"),
        "field" => Dis::Kind("field"),
        "variant" => Dis::Kind("variant"),
        "type" => Dis::Namespace(Ns::Types),
        "value" => Dis::Namespace(Ns::Values),
        "macro" => Dis::Namespace(Ns::Macros),
        "prim" | "primitive" => Dis::Primitive,
        "tyalias" | "typealias" => Dis::Kind("type alias"),
        _ => return Err(format!("unknown disambiguator `{prefix}`")),
    };
    for &(suffix, kind) in SUFFIXES {
        if let Some(path) = rest.strip_suffix(suffix) {
            if dis.ns() != kind.ns() {
                return Err(format!("unmatched disambiguator `{prefix}` and suffix `{suffix}`"));
            }
            if !path.is_empty() {
                return Ok((Some(dis), path));
            }
        }
    }
    Ok((Some(dis), rest))
}

/// A path with generics rustdoc can't strip: `Vec<`, `Vec<>`, `<T as Trait>::x`.
struct Malformed;

/// rustc's `strip_generics_from_path`: `Vec<T>::push` is `Vec::push`.
fn strip_generics(path: &str) -> Result<String, Malformed> {
    if !path.contains(['<', '>']) {
        return Ok(path.to_owned());
    }
    let mut segments = Vec::new();
    let mut segment = String::new();
    let mut chars = path.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            ':' if chars.next_if_eq(&':').is_some() => segments.push(strip_segment(&std::mem::take(&mut segment))?),
            ':' => return Err(Malformed),
            '<' => {
                segment.push('<');
                match chars.next() {
                    Some('<' | '>') => return Err(Malformed),
                    Some(c) => {
                        segment.push(c);
                        while let Some(c) = chars.next_if(|c| *c != '>') {
                            segment.push(c);
                        }
                    }
                    None => break,
                }
            }
            _ => segment.push(c),
        }
    }
    segments.push(strip_segment(&segment)?);
    segments.retain(|s| !s.is_empty());
    if segments.is_empty() { Err(Malformed) } else { Ok(segments.join("::")) }
}

fn strip_segment(segment: &str) -> Result<String, Malformed> {
    let (mut out, mut inside, mut depth) = (String::new(), String::new(), 0i32);
    for c in segment.chars() {
        match c {
            '<' => {
                depth += 1;
                inside.clear();
            }
            '>' => {
                depth -= 1;
                if inside.contains(" as ") {
                    return Err(Malformed);
                }
            }
            _ if depth == 0 => out.push(c),
            _ => inside.push(c),
        }
    }
    if depth == 0 { Ok(out) } else { Err(Malformed) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(md: &str) -> Vec<Option<Result<DocPath, String>>> {
        links(md).iter().map(preprocess).collect()
    }

    /// The paths and disambiguators of links that all are intra-doc links.
    fn paths(md: &str) -> Vec<(String, Option<Dis>)> {
        read(md).into_iter().map(|l| l.expect("an intra-doc link").expect("a path")).map(|p| (p.path, p.dis)).collect()
    }

    fn at(md: &str) -> Vec<&str> {
        links(md).into_iter().map(|l| &md[l.range]).collect()
    }

    #[test]
    fn finds_the_links_rustdoc_finds() {
        let plain = |p: &str| (p.to_owned(), None);
        assert_eq!(paths("See [`Foo`] and [Bar]."), [plain("Foo"), plain("Bar")]);
        assert_eq!(paths("[text](crate::a::B) [x][`c::D`] [E][]"), [plain("crate::a::B"), plain("c::D"), plain("E")]);
        assert_eq!(paths("[used]\n\n[used]: a::B\n[unused]: c::D"), [plain("a::B"), plain("c::D")]);
        assert_eq!(read("`[NotALink]` and\n\n```\n[nor]\n```\n"), []);
    }

    #[test]
    fn skips_what_isnt_an_intra_doc_link() {
        let skipped = "[site](https://x.org/a) [#anchor](#frag) [a b] [1, 2] [!NOTE] [a.b] [x](read.me)";
        assert!(read(skipped).iter().all(Option::is_none), "{:?}", read(skipped));
    }

    #[test]
    fn reads_disambiguators_and_suffixes() {
        let kind = |p: &str, k| (p.to_owned(), Some(Dis::Kind(k)));
        assert_eq!(
            paths("[`struct@Foo`] [`fn@bar`] [`baz()`] [`m!`] [`derive@D`] [`fn@f()`]"),
            [
                kind("Foo", "struct"),
                kind("bar", "function"),
                kind("baz", "function"),
                kind("m", "macro"),
                kind("D", "derive macro"),
                kind("f", "function"),
            ]
        );
        assert_eq!(paths("[`macro@n`]"), [("n".to_owned(), Some(Dis::Namespace(Ns::Macros)))]);
        let bad = read("[`bogus@x`] [`struct@x()`] [`a#b#c`]");
        assert!(bad.iter().all(|l| matches!(l, Some(Err(_)))), "{bad:?}");
    }

    #[test]
    fn strips_generics() {
        let plain = |p: &str| (p.to_owned(), None);
        assert_eq!(paths("[`Vec<T>`] [`Option<u8>::map`]"), [plain("Vec"), plain("Option::map")]);
        let bad = read("[`a<b`] [`Vec<>`] [`Vec<<T>>`] [`<Vec as Trait>::x`] [`a:b<T>`] [`<T>`]");
        assert!(bad.iter().all(|l| matches!(l, Some(Err(_)))), "{bad:?}");
    }

    #[test]
    fn points_at_the_destination() {
        assert_eq!(at("[text](a::B) [c::D] [x][e::F] [G][]"), ["a::B", "c::D", "e::F", "G"]);
        assert_eq!(at("[used]\n\n[used]: a::B \"title\"\n[b]: <c::D>"), ["a::B", "c::D"]);
    }
}
