//! `missing_safety_doc`, ported from clippy 1.100.1's `doc/mod.rs` and `doc/missing_headers.rs`: an unsafe function
//! or trait whose docs have no `# Safety` heading.
//!
//! An unsafe trait is a finding wherever it is. A function, a trait's method or a method of an inherent `impl` is
//! one only when the crate exports it ([`crate::names`]) and no item around it is `#[doc(hidden)]`, unless
//! `check-private-items` is on. Clippy also looks at unsafe fields, which the pinned compiler doesn't accept.

use crate::builds::Having;
use crate::cfg::{self, MaybeSet};
use crate::krate::Crate;
use crate::modtree::squeeze;
use crate::names::Names;
use crate::outline::{At, Attrs, Item, Meta, Undocumented};
use crate::{Config, Finding, Lint};
use pulldown_cmark::{BrokenLink, CowStr, Event, Options, Parser, Tag, TagEnd};
use ra_ap_syntax::ast::{self, AttrKind};
use ra_ap_syntax::{AstNode, AstToken, NodeOrToken};
use serde::{Deserialize, Serialize};
use std::cell::LazyCell;
use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};

/// How a piece of documentation is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Kind {
    Line,
    Block,
    /// `#[doc = ".."]`
    Raw,
}

/// One doc comment or `#[doc = ..]`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Piece {
    Text(Kind, String),
    /// `#[doc = include_str!("..")]`, relative to the file's directory.
    Include(String),
}

/// A piece, and the predicate of the `cfg_attr` around it when a clippy run doesn't settle it.
type Conditional = (Option<String>, Piece);

/// Docs that have no safety section, as far as their file says: the pieces, when some of them are in other files.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Docs(Vec<Conditional>);

impl Docs {
    /// Whether there is no safety section, reading the included files; one that can't be read may have it. `may` are the names of other
    /// tools that something in the package may set.
    fn missing(&self, file: &Path, may: &MaybeSet, read: &dyn Fn(&Path) -> Option<String>) -> bool {
        let dir = file.parent().unwrap_or(Path::new(""));
        let texts = self.0.iter().map(|(when, piece)| {
            let (kind, text) = match piece {
                Piece::Text(kind, text) => (*kind, text.clone()),
                Piece::Include(path) => (Kind::Raw, read(&dir.join(path))?),
            };
            Some((when.as_deref(), kind, text))
        });
        self.0.is_empty() || texts.collect::<Option<Vec<_>>>().is_some_and(|texts| !may_have_section(&texts, may))
    }
}

/// Whether a build may have a safety section in the docs `texts`, each with the predicate that it is under: one that has some of the
/// predicates and lacks the others, unless no build can. Too many to try may have it.
fn may_have_section(texts: &[(Option<&str>, Kind, String)], may: &MaybeSet) -> bool {
    let predicates: BTreeSet<&str> = texts.iter().filter_map(|(when, ..)| *when).collect();
    let predicates: Vec<&str> = predicates.into_iter().collect();
    let has_section = |build: u32| {
        let is_on = |when: &str| predicates.iter().position(|p| *p == when).is_some_and(|i| build >> i & 1 == 1);
        let there = texts.iter().filter(|(when, ..)| when.is_none_or(is_on));
        has_safety_heading(&markdown(there.map(|(_, kind, text)| (*kind, text.clone())).collect()))
    };
    // `a` and `not(a)` are never both off.
    let is_possible = |build: u32| {
        let each = predicates.iter().enumerate().map(|(i, p)| if build >> i & 1 == 1 { (*p).to_string() } else { format!("not({p})") });
        cfg::together(each.collect::<Vec<_>>().iter().map(String::as_str), may) != Some(false)
    };
    predicates.len() > MOST_CONDITIONAL || (0..1 << predicates.len()).any(|build| has_section(build) && is_possible(build))
}

/// Docs under more predicates than this are too many to try: 2^4 builds.
const MOST_CONDITIONAL: usize = 4;

/// The docs of an item with these attributes; `None` when they have a safety section, may have one that nagz
/// can't see, or are ones clippy doesn't judge. `may` are the names that the `metas` were read with.
pub(crate) fn docs(metas: &[Meta], may: &MaybeSet) -> Option<Docs> {
    let mut pieces: Vec<Conditional> = Vec::new();
    for meta in metas {
        match meta {
            Meta::Doc(comment) => {
                let outer = comment.doc_kind() == Some(AttrKind::Outer);
                // `///!`: `suspicious_doc_comments` takes it for a mistaken `//!`, and nothing else is checked.
                if outer && comment.text().starts_with('!') {
                    return None;
                }
                let kind = if comment.shape().is_block() { Kind::Block } else { Kind::Line };
                pieces.push((None, Piece::Text(kind, comment.text().replace("\r\n", "\n").trim_end_matches('\r').to_string())));
            }
            Meta::Attr(when, ast::Meta::KeyValueMeta(kv)) if kv.path().is_some_and(|p| p.syntax().text() == "doc") => {
                pieces.push((when.clone(), doc_value(&kv.expr()?)?));
            }
            Meta::Attr(_, ast::Meta::TokenTreeMeta(m)) if m.path().is_some_and(|p| p.syntax().text() == "doc") => {
                let list = squeeze(m.token_tree()?.syntax());
                if cfg::split(list.trim_start_matches('(').trim_end_matches(')')).contains(&"hidden") {
                    return None;
                }
            }
            Meta::Attr(..) => {}
        }
    }
    if pieces.iter().any(|(_, p)| matches!(p, Piece::Include(_))) {
        return Some(Docs(pieces));
    }
    let texts = pieces
        .iter()
        .filter_map(|(when, p)| if let Piece::Text(kind, text) = p { Some((when.as_deref(), *kind, text.clone())) } else { None });
    (!may_have_section(&texts.collect::<Vec<_>>(), may)).then(Docs::default)
}

/// The value of a `#[doc = ..]`: a string, `include_str!` of one or `concat!` of some. `None` for another macro's.
fn doc_value(e: &ast::Expr) -> Option<Piece> {
    if let Some(text) = string(e) {
        return Some(Piece::Text(Kind::Raw, text));
    }
    let ast::Expr::MacroExpr(m) = e else { return None };
    let call = m.macro_call()?;
    let texts = strings(&call.token_tree()?)?;
    match (call.path()?.segment()?.name_ref()?.text().to_string().as_str(), texts.as_slice()) {
        ("include_str", [path]) => Some(Piece::Include(path.clone())),
        ("concat", texts) => Some(Piece::Text(Kind::Raw, texts.concat())),
        _ => None,
    }
}

/// A macro call's arguments when they are strings and nothing else.
fn strings(arguments: &ast::TokenTree) -> Option<Vec<String>> {
    let mut out = Vec::new();
    for token in arguments.syntax().descendants_with_tokens().filter_map(NodeOrToken::into_token) {
        if let Some(s) = ast::String::cast(token.clone()) {
            out.push(s.value().ok()?.into_owned());
        } else if !matches!(token.text(), "(" | ")" | "[" | "]" | "{" | "}" | ",") && !token.kind().is_trivia() {
            return None;
        }
    }
    Some(out)
}

fn string(e: &ast::Expr) -> Option<String> {
    let ast::Expr::Literal(lit) = e else { return None };
    let ast::LiteralKind::String(s) = lit.kind() else { return None };
    Some(s.value().ok()?.into_owned())
}

/// rustc's `attrs_to_doc_fragments` and `add_doc_fragment`: the pieces as one markdown text.
pub(crate) fn markdown(mut pieces: Vec<(Kind, String)>) -> String {
    for (kind, text) in &mut pieces {
        if let Some(clean) = beautify(text, *kind == Kind::Block) {
            *text = clean;
        }
    }
    let sugared = |k: Kind| k != Kind::Raw;
    // rustc compares the spans of raw pieces too, so two of them always differ.
    let mixed = pieces.windows(2).any(|w| w[0].0 != w[1].0 || w[0].0 == Kind::Raw) && pieces.iter().any(|(k, _)| sugared(*k));
    let add = usize::from(mixed);
    let blank = |line: &str| line.chars().all(char::is_whitespace);
    let indent_of = |line: &str| line.chars().take_while(|c| matches!(c, ' ' | '\t')).count();
    let least = pieces
        .iter()
        .filter_map(|(kind, text)| {
            let least = text.lines().filter(|l| !blank(l)).map(indent_of).min()?;
            Some(least + if sugared(*kind) { 0 } else { add })
        })
        .min()
        .unwrap_or(0);
    let mut out = String::new();
    for (kind, text) in &pieces {
        if text.is_empty() {
            out.push('\n');
            continue;
        }
        let indent = if !sugared(*kind) && least > 0 { least - add } else { least };
        for line in text.lines() {
            out.push_str(if blank(line) { line } else { line.get(indent..).unwrap_or(line) });
            out.push('\n');
        }
    }
    out.pop();
    out
}

/// rustc's `beautify_doc_string`: a comment of several lines without its frame of stars. `None` for no change.
pub(crate) fn beautify(text: &str, block: bool) -> Option<String> {
    if !text.contains('\n') {
        return None;
    }
    let stars = |line: &str| line.chars().all(|c| c == '*');
    let mut lines: Vec<&str> = text.lines().collect();
    let mut changed = false;
    let from = usize::from(lines.first().is_some_and(|l| stars(l)));
    let mut to = lines.len();
    if to > from && !lines[to - 1].is_empty() && stars(lines[to - 1]) {
        to -= 1;
    }
    if from != 0 || to != lines.len() {
        changed = true;
        lines = lines[from..to].to_vec();
    }
    if let Some(frame) = frame(&lines, block) {
        changed = true;
        for line in &mut lines {
            if let Some(rest) = line.strip_prefix(&frame) {
                let star = block && (rest == "*" || rest.starts_with("* ") || rest.starts_with("**"));
                *line = if star { &rest[1..] } else { rest };
            }
        }
    }
    changed.then(|| lines.join("\n"))
}

/// rustc's `get_horizontal_trim`: what is before the star that every line has in one column.
fn frame(lines: &[&str], block: bool) -> Option<String> {
    let mut lines = lines;
    if block {
        let first = lines.first().map_or(0, |l| usize::from(!l.trim_start().starts_with('*')));
        lines = &lines[first..];
        while let [first, rest @ ..] = lines
            && first.trim().is_empty()
        {
            lines = rest;
        }
        while let [rest @ .., last] = lines
            && last.trim().is_empty()
        {
            lines = rest;
        }
    }
    let mut column = usize::MAX;
    for line in lines {
        for (j, c) in line.chars().enumerate() {
            if j > column || !"* \t".contains(c) {
                return None;
            }
            if c == '*' {
                if column == usize::MAX {
                    column = j;
                } else if column != j {
                    return None;
                }
                break;
            }
        }
        if column >= line.len() {
            return None;
        }
    }
    Some(lines.first()?[..column].to_string())
}

/// Whether `text` has a word that a safety section's heading has: `Safety`, `SAFETY` or `Implementation safety`.
pub(crate) fn names_safety(text: &str) -> bool {
    text.contains("SAFETY")
        || text.match_indices("afety").any(|(at, _)| text[..at].ends_with('S') || text[..at].ends_with("Implementation s"))
}

/// Clippy's `check_doc`, for the one header: a heading with a text that is `Safety`.
pub(crate) fn has_safety_heading(doc: &str) -> bool {
    // Nearly every item has no such word, and the parse costs more.
    names_safety(doc) && has_a(doc, |text| matches!(text, "Safety" | "SAFETY" | "Implementation safety" | "Implementation Safety"))
}

/// [`has_safety_heading`] for a heading with the text `name`.
pub(crate) fn has_heading(doc: &str, name: &str) -> bool {
    doc.contains(name) && has_a(doc, |text| text == name)
}

/// Whether `doc` has a heading with a text that `wanted` is true of.
fn has_a(doc: &str, wanted: impl Fn(&str) -> bool) -> bool {
    let options = Options::ENABLE_TABLES | Options::ENABLE_FOOTNOTES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let mut fake = |_: BrokenLink<'_>| Some((CowStr::from("fake"), CowStr::from("fake")));
    let (mut heading, mut code, mut unbalanced, mut link) = (false, false, false, None);
    for (event, range) in Parser::new_with_broken_link_callback(doc, options, Some(&mut fake)).into_offset_iter() {
        match event {
            Event::Start(Tag::CodeBlock(_)) => code = true,
            Event::End(TagEnd::CodeBlock) => code = false,
            Event::Start(Tag::Link { dest_url, .. }) => link = Some(dest_url),
            Event::End(TagEnd::Link) => link = None,
            Event::Start(Tag::Heading { .. }) => (heading, unbalanced) = (true, false),
            Event::Start(Tag::Paragraph | Tag::Item) => unbalanced = false,
            Event::End(TagEnd::Heading(_)) => heading = false,
            Event::Text(text) => {
                let before = |i: usize| (range.start + i).checked_sub(1).and_then(|b| doc.as_bytes().get(b));
                unbalanced |= text.contains('`')
                    && !code
                    && doc[range.clone()].bytes().enumerate().any(|(i, c)| c == b'`' && before(i) != Some(&b'\\'));
                let skipped = link.as_ref() == Some(&text) || unbalanced;
                if heading && !skipped && wanted(text.trim()) {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

const FUNCTION: &str = "unsafe function's docs are missing a `# Safety` section";

/// A place that may be a finding, as one crate has it.
pub(crate) struct Site {
    file: PathBuf,
    at: At,
    /// Whether a build of the crate has it or may.
    has: bool,
    /// One for each level that the crate gives it.
    findings: Vec<Finding>,
}

/// The findings among the `sites` of every crate, with their files. A crate that leaves out what another has says nothing
/// of it ([`crate::builds`]).
pub(crate) fn settle(sites: Vec<Site>) -> Vec<(PathBuf, Finding)> {
    let some_crate: HashSet<(PathBuf, At)> = sites.iter().filter(|s| s.has).map(|s| (s.file.clone(), s.at)).collect();
    let sites = sites.into_iter().filter(|s| s.has || !some_crate.contains(&(s.file.clone(), s.at)));
    sites.flat_map(|s| s.findings.into_iter().map(move |f| (s.file.clone(), f))).collect()
}

/// Every place in a crate that may be a finding.
pub(crate) fn check(krate: &Crate<'_>, config: &Config, read: &dyn Fn(&Path) -> Option<String>, out: &mut Vec<Site>) {
    // Resolving names costs more than the rest, so only when a finding depends on it.
    let names = std::cell::OnceCell::new();
    let names = || names.get_or_init(|| Names::new(krate));
    let exported = |module: usize, item: usize| names().exported(module, item);
    for (at, module) in krate.modules.iter().enumerate() {
        // `looked_at` says whether clippy looks there.
        let mut site = |u: &Undocumented, between: &Attrs, message: &str, looked_at: &dyn Fn() -> bool| {
            let attrs = between.then(&u.attrs);
            let only_tests = module.attrs.test || attrs.test;
            let cfgs: Vec<&str> = module.attrs.cfg.iter().chain(&attrs.cfg).map(String::as_str).collect();
            let having = Having::of(krate.builds, only_tests, cfgs.iter().copied(), &config.features);
            let levels: Vec<&str> = module.attrs.levels.iter().chain(&attrs.levels).map(String::as_str).collect();
            let (builds, above) = krate.may_have(module);
            let levels = config.levels_at(
                Lint::MissingSafetyDoc,
                &config.not_left_out(builds, having.count(having.any()), &cfgs[above..]),
                &cfgs,
                &levels,
            );
            crate::work::found(Lint::MissingSafetyDoc);
            let found = !levels.is_empty() && looked_at() && u.docs.missing(module.file, &krate.may_be_set, read);
            let At { line, column } = u.at;
            let finding = |level| Finding { lint: Lint::MissingSafetyDoc, level, line, column, message: message.into(), suggestion: None };
            let findings = levels.into_iter().filter(|_| found).map(finding).collect();
            out.push(Site { file: module.file.to_path_buf(), at: u.at, has: having.any(), findings });
        };
        let private = config.check_private_items;
        for (i, item) in module.items.iter().enumerate() {
            let none = Attrs::default();
            match item {
                Item::Fn { undocumented: Some(u), .. } => {
                    site(u, &none, FUNCTION, &|| private || (u.public && !module.attrs.hidden && exported(at, i)));
                }
                Item::Trait { undocumented, methods, attrs, .. } => {
                    if let Some(u) = undocumented {
                        site(u, &none, "docs for unsafe trait missing `# Safety` section", &|| true);
                    }
                    let reached = || private || (!module.attrs.hidden && !attrs.hidden && exported(at, i));
                    for u in methods {
                        site(u, attrs, FUNCTION, &reached);
                    }
                }
                Item::Impl { of, attrs, methods } => {
                    let reached = LazyCell::new(|| {
                        !module.attrs.hidden && !attrs.hidden && names().types(at, of).iter().any(|&(m, i)| exported(m, i))
                    });
                    for u in methods {
                        site(u, attrs, FUNCTION, &|| private || (u.public && *reached));
                    }
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crate_lints::tests::found;
    use crate::lint_source;

    fn lines(text: &str) -> Vec<u32> {
        lint_source(text, &Config::default()).into_iter().filter(|f| f.lint == Lint::MissingSafetyDoc).map(|f| f.line).collect()
    }

    /// Whether a function with these docs is a finding.
    fn missing(docs: &str) -> bool {
        !lines(&format!("{docs}\npub unsafe fn f() {{}}\n")).is_empty()
    }

    #[test]
    fn a_heading_that_is_exactly_one_of_clippy_s_four_documents() {
        for heading in ["Safety", "SAFETY", "Implementation safety", "Implementation Safety"] {
            assert!(!missing(&format!("/// # {heading}")), "{heading}");
        }
        for heading in ["safety", "Safety:", "Safety & more", "[Safety](Safety)", "Implementation SAFETY"] {
            assert!(missing(&format!("/// # {heading}")), "{heading}");
        }
        assert!(!missing("/// Safety\n/// ------"));
        assert!(missing("/// **Safety**"));
        assert!(missing("/// ```text\n/// # Safety\n/// ```"));
        assert!(missing(""));
    }

    #[test]
    fn docs_are_put_together_as_rustdoc_does() {
        assert!(!missing("/**\n * a\n *\n * # Safety\n */"));
        assert!(!missing("/// a\r\n///\r\n/// # Safety\r"));
        assert!(!missing("#[doc = \" a\\n\\n # Safety\"]"));
        // With a comment beside it, an attribute counts as one space in.
        assert!(!missing("///     a\n///\n///     # Safety"));
        assert!(missing("///     # Safety\n#[doc = \"a\"]"));
        assert!(!missing("///\n///     # Safety\n/// "));
    }

    #[test]
    fn docs_that_nagz_can_t_read_may_have_the_section() {
        assert!(!missing("#[doc = my_docs!()]"));
        assert!(!missing("#[doc = include_str!(\"gone.md\")]"));
        assert!(!missing("#[cfg_attr(unix, doc = my_docs!())]"));
        assert!(!missing("#[cfg_attr(unix, doc = \"# Safety\")]"));
        assert!(missing("#[cfg_attr(docsrs, doc = \"# Safety\")]"));
        assert!(!missing("#[cfg_attr(not(docsrs), doc(hidden))]"));
        assert!(missing("#[cfg_attr(docsrs, doc(hidden))]"));
    }

    /// As real clippy 1.100.1 has it with `docsrs` set and without it (2026-12-26): it reports in both what is a finding here.
    #[test]
    fn docs_under_a_cfg_count_where_a_build_may_have_the_section() {
        assert!(missing("#[cfg_attr(unix, doc = \"text\")]"));
        assert!(missing("/// Doc.\n#[cfg_attr(unix, doc = \"text\")]\n#[cfg_attr(windows, doc = \"more\")]"));
        assert!(!missing("/// # Safety\n/// x\n#[cfg_attr(unix, doc = \"text\")]"));
        // One part makes the other code, or no code.
        assert!(!missing("#[cfg_attr(unix, doc = \"```\")]\n/// # Safety"));
        let after_a_fence = |cfg: &str| format!("/// ```\n#[cfg_attr(unix, doc = \"```\")]\n#[cfg_attr({cfg}, doc = \"# Safety\")]");
        assert!(!missing(&after_a_fence("test")));
        // No target is both.
        assert!(missing(&after_a_fence("windows")));
        // Each build has one of the two fences, or a fence wherever it has the heading.
        let fenced =
            |a: &str, b: &str| format!("#[cfg_attr({a}, doc = \"```\")]\n#[cfg_attr({b}, doc = \"```ignore\")]\n/// # Safety\n/// ```");
        assert!(missing(&fenced("unix", "not(unix)")));
        assert!(!missing(&fenced("unix", "windows")));
        let in_a_fence = |a: &str, b: &str| format!("#[cfg_attr({a}, doc = \"```\")]\n#[cfg_attr({b}, doc = \"# Safety\")]");
        assert!(missing(&in_a_fence("unix", "all(unix, test)")));
        assert!(!missing(&in_a_fence("all(unix, test)", "unix")));
        // Too many to try.
        let under =
            |predicates: usize| (0..predicates).map(|i| format!("#[cfg_attr(feature = \"{i}\", doc = \"text\")]\n")).collect::<String>();
        assert!(missing(&under(MOST_CONDITIONAL)) && !missing(&under(MOST_CONDITIONAL + 1)));
        // Under one predicate, each part is there or none is.
        assert!(missing(&"#[cfg_attr(unix, doc = \"text\")]\n".repeat(20)));
    }

    #[test]
    fn a_safe_function_with_target_features_is_unsafe_to_clippy() {
        assert_eq!(lines("#[target_feature(enable = \"neon\")]\npub fn f() {}\n"), [2]);
        assert_eq!(lines("#[target_feature(enable = \"neon\")]\nfn f() {}\n"), [0; 0]);
    }

    #[test]
    fn check_private_items_takes_what_the_crate_keeps_too() {
        let text = "unsafe fn f() {}\nstruct S;\nimpl S {\n    unsafe fn f() {}\n}\n#[doc(hidden)]\nmod m {\n    pub unsafe fn f() {}\n}\nfn b() {\n    unsafe fn f() {}\n}\n";
        assert_eq!(lines(text), [0; 0]);
        let mut config = Config::default();
        config.set(Lint::DeadCode, crate::Level::Allow);
        config.apply_clippy_toml("check-private-items = true\n").expect("a valid file");
        assert_eq!(lint_source(text, &config).iter().map(|f| f.line).collect::<Vec<_>>(), [1, 4, 8, 11]);
    }

    #[test]
    fn a_re_export_in_another_file_makes_the_finding() {
        let of = |lib: &str| {
            let a = "mod b;\npub use b::f;\npub unsafe fn g() {}\n";
            let b = "pub unsafe fn f() {}\npub struct S;\nimpl S {\n    pub unsafe fn m() {}\n}\n";
            found(&[("src/lib.rs", lib), ("src/a.rs", a), ("src/a/b.rs", b)], Lint::MissingSafetyDoc)
        };
        assert_eq!(of("mod a;\n"), [""; 0]);
        assert_eq!(of("pub mod a;\n"), ["src/a/b.rs:1", "src/a.rs:3"]);
        assert_eq!(of("mod a;\npub use a::f as x;\n"), ["src/a/b.rs:1"]);
        assert_eq!(of("#[doc(hidden)]\npub mod a;\n"), [""; 0]);
    }

    #[test]
    fn globs_that_name_each_other_end() {
        let text = "mod a { pub use super::b::*; pub unsafe fn f() {} }\nmod b { pub use super::a::*; pub unsafe fn g() {} }\npub use a::*;\nuse x as y;\nuse y as x;\npub use x::z;\n";
        assert_eq!(lines(text), [1, 2]);
    }
}
