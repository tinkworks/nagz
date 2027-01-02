//! The doc lints: `doc_markdown`, `doc_lazy_continuation`, `doc_overindented_list_items`, `doc_nested_refdefs`, `doc_link_with_quotes`, `doc_broken_link` and `empty_docs`.
//!
//! Ported from clippy 1.100.1's `doc/mod.rs` and the files beside it. They read the docs of one item as rustdoc does:
//! its doc comments, joined into one markdown text ([`crate::safety_doc::markdown`]), then parsed with rustdoc's options.
//! A finding is in the text, and [`Docs::at`] says where in the file, as rustdoc's `source_span_for_markdown_range` does.
//!
//! A `#[doc = ".."]` is escaped in the source, so where docs have one rustdoc finds the places another way
//! ([`found_in_one`]). Docs with an `include_str!`, which is a file's, or with another macro are not read.

mod url;
mod words;

use super::attributes::meta::Lit;
use super::docs::fragments::{Fragment, found_in_one};
use super::empty_lines;
use super::{Place, Sink};
use crate::cfg::MaybeSet;
use crate::outline::{Meta, metas};
use crate::safety_doc::{Kind, markdown};
use crate::source::{cfg_attr, own_attrs};
use crate::{Config, Lint};
use pulldown_cmark::{BrokenLink, CowStr, Event, Options as Markdown, Parser, Tag, TagEnd};
use ra_ap_syntax::ast::{self, AttrKind, HasAttrs};
use ra_ap_syntax::{AstNode, AstToken, GreenNode, NodeOrToken, SyntaxKind, SyntaxNode, SyntaxToken, TextSize};
use std::cell::OnceCell;
use std::collections::{BTreeSet, HashMap};
use std::ops::Range;

/// rustdoc's `main_body_opts`, without smart punctuation, which clippy takes out so that `['link']` is easier to find.
const OPTIONS: Markdown =
    Markdown::ENABLE_TABLES.union(Markdown::ENABLE_FOOTNOTES).union(Markdown::ENABLE_STRIKETHROUGH).union(Markdown::ENABLE_TASKLISTS);

/// The words that `doc_markdown` leaves alone, unless `doc-valid-idents` says others.
#[rustfmt::skip]
const VALID_IDENTS: &[&str] = &[
    "KiB", "MiB", "GiB", "TiB", "PiB", "EiB",
    "MHz", "GHz", "THz",
    "AccessKit",
    "CoAP", "CoreFoundation", "CoreGraphics", "CoreText",
    "DevOps",
    "Direct2D", "Direct3D", "DirectWrite", "DirectX",
    "ECMAScript",
    "GPLv2", "GPLv3",
    "GitHub", "GitLab",
    "IPv4", "IPv6",
    "InfiniBand", "RoCE",
    "ClojureScript", "CoffeeScript", "JavaScript", "PostScript", "PureScript", "TypeScript",
    "PowerPC", "PowerShell", "WebAssembly",
    "NaN", "NaNs",
    "OAuth", "GraphQL",
    "SQLite", "MySQL", "PostgreSQL", "MariaDB", "MongoDB",
    "OCaml",
    "OpenAL", "OpenDNS", "OpenGL", "OpenMP", "OpenSSH", "OpenSSL", "OpenStreetMap", "OpenTelemetry",
    "OpenType",
    "WebAuthn", "WebGL", "WebGL2", "WebGPU", "WebRTC", "WebSocket", "WebTransport",
    "WebP", "OpenExr", "YCbCr", "sRGB",
    "TensorFlow",
    "TrueType",
    "iOS", "macOS", "FreeBSD", "NetBSD", "OpenBSD", "NixOS",
    "TeX", "LaTeX", "BibTeX", "BibLaTeX",
    "MinGW",
    "CamelCase",
];

/// What has docs that clippy reads: items, their fields and variants, statements and arms, and the file's own.
const DOCUMENTED: &[SyntaxKind] = &[
    SyntaxKind::SOURCE_FILE,
    SyntaxKind::CONST,
    SyntaxKind::ENUM,
    SyntaxKind::EXTERN_BLOCK,
    SyntaxKind::EXTERN_CRATE,
    SyntaxKind::FN,
    SyntaxKind::IMPL,
    SyntaxKind::LET_STMT,
    SyntaxKind::MACRO_DEF,
    SyntaxKind::MACRO_RULES,
    SyntaxKind::MATCH_ARM,
    SyntaxKind::MODULE,
    SyntaxKind::RECORD_EXPR_FIELD,
    SyntaxKind::RECORD_FIELD,
    SyntaxKind::STATIC,
    SyntaxKind::STRUCT,
    SyntaxKind::TRAIT,
    SyntaxKind::TUPLE_FIELD,
    SyntaxKind::TYPE_ALIAS,
    SyntaxKind::UNION,
    SyntaxKind::USE,
    SyntaxKind::VARIANT,
];

/// The kinds of node that [`check`] is for: those that rustdoc and clippy read docs on.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    is_documented(kind)
}

/// What clippy does about a finding: all that it needs beside where the finding is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Fix {
    None,
    /// The word there, of as many bytes, is code, or a URL.
    Word {
        len: usize,
        url: bool,
    },
    /// The markers of the quotes and lists around the line go after the first `skip` bytes, in the place of what is up to `len`.
    Quote {
        skip: usize,
        len: usize,
        markers: String,
    },
    /// `[]` goes after the `[label]` there, of as many bytes.
    Label {
        len: usize,
    },
    /// As many spaces more go after the `len` bytes there.
    Indent {
        len: usize,
        by: usize,
    },
    /// As many spaces are in the place of the `len` bytes there.
    Reindent {
        len: usize,
        to: usize,
    },
}

/// What takes a finding: the lint, where in the file, what it says and what to do.
type Report<'a> = dyn FnMut(Lint, usize, &'static str, Fix) + 'a;

/// Run the lints of this file on `node`.
pub(super) fn check(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    if outside.is_some() {
        return;
    }
    read(node, config, &mut |lint, at, message, _| {
        if let Ok(at) = u32::try_from(at) {
            sink(lint, node, TextSize::from(at), message.into());
        }
    });
}

/// What to do about each finding: by its lint and where it is in the file.
pub(crate) type Fixes = HashMap<(Lint, usize), Fix>;

/// What clippy does about each finding in the docs of `node`.
pub(crate) fn fixes(node: &SyntaxNode, config: &Config) -> Fixes {
    let mut found = HashMap::new();
    read(node, config, &mut |lint, at, _, fix| _ = found.entry((lint, at)).or_insert(fix));
    found
}

fn read(node: &SyntaxNode, config: &Config, out: &mut Report<'_>) {
    if !is_documented(node.kind()) || !has_docs(node) {
        return;
    }
    // An attribute macro may take the docs away, or give others.
    if node.ancestors().any(|n| may_be_rewritten(&n, false)) {
        return;
    }
    // The two lints that look at the lines of a list say nothing of what any attribute macro, one that keeps the docs too
    // (`#[tracing::instrument]`), has made again: clippy 1.100.1.
    let by_lines = node.ancestors().any(|n| may_be_rewritten(&n, true));
    let Some(docs) = Docs::read(node) else { return };
    let mut report = |lint: Lint, at: usize, message: &'static str, fix: Fix| {
        if !(by_lines && matches!(lint, Lint::DocLazyContinuation | Lint::DocOverindentedListItems)) {
            out(lint, at, message, fix);
        }
    };
    if docs.text.trim().is_empty() {
        report(Lint::EmptyDocs, docs.first, "empty doc comment", Fix::None);
        return;
    }
    let mut reader = Reader { docs: &docs, valid: &config.docs, report: &mut report };
    reader.read();
}

/// The helper attributes of derives that are common, with the derives they belong to: `#[serde(..)]` is no attribute macro
/// when the item derives `Serialize` or `Deserialize`.
const HELPERS: &[(&str, &[&str])] = &[
    ("serde", &["Serialize", "Deserialize"]),
    ("clap", &["Parser", "Args", "Subcommand", "ValueEnum"]),
    ("arg", &["Parser", "Args"]),
    ("command", &["Parser", "Args", "Subcommand"]),
    ("value", &["ValueEnum"]),
    ("group", &["Args"]),
    ("error", &["Error"]),
    ("from", &["Error"]),
    ("source", &["Error"]),
    ("backtrace", &["Error"]),
    ("schemars", &["JsonSchema"]),
    ("borsh", &["BorshSerialize", "BorshDeserialize", "BorshSchema"]),
    ("zeroize", &["Zeroize", "ZeroizeOnDrop"]),
    ("ts", &["TS"]),
    ("sqlx", &["FromRow", "Type", "Encode", "Decode"]),
    ("bincode", &["Encode", "Decode"]),
    ("builder", &["Builder", "TypedBuilder"]),
    ("prost", &["Message", "Oneof", "Enumeration"]),
    ("tabled", &["Tabled"]),
    ("uniffi", &["Error", "Enum", "Object", "Record"]),
    (
        "strum",
        &[
            "AsRefStr",
            "Display",
            "EnumCount",
            "EnumDiscriminants",
            "EnumIs",
            "EnumIter",
            "EnumMessage",
            "EnumProperty",
            "EnumString",
            "EnumTable",
            "FromRepr",
            "IntoStaticStr",
            "VariantArray",
            "VariantNames",
        ],
    ),
];

/// The attribute macros that make an item of the one they are on, with its attributes, and so its docs.
const KEEPING: &[&str] =
    &["async_trait", "derive_const", "derive_where", "flame", "instrument", "main", "no_panic", "rstest", "test", "test_case"];

/// Whether an attribute of `node` (an item) can be a macro that gets its tokens, and so rewrite the docs: as
/// [`may_be_rewritten`](super::items::may_be_rewritten), but an attribute that is a helper of a derive on the same item is
/// not, nor is one of the macros that keep the docs.
pub(super) fn may_be_rewritten(node: &SyntaxNode, even_if_kept: bool) -> bool {
    if !ast::Item::can_cast(node.kind()) {
        return false;
    }
    let attrs: Vec<String> = own_attrs(node).collect();
    // What a `cfg_attr` may give is taken as given.
    let flat: Vec<&str> = attrs.iter().flat_map(|a| cfg_attr(a).map_or_else(|| vec![a.as_str()], |(_, inner)| inner)).collect();
    let derived = |helper: &str| {
        let Some((_, derives)) = HELPERS.iter().find(|(name, _)| *name == helper) else { return false };
        flat.iter()
            .filter_map(|a| a.strip_prefix("derive("))
            .any(|list| list.split(|c: char| !(c.is_alphanumeric() || c == '_')).any(|word| derives.contains(&word)))
    };
    let keeps = |text: &str| {
        let name = text.split(['(', '=', '[', '{', ')']).next().unwrap_or("");
        let last = name.rsplit("::").next().unwrap_or(name);
        derived(name) || name == "test" || (!even_if_kept && KEEPING.contains(&last))
    };
    attrs.iter().any(|a| match cfg_attr(a) {
        Some((when, inner)) => {
            crate::cfg::known(when) != Some(false) && inner.iter().any(|i| empty_lines::kind(i).may_be_a_macro() && !keeps(i))
        }
        None => empty_lines::kind(a).may_be_a_macro() && !keeps(a),
    })
}

/// Whether an attribute of `node`, or of what is around it, may be a macro that rewrites it.
pub(crate) fn is_rewritten(node: &SyntaxNode) -> bool {
    node.ancestors().any(|n| may_be_rewritten(&n, true))
}

/// Whether clippy reads the docs of what is of this kind. An expression has them as a statement, and a macro's call is
/// replaced by its expansion.
fn is_documented(kind: SyntaxKind) -> bool {
    DOCUMENTED.contains(&kind) || (ast::Expr::can_cast(kind) && kind != SyntaxKind::MACRO_EXPR)
}

/// Whether `node` has a doc comment, or an attribute that names `doc`, before its first child that is neither, or in the list
/// of what is inside it.
fn has_docs(node: &SyntaxNode) -> bool {
    let leads = |n: &SyntaxNode| {
        let green = n.green();
        let children = green.children().filter_map(NodeOrToken::into_node).map(|n| (SyntaxKind::from(n.kind().0), n));
        let mut attrs = children.take_while(|(kind, _)| matches!(kind, SyntaxKind::ATTR | SyntaxKind::DOC_COMMENT));
        attrs.any(|(kind, attr)| kind == SyntaxKind::DOC_COMMENT || names_doc(attr))
    };
    leads(node)
        || ast::AnyHasAttrs::cast(node.clone()).and_then(|a| a.inner_attributes_node()).is_some_and(|inner| inner != *node && leads(&inner))
}

/// Whether the word `doc` is in an attribute, a `cfg_attr` too, read off its green tree, which allocates nothing.
fn names_doc(attr: &<GreenNode as std::ops::Deref>::Target) -> bool {
    attr.children().any(|child| match child {
        NodeOrToken::Node(node) => names_doc(node),
        NodeOrToken::Token(token) => token.kind().0 == SyntaxKind::IDENT as u16 && token.text() == "doc",
    })
}

/// The docs of one item.
struct Docs {
    /// The markdown.
    text: String,
    /// Where the first doc comment starts.
    first: usize,
    /// The file from the start of the first doc comment to the end of the last, which is more than they are when something
    /// is between them, and where it starts.
    snippet: String,
    origin: usize,
    /// Where each line of `text` starts in it and in the file.
    lines: OnceCell<Vec<(usize, usize)>>,
    /// Each piece and its source, when one of them is a `#[doc = ".."]`.
    mixed: Option<(Vec<Fragment>, Vec<String>)>,
}

impl Docs {
    /// The docs of `node`: `None` when it has none, or the ones that aren't read: see the top of this file.
    fn read(node: &SyntaxNode) -> Option<Docs> {
        let mut pieces = Vec::new();
        let mut spans = Vec::new();
        for meta in metas(node, &MaybeSet::default()) {
            match meta {
                Meta::Doc(comment) => {
                    // `///!` is `suspicious_doc_comments`'s, and nothing else is checked.
                    if comment.doc_kind() == Some(AttrKind::Outer) && comment.text().starts_with('!') {
                        return None;
                    }
                    let kind = if comment.shape().is_block() { Kind::Block } else { Kind::Line };
                    pieces.push((kind, comment.text().replace("\r\n", "\n").trim_end_matches('\r').to_string()));
                    spans.push(comment.syntax().clone());
                }
                Meta::Attr(when, meta) => match meta {
                    ast::Meta::KeyValueMeta(kv) if kv.path().is_some_and(|p| p.syntax().text() == "doc") => {
                        // A `cfg_attr` that isn't settled may not have it, and a macro's text isn't here.
                        let ast::Expr::Literal(literal) = kv.expr()? else { return None };
                        let ast::LiteralKind::String(string) = literal.kind() else { return None };
                        if when.is_some() {
                            return None;
                        }
                        let lit = Lit { text: string.text().replace("\r\n", "\n"), range: string.syntax().text_range() };
                        pieces.push((Kind::Raw, lit.string()?));
                        spans.push(string.syntax().clone());
                    }
                    ast::Meta::TokenTreeMeta(m) if m.path().is_some_and(|p| p.syntax().text() == "doc") => {
                        // `doc(hidden)` takes the item out, and a `cfg_attr` that isn't settled may have it.
                        let hidden = crate::cfg::split(crate::modtree::squeeze(m.token_tree()?.syntax()).trim_matches(['(', ')']))
                            .contains(&"hidden");
                        if hidden || when.is_some() {
                            return None;
                        }
                    }
                    _ => {}
                },
            }
        }
        let (first, last) = (spans.first()?, spans.last()?);
        let origin = usize::try_from(u32::from(first.text_range().start())).ok()?;
        if pieces.iter().any(|(kind, _)| *kind == Kind::Raw) {
            let fragments =
                pieces.iter().zip(&spans).map(|((kind, text), span)| Fragment::new(*kind, span.text_range().into(), text)).collect();
            let sources = spans.iter().map(|s| s.text().to_string()).collect();
            let mixed = Some((fragments, sources));
            return Some(Docs { text: markdown(pieces), first: origin, snippet: String::new(), origin, lines: OnceCell::new(), mixed });
        }
        // The file from the first comment to the last, token by token: the text of a tree isn't found without a walk from its
        // start.
        let mut snippet = String::new();
        for token in std::iter::successors(Some(first.clone()), SyntaxToken::next_token) {
            snippet.push_str(token.text());
            if token == *last {
                break;
            }
        }
        Some(Docs { text: markdown(pieces), first: origin, snippet, origin, lines: OnceCell::new(), mixed: None })
    }

    /// Where in the file the markdown at `range` starts: rustdoc's `source_span_for_markdown_range` for docs that are doc
    /// comments. The lines of the markdown are looked for in the lines of the file one after the other, and one is
    /// where it is found.
    fn at(&self, range: &Range<usize>) -> Option<usize> {
        if let Some((fragments, sources)) = &self.mixed {
            return found_in_one(&self.text, fragments, sources, range);
        }
        let lines = self.lines.get_or_init(|| {
            let mut source = self.snippet.split_terminator('\n').scan(0, |at, line| {
                let start = *at;
                *at += line.len() + 1;
                Some((start, line))
            });
            let mut out = Vec::new();
            let mut start = 0;
            'lines: for line in self.text.split_terminator('\n') {
                loop {
                    let Some((at, source_line)) = source.next() else { break 'lines };
                    if let Some(offset) = source_line.find(line) {
                        out.push((start, self.origin + at + offset));
                        break;
                    }
                }
                start += line.len() + 1;
            }
            out
        });
        let before = self.text.get(..range.start)?;
        let starting = before.matches('\n').count();
        let ending = starting + self.text.get(range.clone())?.matches('\n').count();
        if ending >= lines.len() {
            return None;
        }
        let (line_start, at) = lines[starting];
        Some(at + (range.start - line_start))
    }
}

/// A list or a quote that a line of the markdown is in.
enum Container {
    Blockquote,
    /// How far the text of its item is from its marker.
    List(usize),
}

/// Where the walk through the events of a text is, apart from the lists and quotes it is in.
#[derive(Default)]
struct Walk<'d> {
    in_code: bool,
    in_link: Option<CowStr<'d>>,
    /// Whether the paragraph has a backtick that has no pair, which leaves its words alone.
    ticks_unbalanced: bool,
    /// The text of the paragraph, to look at when it ends: where it is, and how many `<code>` it is in.
    to_check: Vec<(CowStr<'d>, Range<usize>, isize)>,
    paragraph: Range<usize>,
    code_level: isize,
}

/// What reads the markdown of one item.
struct Reader<'a> {
    docs: &'a Docs,
    valid: &'a Options,
    report: &'a mut Report<'a>,
}

impl Reader<'_> {
    /// rustdoc's events on the markdown, and what each lint says of them: clippy's `check_doc`.
    fn read(&mut self) {
        let docs = self.docs;
        let doc = docs.text.as_str();
        // `bl.span` of each link that has no definition, and rustdoc takes for one anyway.
        let mut broken = Vec::new();
        let mut callback = |link: BrokenLink<'_>| {
            broken.push(link.span.clone());
            Some((CowStr::from("fake"), CowStr::from("fake")))
        };
        let parser = Parser::new_with_broken_link_callback(doc, OPTIONS, Some(&mut callback));
        let mut events = parser.into_offset_iter().peekable();

        let mut walk = Walk::default();
        let mut in_footnote = false;
        let mut quote_level = 0;
        let mut containers = Vec::new();

        while let Some((event, range)) = events.next() {
            match event {
                Event::Html(tag) | Event::InlineHtml(tag) => {
                    if tag.starts_with("<code") {
                        walk.code_level += 1;
                    } else if tag.starts_with("</code") {
                        walk.code_level -= 1;
                    } else if tag.starts_with("<blockquote") || tag.starts_with("<q") {
                        quote_level += 1;
                    } else if tag.starts_with("</blockquote") || tag.starts_with("</q") {
                        quote_level -= 1;
                    }
                }
                Event::Start(Tag::BlockQuote(_)) => {
                    quote_level += 1;
                    containers.push(Container::Blockquote);
                    if let Some((next, next_range)) = events.peek() {
                        let next_start = if matches!(next, Event::End(TagEnd::BlockQuote)) { next_range.end } else { next_range.start };
                        if let Some(refdef) = self.refdef(range.start..next_start) {
                            (self.report)(
                                Lint::DocNestedRefdefs,
                                refdef.1,
                                "link reference defined in quote",
                                Fix::Label { len: refdef.0.len() },
                            );
                        }
                    }
                }
                Event::End(TagEnd::BlockQuote) => {
                    quote_level -= 1;
                    containers.pop();
                }
                Event::Start(Tag::CodeBlock(_)) => walk.in_code = true,
                Event::End(TagEnd::CodeBlock) => walk.in_code = false,
                Event::Start(Tag::Link { dest_url, .. }) => walk.in_link = Some(dest_url),
                Event::End(TagEnd::Link) => walk.in_link = None,
                Event::Start(tag @ (Tag::Heading { .. } | Tag::Paragraph | Tag::Item)) => {
                    if matches!(tag, Tag::Item) {
                        let indent = self.list_indent(&range, events.peek().map(|(next, next_range)| (next, next_range)));
                        containers.push(Container::List(indent));
                    }
                    walk.ticks_unbalanced = false;
                    walk.paragraph = range;
                }
                Event::End(TagEnd::Heading(_) | TagEnd::Paragraph | TagEnd::Item) => {
                    if matches!(event, Event::End(TagEnd::Item)) {
                        containers.pop();
                    }
                    if walk.ticks_unbalanced
                        && let Some(at) = docs.at(&walk.paragraph).or(Some(docs.first))
                    {
                        (self.report)(Lint::DocMarkdown, at, "backticks are unbalanced", Fix::None);
                        walk.to_check.clear();
                    } else {
                        for (text, range, level) in walk.to_check.drain(..) {
                            self.words(&text, &range, level, quote_level);
                        }
                    }
                }
                Event::Start(Tag::FootnoteDefinition(_)) => in_footnote = true,
                Event::End(TagEnd::FootnoteDefinition) => in_footnote = false,
                Event::SoftBreak | Event::HardBreak => {
                    if !containers.is_empty()
                        && !in_footnote
                        // Tabs aren't handled correctly.
                        && !doc[range.clone()].contains('\t')
                        && let Some((next, next_range)) = events.peek()
                        && !matches!(next, Event::End(_))
                    {
                        self.lazy_continuation(range.end..next_range.start, &containers);
                    }
                }
                Event::Text(text) => self.text(&mut walk, text, range),
                _ => {}
            }
        }
        drop(events);
        for span in broken {
            self.broken_link(&span);
        }
    }

    /// The text of a paragraph: what is wrong with its link, and the words to look at when the paragraph ends.
    fn text<'d>(&mut self, walk: &mut Walk<'d>, text: CowStr<'d>, range: Range<usize>) {
        let doc = self.docs.text.as_str();
        walk.paragraph.end = range.end;
        walk.ticks_unbalanced |= text.contains('`')
            && !walk.in_code
            && doc[range.clone()].bytes().enumerate().any(|(i, c)| {
                // A backtick that has no backslash before it, which is not in the events.
                c == b'`' && (range.start + i == 0 || doc.as_bytes().get(range.start + i - 1) != Some(&b'\\'))
            });
        // `<http://example.com>` is a link to its text.
        if Some(&text) == walk.in_link.as_ref() || walk.ticks_unbalanced || walk.in_code {
            return;
        }
        if let Some(link) = &walk.in_link {
            self.link_with_quotes(text.trim(), &range);
            // The text of an external link isn't looked at.
            if matches!(url::parse(link), url::Parsed::Url { scheme, .. } if scheme == "https" || scheme == "http") {
                return;
            }
        }
        walk.to_check.push((text, range, walk.code_level));
    }

    /// How far the text of the list item at `range` is from its marker, and `doc_nested_refdefs` for a `[label]:` that is
    /// the text. `next` is the event after the item's start.
    fn list_indent(&mut self, range: &Range<usize>, next: Option<(&Event<'_>, &Range<usize>)>) -> usize {
        let Some((next, next_range)) = next else { return 0 };
        let next_start = if matches!(next, Event::End(TagEnd::Item)) { next_range.end } else { next_range.start };
        if let Some((refdef, at)) = self.refdef(range.start..next_start) {
            (self.report)(Lint::DocNestedRefdefs, at, "link reference defined in list item", Fix::Label { len: refdef.len() });
            return refdef.start - range.start;
        }
        let mut start = next_range.start;
        if start > 0 && self.docs.text.as_bytes().get(start - 1) == Some(&b'\\') {
            // Backslashes aren't in the events.
            start -= 1;
        }
        start.saturating_sub(range.start)
    }

    /// `doc_markdown`: the words of a piece of text.
    fn words(&mut self, text: &str, range: &Range<usize>, code_level: isize, quote_level: isize) {
        let valid = |word: &str| self.valid.is_valid(word);
        let problems = words::check(text, &valid, code_level, quote_level);
        for (word, problem) in problems {
            let Some(at) = self.docs.at(range) else { return };
            let message = match problem {
                words::Problem::Url => "you should put bare URLs between `<`/`>` or make a proper Markdown link",
                words::Problem::Ticks => "item in documentation is missing backticks",
            };
            let fix = Fix::Word { len: word.len(), url: problem == words::Problem::Url };
            (self.report)(Lint::DocMarkdown, at + word.start, message, fix);
        }
    }

    /// `doc_link_with_quotes`.
    fn link_with_quotes(&mut self, trimmed: &str, range: &Range<usize>) {
        if ((trimmed.starts_with('\'') && trimmed.ends_with('\'')) || (trimmed.starts_with('"') && trimmed.ends_with('"')))
            && let Some(at) = self.docs.at(range)
        {
            (self.report)(Lint::DocLinkWithQuotes, at, "possible intra-doc link using quotes instead of backticks", Fix::None);
        }
    }

    /// `doc_broken_link`: a link whose address goes on in another line. `span` is the link's in the markdown.
    fn broken_link(&mut self, span: &Range<usize>) {
        let doc = self.docs.text.as_str();
        let Some(raw) = doc.get(span.start..) else { return };
        // Past the text of the link.
        let Some((_, raw)) = raw.split_once(']') else { return };
        // There is no link if there is something between `]` and `(`.
        let Some((between, raw)) = raw.split_once('(') else { return };
        if !between.is_empty() {
            return;
        }
        // Only an address that isn't one of `http`'s, to be sure.
        if raw.starts_with("(http") {
            return;
        }
        for c in raw.chars() {
            if c == ')' {
                return;
            }
            // When the place isn't found clippy goes on, to the next line.
            if c == '\n'
                && let Some(at) = self.docs.at(span)
            {
                (self.report)(Lint::DocBrokenLink, at, "possible broken doc link: broken across multiple lines", Fix::None);
                return;
            }
        }
    }

    /// A `[label]:` in `range`, as the range of its text and where it is in the file.
    fn refdef(&self, range: Range<usize>) -> Option<(Range<usize>, usize)> {
        let found = looks_like_refdef(&self.docs.text, range)?;
        let at = self.docs.at(&found)?;
        Some((found, at))
    }

    /// `doc_lazy_continuation` and `doc_overindented_list_items`: the line after a break, in a list or a quote.
    /// `cooked` is the space between the break and the text on the next line.
    fn lazy_continuation(&mut self, cooked: Range<usize>, containers: &[Container]) {
        let Some(between) = self.docs.text.get(cooked.clone()) else { return };
        let marks = between.chars().filter(|&c| c == '>').count();
        let quotes = containers.iter().filter(|c| matches!(c, Container::Blockquote)).count();

        if marks < quotes
            && let Some(at) = self.docs.at(&cooked)
        {
            (self.report)(Lint::DocLazyContinuation, at, "doc quote line without `>` marker", missing_markers(between, containers));
            return;
        }

        // A quote isn't looked at further.
        if marks != 0 && quotes != 0 {
            return;
        }

        let spaces = between.chars().filter(|&c| c == ' ').count();
        let indentation: usize = containers.iter().map(|c| if let Container::List(indent) = c { *indent } else { 0 }).sum();
        if spaces != indentation
            && let Some(at) = self.docs.at(&cooked)
        {
            if spaces < indentation {
                let fix = Fix::Indent { len: between.len(), by: indentation - spaces };
                (self.report)(Lint::DocLazyContinuation, at, "doc list item without indentation", fix);
            } else {
                let fix = Fix::Reindent { len: between.len(), to: indentation };
                (self.report)(Lint::DocOverindentedListItems, at, "doc list item overindented", fix);
            }
        }
    }
}

/// The markers of `containers` that `between`, the start of a line, doesn't have.
fn missing_markers(between: &str, containers: &[Container]) -> Fix {
    let mut rest = between;
    let mut markers = String::new();
    for container in containers {
        let marker = match container {
            Container::Blockquote => "> ".to_string(),
            Container::List(indent) => " ".repeat(*indent),
        };
        if let Some(after) = rest.strip_prefix(&marker) {
            rest = after;
        } else if matches!(container, Container::Blockquote)
            && let Some((_, after)) = rest.split_once('>')
        {
            rest = after;
        } else {
            markers.push_str(&marker);
        }
    }
    Fix::Quote { skip: between.len() - rest.len(), len: between.len(), markers }
}

/// The `[label]:` that `range` of `doc` has, if it looks like the start of a reference definition.
fn looks_like_refdef(doc: &str, range: Range<usize>) -> Option<Range<usize>> {
    if range.end < range.start {
        return None;
    }
    let offset = range.start;
    let mut bytes = doc.as_bytes().get(range)?.iter().copied().enumerate();
    let mut start = None;
    while let Some((i, byte)) = bytes.next() {
        match byte {
            b'\\' => {
                bytes.next();
            }
            b'[' => start = Some(i + offset),
            b']' if let Some(start) = start
                && doc.as_bytes().get(i + offset + 1) == Some(&b':') =>
            {
                return Some(start..i + offset + 1);
            }
            _ => {}
        }
    }
    None
}

/// What these lints get wrong, which [`Lint::gap`] says.
pub(crate) fn gap(lint: Lint) -> &'static str {
    match lint {
        Lint::DocMarkdown => {
            "the docs of an item that has an `include_str!` or another macro in a `#[doc = ..]`, or a `cfg_attr` of `doc` that a \
             build can change, or that is under an attribute macro that nagz doesn't know keeps docs (`#[instrument]`, a test macro, a derive's helper like `#[serde(..)]` are known); docs that a macro writes, or that are in the arguments of a macro; \
             a module's `///` where it is declared and its `//!` in its own file, which clippy reads as one; a bare URL whose host needs more than a look (an address, a name in Unicode or `xn--`, a `%`, brackets); markdown is \
             parsed by pulldown-cmark 0.11, which is older than rustdoc's"
        }
        _ => {
            "the docs of an item that has an `include_str!` or another macro in a `#[doc = ..]`, or a `cfg_attr` of `doc` that a \
             build can change, or that is under an attribute macro that nagz doesn't know keeps docs (`#[instrument]`, a test macro, a derive's helper like `#[serde(..)]` are known); docs that a macro writes, or that are in the arguments of a macro; \
             a module's `///` where it is declared and its `//!` in its own file, which clippy reads as one; markdown is parsed by pulldown-cmark 0.11, which is older than rustdoc's"
        }
    }
}

/// The `clippy.toml` options of these lints.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Options {
    /// `doc-valid-idents`: the words `doc_markdown` leaves alone, when it isn't clippy's list.
    valid_idents: Option<BTreeSet<String>>,
}

impl Options {
    fn is_valid(&self, word: &str) -> bool {
        self.valid_idents.as_ref().map_or_else(|| VALID_IDENTS.contains(&word), |set| set.contains(word))
    }

    /// Read the options of this file from a parsed `clippy.toml`, with an error naming a key of the wrong type.
    pub(crate) fn apply(&mut self, doc: &toml::Table) -> Result<(), String> {
        let Some(value) = doc.get("doc-valid-idents") else { return Ok(()) };
        let wrong = || "clippy.toml: doc-valid-idents is not a list of strings".to_string();
        let mut set = BTreeSet::new();
        for word in value.as_array().ok_or_else(wrong)? {
            set.insert(word.as_str().ok_or_else(wrong)?.to_string());
        }
        // `".."` keeps clippy's list as well.
        if set.remove("..") {
            set.extend(VALID_IDENTS.iter().map(|w| (*w).to_string()));
        }
        self.valid_idents = Some(set);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{found, places};
    use crate::{Config, Level, Lint, lint_source};

    #[test]
    fn code_without_backticks_is_found_where_it_is() {
        let text = "/// See foo_bar, `ok_here` and std::io.\n///   more_code\npub fn f() {}\n";
        let got = found(Lint::DocMarkdown, text);
        assert_eq!(got.iter().map(|(l, c, _)| (*l, *c)).collect::<Vec<_>>(), [(1, 9), (1, 32), (2, 7)]);
        assert_eq!(got[0].2, "item in documentation is missing backticks");
    }

    #[test]
    fn a_bare_url_and_unbalanced_backticks_have_their_own_messages() {
        let got = found(Lint::DocMarkdown, "/// go to http://a.b/c_d\n///\n/// a ` b\nfn f() {}\n");
        assert_eq!(
            got,
            [
                (1, 11, "you should put bare URLs between `<`/`>` or make a proper Markdown link".to_string()),
                (3, 5, "backticks are unbalanced".to_string()),
            ]
        );
    }

    #[test]
    fn code_blocks_quotes_html_code_and_external_links_are_left() {
        let text = "/// ```\n/// foo_bar\n/// ```\n///\n/// > foo_bar\n///\n/// <code>foo_bar</code>\n///\n/// [foo_bar](https://x.y) and <https://x.y/a_b>\nfn f() {}\n";
        assert_eq!(places(Lint::DocMarkdown, text), []);
        assert_eq!(places(Lint::DocMarkdown, "/// [foo_bar](x::y)\nfn f() {}\n"), [(1, 6)]);
    }

    #[test]
    fn doc_valid_idents_replaces_the_list_or_extends_it_with_two_dots() {
        let text = "/// GitHub and ClipPy\nfn f() {}\n";
        let with = |toml: &str| {
            let mut config = Config::default();
            for &l in Lint::ALL {
                config.set(l, Level::Allow);
            }
            config.set(Lint::DocMarkdown, Level::Warn);
            config.apply_clippy_toml(toml).expect("a valid file");
            lint_source(text, &config).into_iter().map(|f| f.column).collect::<Vec<_>>()
        };
        assert_eq!(with(""), [16]);
        assert_eq!(with("doc-valid-idents = [\"ClipPy\"]"), [5]);
        assert_eq!(with("doc-valid-idents = [\"ClipPy\", \"..\"]"), Vec::<u32>::new());
        let mut config = Config::default();
        assert!(config.apply_clippy_toml("doc-valid-idents = \"x\"").is_err());
    }

    #[test]
    fn a_list_item_without_its_indentation_is_lazy() {
        let got = found(Lint::DocLazyContinuation, "/// - item\n/// lazy\n///\n/// 1. one\n///    two\n/// three\nfn f() {}\n");
        assert_eq!(got, [(2, 5, "doc list item without indentation".to_string()), (6, 5, "doc list item without indentation".to_string())]);
    }

    #[test]
    fn a_quote_line_without_its_marker_is_lazy() {
        let got = found(Lint::DocLazyContinuation, "/// > quote\n/// lazy\nfn f() {}\n");
        assert_eq!(got, [(2, 5, "doc quote line without `>` marker".to_string())]);
    }

    #[test]
    fn a_list_item_with_too_much_indentation_is_overindented() {
        let text = "/// - item\n///     more\nfn f() {}\n";
        assert_eq!(found(Lint::DocOverindentedListItems, text), [(2, 5, "doc list item overindented".to_string())]);
        assert_eq!(places(Lint::DocLazyContinuation, text), []);
    }

    #[test]
    fn a_reference_definition_in_a_quote_or_a_list_is_nested() {
        let got = found(Lint::DocNestedRefdefs, "/// > [a]: http://x\n///\n/// - [b]: http://y\nfn f() {}\n");
        assert_eq!(got, [(1, 7, "link reference defined in quote".to_string()), (3, 7, "link reference defined in list item".to_string())]);
        assert_eq!(places(Lint::DocNestedRefdefs, "/// [a]: http://x\nfn f() {}\n"), []);
    }

    #[test]
    fn a_link_text_in_quotes_is_a_link_that_wanted_backticks() {
        let got = found(Lint::DocLinkWithQuotes, "/// ['foo'] and [\"bar\"] and [`ok`] and ['a](b)\nfn f() {}\n");
        assert_eq!(got.iter().map(|(l, c, _)| (*l, *c)).collect::<Vec<_>>(), [(1, 6), (1, 18)]);
        assert_eq!(got[0].2, "possible intra-doc link using quotes instead of backticks");
    }

    #[test]
    fn an_address_that_goes_on_in_the_next_line_is_broken() {
        let got = found(Lint::DocBrokenLink, "/// [a link](path/to\n/// more) here\nfn f() {}\n");
        assert_eq!(got, [(1, 5, "possible broken doc link: broken across multiple lines".to_string())]);
        assert_eq!(places(Lint::DocBrokenLink, "/// [a link](path/to) here\nfn f() {}\n"), []);
        assert_eq!(places(Lint::DocBrokenLink, "/// [a link] (path/to\n/// more) here\nfn f() {}\n"), []);
    }

    #[test]
    fn empty_docs_are_found_at_the_first_comment() {
        assert_eq!(found(Lint::EmptyDocs, "fn a() {}\n\n///\n///   \npub fn f() {}\n"), [(3, 1, "empty doc comment".to_string())]);
        assert_eq!(places(Lint::EmptyDocs, "/** */\nfn f() {}\n"), [(1, 1)]);
        assert_eq!(places(Lint::EmptyDocs, "/// a\nfn f() {}\n"), []);
    }

    #[test]
    fn what_has_docs_is_found_in_any_place_that_clippy_reads() {
        let text = "//! file_docs\nstruct S {\n    /// field_docs\n    a: u8,\n}\nenum E {\n    /// variant_docs\n    A,\n}\nfn f() {\n    /// let_docs\n    let _x = 1;\n}\nmod m {\n    //! inner_docs\n}\n";
        assert_eq!(places(Lint::DocMarkdown, text), [(1, 5), (3, 9), (7, 9), (11, 9), (15, 9)]);
    }

    #[test]
    fn places_are_in_the_file_between_attributes_comments_and_in_a_block_comment() {
        let text = "/// a foo_bar\n#[inline]\n// plain\n/// - b\n/// lazy_x\nfn f() {}\n/**\n * - a\n * lazy\n */\nfn g() {}\n";
        assert_eq!(places(Lint::DocMarkdown, text), [(1, 7), (5, 5)]);
        assert_eq!(places(Lint::DocLazyContinuation, text), [(5, 5), (9, 4)]);
    }

    /// clippy 1.100.1 (2026-12-21): under `#[tracing::instrument]` the docs are read, but the lints of a list's lines say nothing.
    #[test]
    fn the_lints_of_a_lists_lines_are_silent_under_an_attribute_macro() {
        let under = |attr: &str, lint| places(lint, &format!("/// - a list\n/// lazy\n///     over\n{attr}fn f() {{}}\n"));
        assert_eq!(under("", Lint::DocLazyContinuation), [(2, 5)]);
        assert_eq!(under("", Lint::DocOverindentedListItems), [(3, 5)]);
        for attr in ["#[instrument]\n", "#[tracing::instrument(level = \"debug\")]\n", "#[tokio::test]\n", "#[async_trait]\n"] {
            assert_eq!(under(attr, Lint::DocLazyContinuation), [], "{attr}");
            assert_eq!(under(attr, Lint::DocOverindentedListItems), [], "{attr}");
        }
        // The others are read, as they are where the macro keeps the docs.
        assert_eq!(places(Lint::DocMarkdown, "/// foo_bar\n#[instrument]\nfn f() {}\n"), [(1, 5)]);
    }

    #[test]
    fn docs_with_a_macro_or_that_are_hidden_are_not_read() {
        for text in [
            "#[doc = concat!(\"foo_bar\")]\nfn f() {}\n",
            "/// foo_bar\n#[doc = include_str!(\"x\")]\nfn f() {}\n",
            "/// foo_bar\n#[cfg_attr(test, doc = \"x\")]\nfn f() {}\n",
            "/// foo_bar\n#[doc(hidden)]\nfn f() {}\n",
            "/// foo_bar\n#[cfg_attr(test, doc(hidden))]\nfn f() {}\n",
            "///! foo_bar\nfn f() {}\n",
            "/// foo_bar\n#[some::attribute_macro]\nfn f() {}\n",
        ] {
            assert_eq!(places(Lint::DocMarkdown, text), [], "{text}");
        }
        assert_eq!(places(Lint::DocMarkdown, "/// foo_bar\n#[doc(alias = \"x\")]\nfn f() {}\n"), [(1, 5)]);
        // A `cfg_attr` that is settled and off is no attribute, and one that is on is.
        assert_eq!(places(Lint::DocMarkdown, "/// foo_bar\n#[cfg_attr(docsrs, doc(hidden))]\nfn f() {}\n"), [(1, 5)]);
        assert_eq!(places(Lint::DocMarkdown, "/// foo_bar\n#[cfg_attr(not(docsrs), doc(hidden))]\nfn f() {}\n"), []);
    }

    /// Each place is real clippy 1.101.0's (2027-01-02), and so are those that have none.
    #[test]
    fn a_doc_attribute_is_read_as_a_comment_is() {
        let at = |text: &str| places(Lint::DocMarkdown, &format!("{text}\nfn f() {{}}\n"));
        assert_eq!(at("#[doc = \"only foo_bar\"]"), [(1, 15)]);
        assert_eq!(at("/// com foo_bar\n#[doc = \"att foo_baz\"]"), [(1, 9), (2, 14)]);
        assert_eq!(at("#[doc = r#\"raw foo_bar\nsecond foo_baz\"#]\n#[doc = \"third foo_bar\"]"), [(1, 16), (2, 8), (3, 16)]);
        assert_eq!(at("#[cfg_attr(all(), doc = \"foo_bar here\")]"), [(1, 26)]);
        assert_eq!(places(Lint::DocMarkdown, "mod m {\n    #![doc = \"inn foo_bar\"]\n}\n"), [(2, 19)]);
        // A text that isn't in the source as it is, because of an escape or as it is there twice, has no place.
        assert_eq!(at("#[doc = \"esc \\t foo_baz\\nnext foo_qux\"]"), [(1, 31)]);
        assert_eq!(at("#[doc = \"foo_bar\\nfoo_bar\"]"), []);
        // Backticks without a pair are then at the start of the docs.
        assert_eq!(at("#[doc = \"a ` b\"]"), [(1, 10)]);
        assert_eq!(at("/// x\n#[doc = \"a ` \\\" b\"]"), [(1, 1)]);
        assert_eq!(places(Lint::EmptyDocs, "#[doc = \"\"]\nfn f() {}\n"), [(1, 9)]);
        assert_eq!(places(Lint::EmptyDocs, "///\n#[doc = \" \"]\nfn f() {}\n"), [(1, 1)]);
        assert_eq!(places(Lint::DocOverindentedListItems, "#[doc = r\"- item\nlazy\n      over\"]\nfn f() {}\n"), [(3, 1)]);
        assert_eq!(places(Lint::DocBrokenLink, "#[doc = r\"[a](b\nc)\"]\nfn f() {}\n"), [(1, 11)]);
    }

    #[test]
    fn a_doc_attribute_of_several_lines_has_its_places_with_crlf_too() {
        let text = "#[doc = \"one\r\ntwo foo_bar\"]\r\n#[doc = r\"[a](b\r\nc) foo_baz\"]\r\nfn f() {}\r\n";
        assert_eq!(places(Lint::DocMarkdown, text), [(2, 5), (4, 4)]);
        assert_eq!(places(Lint::DocBrokenLink, text), [(3, 11)]);
    }

    #[test]
    fn a_helper_of_a_derive_is_no_attribute_macro() {
        let text = |attrs: &str| format!("/// foo_bar\n{attrs}\nstruct S;\n");
        assert_eq!(places(Lint::DocMarkdown, &text("#[derive(Debug, Serialize)]\n#[serde(rename_all = \"snake_case\")]")), [(1, 5)]);
        assert_eq!(places(Lint::DocMarkdown, &text("#[derive(serde::Deserialize)]\n#[serde(default)]")), [(1, 5)]);
        // Without its derive it may be a macro that changes the docs.
        assert_eq!(places(Lint::DocMarkdown, &text("#[derive(Debug)]\n#[serde(default)]")), []);
        assert_eq!(places(Lint::DocMarkdown, &text("#[derive(Serialize)]\n#[unknown(x)]")), []);
        assert_eq!(places(Lint::DocMarkdown, "/// foo_bar\n#[tokio::test]\nasync fn f() {}\n"), [(1, 5)]);
        assert_eq!(places(Lint::DocMarkdown, "/// foo_bar\n#[tokio::other]\nasync fn f() {}\n"), []);
        assert_eq!(places(Lint::DocMarkdown, "/// foo_bar\n#[instrument(level = \"trace\")]\nfn f() {}\n"), [(1, 5)]);
        assert_eq!(places(Lint::DocMarkdown, "/// foo_bar\n#[cfg_attr(feature = \"x\", no_panic)]\nfn f() {}\n"), [(1, 5)]);
        assert_eq!(
            places(Lint::DocMarkdown, "/// foo_bar\n#[cfg_attr(feature = \"x\", derive(uniffi::Error), uniffi(flat_error))]\nenum E {}\n"),
            [(1, 5)]
        );
        assert_eq!(places(Lint::DocMarkdown, "/// foo_bar\n#[cfg_attr(feature = \"x\", other)]\nfn f() {}\n"), []);
    }

    #[test]
    fn an_allow_on_the_item_or_a_module_around_it_is_the_level_of_its_docs() {
        assert_eq!(places(Lint::DocMarkdown, "#[allow(clippy::doc_markdown)]\n/// foo_bar\nfn f() {}\n"), []);
        assert_eq!(places(Lint::DocMarkdown, "#[allow(clippy::doc_markdown)]\nmod m {\n    /// foo_bar\n    fn f() {}\n}\n"), []);
        // The docs inside a function are the function's.
        assert_eq!(places(Lint::DocMarkdown, "#[allow(clippy::doc_markdown)]\nfn f() {\n    //! foo_bar\n}\n"), []);
        assert_eq!(places(Lint::DocMarkdown, "mod m {\n    //! foo_bar\n    #![allow(clippy::doc_markdown)]\n}\n"), []);
    }

    #[test]
    fn a_tab_in_a_line_of_a_list_changes_nothing() {
        assert_eq!(places(Lint::DocLazyContinuation, "/// - item\t\n/// lazy\nfn f() {}\n"), [(2, 5)]);
        assert_eq!(places(Lint::DocLazyContinuation, "/// - item\n/// \tlazy\nfn f() {}\n"), [(2, 5)]);
    }

    #[test]
    fn crlf_line_ends_give_the_same_places() {
        let text = "/// - item\r\n/// lazy_x\r\nfn f() {}\r\n";
        assert_eq!(places(Lint::DocLazyContinuation, text), [(2, 5)]);
        assert_eq!(places(Lint::DocMarkdown, text), [(2, 5)]);
    }
}
