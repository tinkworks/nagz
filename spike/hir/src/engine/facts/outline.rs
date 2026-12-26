//! What the text of one file says, with no types: its items as [`Unit`]s, each with fingerprints of its tokens, the names it
//! defines and the names it mentions. An edit is compared with the index by these alone, so a check needs no rust-analyzer
//! database, and white space and comments change nothing.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::{DefaultHasher, Hash, Hasher};

use super::silent::silent;
use ra_ap_syntax::ast::{self, HasAttrs, HasModuleItem, HasName, HasVisibility};
use ra_ap_syntax::{AstNode, AstToken, Edition, SourceFile, SyntaxKind, SyntaxNode, SyntaxToken, TextRange, TextSize};

/// 128 bits of SipHash with fixed keys: two runs of one binary agree, and the index's key has the binary.
pub fn hash(parts: impl IntoIterator<Item = impl AsRef<[u8]>>) -> u128 {
    let (mut a, mut b) = (DefaultHasher::new(), DefaultHasher::new());
    1u8.hash(&mut b);
    for part in parts {
        part.as_ref().hash(&mut a);
        part.as_ref().hash(&mut b);
    }
    u128::from(a.finish()) << 64 | u128::from(b.finish())
}

/// What an item is, as far as a change of it goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(u8)]
pub enum Kind {
    /// A function that isn't in an `impl` or a trait.
    Fn,
    /// One in an `impl` or a trait, found by a method call or `Type::name`.
    Assoc,
    /// A struct, an enum or a union.
    Adt,
    Alias,
    /// A constant or a static.
    Const,
    Trait,
    Impl,
    /// A `use` of one name.
    Use,
    /// `use path::*`.
    Glob,
    MacroRules,
    /// Anything whose items only expansion shows: a macro call among the items, `extern { .. }`, an unknown item.
    Opaque,
    /// `mod name;`
    Mod,
}

impl Kind {
    pub const ALL: [Kind; 12] = [
        Kind::Fn,
        Kind::Assoc,
        Kind::Adt,
        Kind::Alias,
        Kind::Const,
        Kind::Trait,
        Kind::Impl,
        Kind::Use,
        Kind::Glob,
        Kind::MacroRules,
        Kind::Opaque,
        Kind::Mod,
    ];
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unit {
    pub kind: Kind,
    /// Which item of its file it is: the modules and the `impl` around it, its kind, its name, and a number if that isn't enough.
    pub key: String,
    /// Where it starts in its file. Not compared.
    pub start: u32,
    /// The fingerprint of its tokens that others can see, with the `cfg`s around it.
    pub sig: u128,
    /// The fingerprint of its body, 0 if it has none.
    pub body: u128,
    /// What others see depends on the body: `impl Trait` it returns, a `const fn`.
    pub leaks: bool,
    /// Whether it is visible only where it is written and in the modules below: a `use` that isn't `pub`.
    pub private: bool,
    /// The inline modules around it, `a::b::`.
    pub inside: String,
    /// The names that a path can find it by. For [`Kind::Assoc`], its own name.
    pub defines: Vec<String>,
    /// Whose it is: the names in the header of the `impl`, or the trait's name.
    pub owners: Vec<String>,
    /// For an `impl`, the names in its self type.
    pub self_type: Vec<String>,
    /// Every name in what `sig` covers that a path can find an item by. Not a field's or a parameter's.
    pub mentions: Vec<String>,
    /// The same in the body. For an `impl`, in what else than its header's types it says: its bounds, its types and constants.
    /// For a trait, in all but its functions.
    pub body_mentions: Vec<String>,
    /// Those of the mentions, in the signature or the body, that stand alone or begin a path: only what the file has or imports.
    pub bare: Vec<String>,
    /// Those further on in a path, with what comes before them: `a::b N` for `a::b::N`.
    pub rooted: Vec<String>,
    /// Whether its names can be read elsewhere, or be more than its paths say: a macro's, a string's, an import in a body.
    pub loose: bool,
    /// What comes right before a name in the paths of the signature: `S` for `S::Out`, nothing for `<S as T>::Out`. Where it is a
    /// type, the signature says what an `impl` of it does.
    pub through: Vec<String>,
    /// For what is in an `impl`: whether its self type is written with names alone. A path, a projection or a macro there can be
    /// any type, whatever names are in it.
    pub plain: bool,
    /// Whether it is a `const fn`: its value can be a type's size.
    pub constant: bool,
    /// The names after a dot, in the signature's constants too: methods and fields, which no path finds.
    pub dotted: Vec<String>,
    /// Whether no lint can fire in it, by its text alone, and the names that must be std's macros for that ([`silent`]).
    pub silent: Option<Vec<String>>,
}

/// `mod name;`: which files it can load, and whether it can hide or rename what is in them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModDecl {
    pub files: Vec<String>,
    pub start: u32,
    pub by_path: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Outline {
    pub text: u128,
    /// Its inner attributes, but for lint levels and docs.
    pub attributes: u128,
    pub units: Vec<Unit>,
    pub mods: Vec<ModDecl>,
    /// The files that `include!`, `include_str!` and `include_bytes!` name by a literal, with the unit they are in.
    pub includes: Vec<(String, u32)>,
}

pub fn parse(text: &str) -> SourceFile {
    SourceFile::parse(text, Edition::CURRENT).tree()
}

fn trivia(token: &SyntaxToken) -> bool {
    use SyntaxKind::{COMMENT, INNER_DOC_COMMENT, OUTER_DOC_COMMENT, WHITESPACE};
    matches!(token.kind(), WHITESPACE | COMMENT | OUTER_DOC_COMMENT | INNER_DOC_COMMENT)
}

pub(super) fn tokens(node: &SyntaxNode) -> impl Iterator<Item = SyntaxToken> {
    node.descendants_with_tokens().filter_map(|e| e.into_token()).filter(|t| !trivia(t))
}

fn fingerprint(tokens: impl Iterator<Item = SyntaxToken>) -> u128 {
    hash(tokens.map(|t| t.text().to_owned()))
}

/// Whether an attribute only sets lint levels or documents: no type depends on it.
fn only_levels(meta: &ast::Meta) -> bool {
    let named = |path: Option<ast::Path>| {
        path.is_some_and(|p| matches!(&*p.syntax().text().to_string(), "allow" | "expect" | "warn" | "deny" | "forbid" | "doc"))
    };
    match meta {
        ast::Meta::CfgAttrMeta(cfg) => cfg.metas().all(|m| only_levels(&m)),
        ast::Meta::KeyValueMeta(m) => named(m.path()),
        ast::Meta::TokenTreeMeta(m) => named(m.path()),
        ast::Meta::PathMeta(m) => named(m.path()),
        _ => false,
    }
}

fn attributes(node: &impl HasAttrs) -> u128 {
    let kept = node.attrs().filter(|a| !a.meta().is_some_and(|m| only_levels(&m)));
    fingerprint(kept.flat_map(|a| tokens(a.syntax()).collect::<Vec<_>>()))
}

fn name_of(token: &SyntaxToken) -> Option<String> {
    let text = token.text();
    let word = matches!(token.kind(), SyntaxKind::IDENT) || token.kind().is_keyword(Edition::CURRENT);
    let general = matches!(text, "self" | "super" | "crate" | "Self") || token.kind().is_keyword(Edition::Edition2015);
    (word && !general).then(|| text.trim_start_matches("r#").to_owned())
}

/// What a word is, by the syntax around it.
#[derive(PartialEq, Eq)]
enum Word {
    /// It can name an item: a segment of a path, a pattern that may be a constant, anything that a macro reads.
    Path,
    /// After a dot: a method or a field.
    Dotted,
    /// What it declares, or a field by its name.
    Other,
}

fn word(token: &SyntaxToken) -> Word {
    let Some(parent) = token.parent() else { return Word::Other };
    let outer = parent.parent().map(|p| p.kind());
    match parent.kind() {
        SyntaxKind::NAME_REF => match outer {
            Some(SyntaxKind::PATH_SEGMENT) => Word::Path,
            // `S { x }` reads `x`.
            Some(SyntaxKind::RECORD_EXPR_FIELD) => {
                let named = parent.next_sibling_or_token().is_some_and(|n| n.kind() == SyntaxKind::COLON);
                if named { Word::Other } else { Word::Path }
            }
            Some(SyntaxKind::METHOD_CALL_EXPR | SyntaxKind::FIELD_EXPR) => Word::Dotted,
            _ => Word::Other,
        },
        SyntaxKind::NAME if outer == Some(SyntaxKind::IDENT_PAT) => Word::Path,
        SyntaxKind::TOKEN_TREE => {
            let before = std::iter::successors(token.prev_token(), SyntaxToken::prev_token).find(|t| !trivia(t));
            if before.is_some_and(|b| b.kind() == SyntaxKind::DOT) { Word::Dotted } else { Word::Path }
        }
        // Broken code: it can be anything.
        SyntaxKind::ERROR => Word::Path,
        _ => Word::Other,
    }
}

/// The names in some tokens that are of this kind. A string that a macro or an attribute reads can have names in it
/// (`"{total}"`, `with = "a::b"`): the words of it count as paths.
fn names<'t>(tokens: impl IntoIterator<Item = &'t SyntaxToken>, kind: Word) -> Vec<String> {
    let mut out = BTreeSet::new();
    for token in tokens {
        if token.kind() == SyntaxKind::STRING {
            if kind == Word::Path && token.parent().is_some_and(|p| p.kind() == SyntaxKind::TOKEN_TREE) {
                let attribute = token.parent_ancestors().any(|n| n.kind() == SyntaxKind::ATTR);
                let words = |text: &str| -> Vec<String> {
                    let words = text.split(|c: char| !c.is_alphanumeric() && c != '_');
                    words.filter(|w| w.starts_with(|c: char| c.is_alphabetic() || c == '_')).map(str::to_owned).collect()
                };
                if attribute {
                    out.extend(words(token.text().trim_matches('"')));
                } else {
                    out.extend(token.text().split('{').skip(1).flat_map(|p| words(p.split('}').next().unwrap_or_default())));
                }
            }
        } else if word(token) == kind {
            out.extend(name_of(token));
        }
    }
    out.into_iter().collect()
}

/// What comes before a word in its path, `a::b` for the `N` of `a::b::N`, if anything does.
fn before_it(token: &SyntaxToken) -> Option<String> {
    let mut segments: Vec<String> = Vec::new();
    if let Some(path) = token.parent_ancestors().take_while(|n| n.kind() != SyntaxKind::TOKEN_TREE).find_map(ast::Path::cast) {
        // The innermost path with the word ends with it. The trees of a `use` around it come before.
        let trees = path.syntax().ancestors().skip(1).filter_map(ast::UseTree::cast).filter_map(|t| t.path());
        let mut outer: Vec<ast::Path> = trees.filter(|p| !p.syntax().text_range().contains_range(token.text_range())).collect();
        outer.reverse();
        let paths = outer.into_iter().chain(path.qualifier());
        segments.extend(paths.flat_map(|p| p.segments().collect::<Vec<_>>()).map(|s| s.syntax().text().to_string()));
    } else {
        // In a macro's arguments: back over `a::b::`.
        let before = |t: &SyntaxToken| std::iter::successors(t.prev_token(), SyntaxToken::prev_token).find(|t| !trivia(t));
        let mut at = token.clone();
        while let Some(mut colon) = before(&at) {
            if colon.kind() == SyntaxKind::COLON {
                match before(&colon) {
                    Some(other) if other.kind() == SyntaxKind::COLON => colon = other,
                    _ => break,
                }
            } else if colon.kind() != SyntaxKind::COLON2 {
                break;
            }
            let name = before(&colon).filter(|t| t.kind() == SyntaxKind::IDENT || t.kind().is_keyword(Edition::CURRENT));
            let Some(name) = name else { break };
            segments.insert(0, name.text().to_owned());
            at = name;
        }
    }
    (!segments.is_empty()).then(|| plain(segments.iter().map(String::as_str)))
}

/// The segments of a path as `a::b`: without `r#`, arguments or white space.
fn plain<'s>(segments: impl Iterator<Item = &'s str>) -> String {
    let name = |s: &'s str| s.trim().trim_start_matches("r#").split(['<', ' ']).next().unwrap_or_default();
    segments.map(name).collect::<Vec<_>>().join("::")
}

/// The names of [`names`] that paths have, by whether each begins its path: [`Unit::bare`] and [`Unit::rooted`].
fn paths<'t>(tokens: impl IntoIterator<Item = &'t SyntaxToken>) -> (BTreeSet<String>, BTreeSet<String>) {
    let (mut bare, mut rooted) = (BTreeSet::new(), BTreeSet::new());
    for token in tokens {
        if token.kind() == SyntaxKind::STRING {
            // A path in an attribute's string can be any of its words after any others, as far as is known here.
            let words = names([token], Word::Path);
            let before = words.join("::");
            rooted.extend(words.iter().flat_map(|root| words.iter().map(|w| format!("{root}::{before} {w}")).collect::<Vec<_>>()));
            bare.extend(words);
        } else if word(token) == Word::Path
            && let Some(name) = name_of(token)
        {
            match before_it(token) {
                Some(before) => rooted.insert(format!("{before} {name}")),
                None => bare.insert(name),
            };
        }
    }
    (bare, rooted)
}

fn functions_of(list: Option<ast::AssocItemList>) -> Vec<TextRange> {
    let functions = list.into_iter().flat_map(|l| l.assoc_items()).filter(|i| matches!(i, ast::AssocItem::Fn(_)));
    functions.map(|i| i.syntax().text_range()).collect()
}

/// See [`Unit::through`].
fn through(rooted: &BTreeSet<String>) -> Vec<String> {
    let before = rooted.iter().filter_map(|r| r.split_once(' ')).map(|(before, _)| before.rsplit("::").next().unwrap_or_default());
    before.map(str::to_owned).collect::<BTreeSet<_>>().into_iter().collect()
}

/// The parameters that an item declares: types and constants.
fn generics(node: &SyntaxNode) -> BTreeSet<String> {
    let lists = node.children().filter_map(ast::GenericParamList::cast);
    let params = lists.flat_map(|l| l.generic_params());
    let name = |p: ast::GenericParam| match p {
        ast::GenericParam::TypeParam(p) => p.name(),
        ast::GenericParam::ConstParam(p) => p.name(),
        ast::GenericParam::LifetimeParam(_) => None,
    };
    params.filter_map(name).map(|n| n.text().trim_start_matches("r#").to_owned()).collect()
}

/// Joins a relative path to a directory, as `#[path]` and `include!` do.
pub fn join(dir: &str, path: &str) -> String {
    if path.starts_with('/') {
        return path.to_owned();
    }
    let mut out: Vec<&str> = dir.split('/').collect();
    for part in path.split('/') {
        match part {
            "." | "" => {}
            ".." if out.last().is_some_and(|l| !l.is_empty() && *l != "..") => {
                out.pop();
            }
            part => out.push(part),
        }
    }
    let joined = out.join("/");
    if dir.is_empty() { joined.trim_start_matches('/').to_owned() } else { joined }
}

pub fn dir_of(path: &str) -> &str {
    path.rfind('/').map_or("", |at| &path[..at])
}

/// The directory that the modules of a file are in, `a/b` for `a/b.rs` and `a` for `a/mod.rs` and for a crate's root.
pub fn module_dir(path: &str) -> String {
    let stem = path.strip_suffix(".rs").unwrap_or(path);
    match stem.rsplit('/').next() {
        Some("mod" | "lib" | "main") => dir_of(path).to_owned(),
        _ => stem.to_owned(),
    }
}

struct Walk<'a> {
    path: &'a str,
    out: Outline,
    seen: HashMap<String, u32>,
}

/// What is around an item: its inline modules, and the fingerprint of what they say about its `cfg`.
#[derive(Clone, Default)]
struct Around {
    inside: String,
    attributes: u128,
}

pub fn outline(path: &str, text: &str) -> Outline {
    let file = parse(text);
    let out = Outline { text: hash([text]), attributes: attributes(&file), ..Outline::default() };
    let mut walk = Walk { path, out, seen: HashMap::new() };
    for item in file.items() {
        walk.item(&item, &Around::default());
    }
    walk.out
}

/// The parts of a [`Unit`] that its kind decides.
#[derive(Default)]
struct Parts {
    name: String,
    defines: Vec<String>,
    owners: Vec<String>,
    self_type: Vec<String>,
    body: Option<SyntaxNode>,
    leaks: bool,
    private: bool,
    constant: bool,
    plain: bool,
    /// More of its identity than its name.
    header: String,
}

impl Walk<'_> {
    fn add(&mut self, kind: Kind, node: &SyntaxNode, around: &Around, parts: Parts) {
        let mut key = format!("{}{}{kind:?} {}", around.inside, parts.header, parts.name);
        let count = self.seen.entry(key.clone()).or_default();
        if *count > 0 {
            key += &format!(" #{count}");
        }
        *count += 1;
        let inside = |t: &SyntaxToken| parts.body.as_ref().is_some_and(|b| b.text_range().contains_range(t.text_range()));
        let (body, sig): (Vec<_>, Vec<_>) = tokens(node).partition(inside);
        let at = u32::try_from(self.out.units.len()).expect("fewer items");
        for call in node.descendants().filter_map(ast::MacroCall::cast) {
            self.include(&call, at);
        }
        let context = [around.attributes.to_le_bytes().to_vec(), parts.header.clone().into_bytes()];
        let (mut bare, rooted) = paths(sig.iter().chain(&body));
        // `T` in the signature is the item's own parameter, whatever else has the name.
        let own = generics(node);
        let in_body = paths(&body).0;
        bare.retain(|n| !own.contains(n) || in_body.contains(n));
        let functions = match kind {
            Kind::Impl => functions_of(ast::Impl::cast(node.clone()).and_then(|i| i.assoc_item_list())),
            Kind::Trait => functions_of(ast::Trait::cast(node.clone()).and_then(|t| t.assoc_item_list())),
            _ => Vec::new(),
        };
        let globs = node.descendants().filter_map(ast::UseTree::cast).any(|t| t.star_token().is_some());
        self.out.units.push(Unit {
            silent: silent(node, &functions),
            through: through(&paths(&sig).1),
            constant: parts.constant,
            plain: parts.plain,
            loose: matches!(kind, Kind::MacroRules | Kind::Opaque) || (globs && kind != Kind::Glob),
            bare: bare.into_iter().collect(),
            rooted: rooted.into_iter().collect(),
            kind,
            key,
            start: node.text_range().start().into(),
            sig: hash(context.into_iter().chain([fingerprint(sig.iter().cloned()).to_le_bytes().to_vec()])),
            body: if parts.body.is_some() { fingerprint(body.iter().cloned()) } else { 0 },
            leaks: parts.leaks,
            private: parts.private,
            inside: around.inside.clone(),
            defines: parts.defines,
            owners: parts.owners,
            self_type: parts.self_type,
            mentions: names(&sig, Word::Path),
            body_mentions: names(&body, Word::Path),
            dotted: names(sig.iter().chain(&body), Word::Dotted),
        });
    }

    fn include(&mut self, call: &ast::MacroCall, unit: u32) {
        let name = call.path().and_then(|p| p.segment()).and_then(|s| s.name_ref()).map(|n| n.text().to_string());
        if !matches!(name.as_deref(), Some("include" | "include_str" | "include_bytes")) {
            return;
        }
        let mut arguments = call.token_tree().into_iter().flat_map(|t| tokens(t.syntax()).collect::<Vec<_>>());
        let literal = arguments.nth(1).and_then(ast::String::cast);
        if let Some(path) = literal.as_ref().and_then(|s| s.value().ok()) {
            self.out.includes.push((join(dir_of(self.path), &path), unit));
        }
    }

    fn function(&mut self, f: &ast::Fn, around: &Around, mut parts: Parts) {
        let kind = if parts.owners.is_empty() && parts.header.is_empty() { Kind::Fn } else { Kind::Assoc };
        parts.name = f.name().map_or_else(String::new, |n| n.text().trim_start_matches("r#").to_owned());
        parts.defines = vec![parts.name.clone()];
        parts.body = f.body().map(|b| b.syntax().clone());
        let hidden = f.ret_type().is_some_and(|r| r.syntax().descendants().any(|n| ast::ImplTraitType::can_cast(n.kind())));
        parts.leaks = hidden || f.async_token().is_some() || f.const_token().is_some();
        parts.constant = f.const_token().is_some();
        self.add(kind, f.syntax(), around, parts);
    }

    fn item(&mut self, item: &ast::Item, around: &Around) {
        let name = |n: Option<ast::Name>| n.map_or_else(String::new, |n| n.text().trim_start_matches("r#").to_owned());
        let named = |n: String| Parts { defines: vec![n.clone()], name: n, ..Parts::default() };
        let node = item.syntax();
        match item {
            ast::Item::Fn(f) => self.function(f, around, Parts::default()),
            ast::Item::Struct(s) => self.add(Kind::Adt, node, around, named(name(s.name()))),
            ast::Item::Union(u) => self.add(Kind::Adt, node, around, named(name(u.name()))),
            ast::Item::Enum(e) => {
                let mut parts = named(name(e.name()));
                // `use Enum::*` brings its variants in.
                parts.defines.extend(e.variant_list().into_iter().flat_map(|l| l.variants()).map(|v| name(v.name())));
                parts.leaks = true;
                self.add(Kind::Adt, node, around, parts);
            }
            ast::Item::TypeAlias(t) => self.add(Kind::Alias, node, around, Parts { leaks: true, ..named(name(t.name())) }),
            ast::Item::Const(c) => self.add(Kind::Const, node, around, Parts { leaks: true, ..named(name(c.name())) }),
            ast::Item::Static(s) => self.add(Kind::Const, node, around, Parts { leaks: true, ..named(name(s.name())) }),
            ast::Item::MacroRules(m) => self.add(Kind::MacroRules, node, around, named(name(m.name()))),
            ast::Item::MacroDef(m) => self.add(Kind::MacroRules, node, around, named(name(m.name()))),
            ast::Item::Trait(t) => self.trait_(t, around),
            ast::Item::Impl(i) => self.impl_(i, around),
            ast::Item::Use(u) => {
                let private = u.visibility().is_none();
                for tree in u.use_tree().into_iter() {
                    self.use_(u, &tree, "", around, private);
                }
            }
            ast::Item::Module(m) => self.module(m, around),
            // std's declares the statics that are written in it.
            ast::Item::MacroCall(c)
                if c.path().is_some_and(|p| matches!(&*p.syntax().text().to_string(), "thread_local" | "std::thread_local")) =>
            {
                let written: Vec<_> = tokens(node).collect();
                let statics = written.windows(2).filter(|w| w[0].kind() == SyntaxKind::STATIC_KW);
                let defines: Vec<String> = statics.filter_map(|w| name_of(&w[1])).collect();
                let name = defines.first().cloned().unwrap_or_default();
                self.add(Kind::Const, node, around, Parts { name, defines, leaks: true, ..Parts::default() });
            }
            // A call, `extern crate`, `extern { .. }`, `global_asm!`.
            _ => {
                let written: Vec<_> = tokens(node).collect();
                let mut all = names(&written, Word::Path);
                all.extend(names(&written, Word::Dotted));
                let name = match item {
                    ast::Item::MacroCall(c) => c.path().map_or_else(String::new, |p| p.syntax().text().to_string()),
                    _ => format!("{:?}", node.kind()),
                };
                let parts = Parts { name, owners: all.clone(), self_type: all.clone(), defines: all, leaks: true, ..Parts::default() };
                self.add(Kind::Opaque, node, around, parts);
            }
        }
    }

    fn trait_(&mut self, t: &ast::Trait, around: &Around) {
        let name = t.name().map_or_else(String::new, |n| n.text().to_string());
        let items: Vec<_> = t.assoc_item_list().into_iter().flat_map(|l| l.assoc_items()).collect();
        // The bodies are units of their own, so that a change in one isn't a change of the trait.
        let bodies: Vec<TextRange> =
            items.iter().filter_map(|i| if let ast::AssocItem::Fn(f) = i { Some(f.body()?.syntax().text_range()) } else { None }).collect();
        let parts = Parts { defines: vec![name.clone()], name: name.clone(), ..Parts::default() };
        self.add(Kind::Trait, t.syntax(), around, parts);
        let seen = tokens(t.syntax()).filter(|t| !bodies.iter().any(|b| b.contains_range(t.text_range()))).collect::<Vec<_>>();
        let unit = self.out.units.last_mut().expect("just added");
        unit.sig = hash([around.attributes.to_le_bytes(), fingerprint(seen.iter().cloned()).to_le_bytes()]);
        unit.mentions = names(&seen, Word::Path);
        unit.through = through(&paths(&seen).1);
        // Its supertraits, its types and constants. Not its functions: they are units.
        let functions = functions_of(t.assoc_item_list());
        let own = seen.iter().filter(|t| !functions.iter().any(|f| f.contains_range(t.text_range())));
        unit.body_mentions = names(own, Word::Path);
        let around =
            Around { inside: around.inside.clone(), attributes: hash([around.attributes.to_le_bytes(), attributes(t).to_le_bytes()]) };
        for item in items {
            match item {
                ast::AssocItem::Fn(f) => {
                    let parts = Parts { owners: vec![name.clone()], header: format!("trait {name} "), ..Parts::default() };
                    self.function(&f, &around, parts);
                }
                ast::AssocItem::MacroCall(c) => self.item(&ast::Item::MacroCall(c), &around),
                _ => {}
            }
        }
    }

    fn impl_(&mut self, i: &ast::Impl, around: &Around) {
        let items: Vec<_> = i.assoc_item_list().into_iter().flat_map(|l| l.assoc_items()).collect();
        let functions = functions_of(i.assoc_item_list());
        let plain = i.self_ty().is_some_and(|t| {
            let other = |n: SyntaxNode| ast::MacroCall::can_cast(n.kind()) || ast::Path::cast(n).is_some_and(|p| p.qualifier().is_some());
            !t.syntax().descendants().any(other)
        });
        let list = i.assoc_item_list().map_or(i.syntax().text_range().end(), |l| l.syntax().text_range().start());
        let header: Vec<_> = tokens(i.syntax()).filter(|t| t.text_range().start() < list).collect();
        let written = header.iter().map(|t| t.text().to_owned()).collect::<Vec<_>>().join(" ");
        let owners = names(&header, Word::Path);
        let (mut header_bare, header_rooted) = paths(&header);
        header_bare.retain(|n| !generics(i.syntax()).contains(n));
        let self_type = i.self_ty().map_or_else(Vec::new, |t| names(&tokens(t.syntax()).collect::<Vec<_>>(), Word::Path));
        // What an `impl` says by itself: its header, its types and constants. Not its functions: those are units.
        let own: Vec<_> = tokens(i.syntax()).filter(|t| !functions.iter().any(|f| f.contains_range(t.text_range()))).collect();
        let parts =
            Parts { name: written.clone(), owners: owners.clone(), self_type: self_type.clone(), leaks: true, plain, ..Parts::default() };
        self.add(Kind::Impl, i.syntax(), around, parts);
        let unit = self.out.units.last_mut().expect("just added");
        unit.sig = hash([around.attributes.to_le_bytes(), fingerprint(own.iter().cloned()).to_le_bytes()]);
        unit.mentions = names(&own, Word::Path);
        unit.dotted = names(&own, Word::Dotted);
        unit.through = through(&paths(&own).1);
        let bounds = i.syntax().children().filter(|n| ast::GenericParamList::can_cast(n.kind()) || ast::WhereClause::can_cast(n.kind()));
        let inner = own.iter().filter(|t| t.text_range().start() >= list).cloned();
        unit.body_mentions = names(&bounds.flat_map(|n| tokens(&n).collect::<Vec<_>>()).chain(inner).collect::<Vec<_>>(), Word::Path);
        let inner =
            Around { inside: around.inside.clone(), attributes: hash([around.attributes.to_le_bytes(), attributes(i).to_le_bytes()]) };
        for item in items {
            match item {
                ast::AssocItem::Fn(f) => {
                    let header = format!("{written} ");
                    self.function(
                        &f,
                        &inner,
                        Parts { owners: owners.clone(), self_type: self_type.clone(), header, plain, ..Parts::default() },
                    );
                    // `Self` in it is the type of the header.
                    let unit = self.out.units.last_mut().expect("just added");
                    unit.mentions.extend(owners.iter().cloned());
                    unit.mentions.sort();
                    unit.mentions.dedup();
                    let around = generics(i.syntax());
                    unit.bare.retain(|n| !around.contains(n) || unit.body_mentions.contains(n));
                    unit.bare.extend(header_bare.iter().cloned());
                    unit.rooted.extend(header_rooted.iter().cloned());
                    for list in [&mut unit.bare, &mut unit.rooted] {
                        list.sort();
                        list.dedup();
                    }
                }
                ast::AssocItem::MacroCall(c) => self.item(&ast::Item::MacroCall(c), &inner),
                _ => {}
            }
        }
    }

    fn use_(&mut self, item: &ast::Use, tree: &ast::UseTree, before: &str, around: &Around, private: bool) {
        let own = tree.path().map_or_else(String::new, |p| p.syntax().text().to_string());
        let path = [before, &own].into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join("::");
        if let Some(list) = tree.use_tree_list() {
            return list.use_trees().for_each(|t| self.use_(item, &t, &path, around, private));
        }
        let last = path.trim_end_matches("::self").rsplit("::").next().unwrap_or_default().trim_start_matches("r#").to_owned();
        let renamed = tree.rename().map(|r| r.name().map_or_else(|| "_".to_owned(), |n| n.text().to_string()));
        let (kind, name) = if tree.star_token().is_some() {
            (Kind::Glob, String::new())
        } else {
            (Kind::Use, renamed.filter(|n| n != "_").unwrap_or_else(|| last.clone()))
        };
        // The whole path is its key: a changed one is one `use` less and another more, each under the name it gives.
        let parts = Parts { defines: if name.is_empty() { vec![] } else { vec![name] }, private, name: path.clone(), ..Parts::default() };
        self.add(kind, tree.syntax(), around, parts);
        let unit = self.out.units.last_mut().expect("just added");
        let visible = item.visibility().map_or_else(String::new, |v| v.syntax().text().to_string());
        unit.sig =
            hash([around.attributes.to_le_bytes().to_vec(), attributes(item).to_le_bytes().to_vec(), visible.into(), path.clone().into()]);
        let segments = path.split("::").map(|s| s.trim().trim_start_matches("r#"));
        let segments = segments.filter(|s| !matches!(*s, "" | "self" | "super" | "crate")).map(str::to_owned);
        unit.mentions = segments.chain([last]).collect::<BTreeSet<_>>().into_iter().collect();
        let root = path.trim_start_matches("::").split("::").next().unwrap_or_default().trim().trim_start_matches("r#").to_owned();
        unit.bare = unit.mentions.iter().filter(|n| **n == root).cloned().collect();
        // `use a::a` too.
        let all: Vec<&str> = path.trim_start_matches("::").split("::").collect();
        let rooted = |n: usize| format!("{} {}", plain(all[..n].iter().copied()), plain(all[n..=n].iter().copied()));
        unit.rooted = (1..all.len()).filter(|n| all[*n].trim() != "self").map(rooted).collect();
        // All of it, last: what the name that it gives stands for, or where a glob looks.
        unit.rooted.push(format!("{} *", plain(all.iter().copied().filter(|s| s.trim() != "*"))));
    }

    fn module(&mut self, m: &ast::Module, around: &Around) {
        let name = m.name().map_or_else(String::new, |n| n.text().trim_start_matches("r#").to_owned());
        let said = hash([around.attributes.to_le_bytes(), attributes(m).to_le_bytes()]);
        if let Some(list) = m.item_list() {
            let inner = attributes(&list);
            let around =
                Around { inside: format!("{}{name}::", around.inside), attributes: hash([said.to_le_bytes(), inner.to_le_bytes()]) };
            return list.items().for_each(|item| self.item(&item, &around));
        }
        let value = |meta: ast::Meta| match meta {
            ast::Meta::KeyValueMeta(m) if m.path().is_some_and(|p| p.syntax().text() == "path") => {
                let token = m.expr()?.syntax().first_token()?;
                ast::String::cast(token)?.value().ok().map(|v| v.into_owned())
            }
            _ => None,
        };
        let by_path = m.attrs().filter_map(|a| a.meta()).find_map(value);
        let inline = around.inside.trim_end_matches("::").replace("::", "/");
        let files = match &by_path {
            // From the file's own directory; inside an inline module, from the modules' one.
            Some(path) if inline.is_empty() => vec![join(dir_of(self.path), path)],
            Some(path) => vec![join(&join(&module_dir(self.path), &inline), path)],
            None => {
                let dir = join(&module_dir(self.path), &inline);
                // A crate's root can have any name, and its modules are beside it.
                let beside = join(dir_of(self.path), &inline);
                let of = |dir: &str| [join(dir, &format!("{name}.rs")), join(dir, &format!("{name}/mod.rs"))];
                let mut files: Vec<String> = of(&dir).into_iter().collect();
                if beside != dir {
                    files.extend(of(&beside));
                }
                files
            }
        };
        let start = m.syntax().text_range().start().into();
        self.out.mods.push(ModDecl { files, start, by_path: by_path.is_some() });
        let parts = Parts { defines: vec![name.clone()], name, ..Parts::default() };
        self.add(Kind::Mod, m.syntax(), around, parts);
        self.out.units.last_mut().expect("just added").sig = said;
    }
}

/// The syntax of a unit of this file: an item, or a tree of a `use`.
fn node_of(file: &SourceFile, unit: &Unit) -> Option<SyntaxNode> {
    let at = TextSize::from(unit.start);
    let token = file.syntax().token_at_offset(at).right_biased()?;
    let nodes = token.parent_ancestors().filter(|n| n.text_range().start() == at);
    let is_unit = |n: &SyntaxNode| ast::Item::can_cast(n.kind()) || ast::AssocItem::can_cast(n.kind()) || ast::UseTree::can_cast(n.kind());
    nodes.filter(is_unit).next()
}

/// Where a token of a unit is: what [`Places::at`] gave, for one place.
pub fn offset(file: &SourceFile, unit: &Unit, token: u32) -> Option<TextSize> {
    Some(tokens(&node_of(file, unit)?).nth(token as usize)?.text_range().start())
}

/// The unit that a place in the file is in, the innermost one, with the number of the token there in the unit: a position
/// that white space and comments don't move.
pub struct Places {
    units: Vec<(TextRange, Vec<TextSize>)>,
}

impl Places {
    /// `outline` must be of this file.
    pub fn of(file: &SourceFile, outline: &Outline) -> Places {
        let place = |unit: &Unit| {
            node_of(file, unit).map_or((TextRange::empty(0.into()), Vec::new()), |n| {
                (n.text_range(), tokens(&n).map(|t| t.text_range().start()).collect())
            })
        };
        Places { units: outline.units.iter().map(place).collect() }
    }

    pub fn at(&self, offset: TextSize) -> Option<(u32, u32)> {
        let around = self.units.iter().enumerate().filter(|(_, (range, _))| range.contains(offset));
        let (unit, (_, tokens)) = around.min_by_key(|(_, (range, _))| range.len())?;
        let token = tokens.partition_point(|t| *t <= offset).saturating_sub(1);
        Some((u32::try_from(unit).ok()?, u32::try_from(token).ok()?))
    }
}

/// Every file's outline, on every core.
pub fn outlines(texts: &BTreeMap<String, String>) -> BTreeMap<String, Outline> {
    let files: Vec<_> = texts.iter().collect();
    let threads = std::thread::available_parallelism().map_or(1, usize::from);
    let size = files.len().div_ceil(threads).max(1);
    std::thread::scope(|s| {
        let one = |part: &[(&String, &String)]| part.iter().map(|(p, t)| ((*p).clone(), outline(p, t))).collect::<Vec<_>>();
        let threads: Vec<_> = files.chunks(size).map(|part| s.spawn(move || one(part))).collect();
        threads.into_iter().flat_map(|t| t.join().expect("the parser doesn't panic")).collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(text: &str) -> Vec<String> {
        outline("src/lib.rs", text).units.into_iter().map(|u| u.key).collect()
    }

    #[test]
    fn items_have_keys_of_their_own() {
        let text = "use a::{b, c as d, e::*}; impl T for S { fn f() {} } mod m { fn f() {} } #[cfg(x)] fn g() {} fn g() {}";
        let expected = ["Use a::b", "Use a::c", "Glob a::e", "Impl impl T for S", "impl T for S Assoc f", "m::Fn f", "Fn g", "Fn g #1"];
        assert_eq!(keys(text), expected);
    }

    #[test]
    fn comments_and_white_space_change_only_the_text() {
        let (a, b) = (outline("a.rs", "fn f() { x(1) }"), outline("a.rs", "/// Doc.\n  fn f( ) {\n // why\n x(1) }"));
        assert_eq!((a.units[0].sig, a.units[0].body), (b.units[0].sig, b.units[0].body));
        assert_ne!(a.text, b.text);
    }

    #[test]
    fn a_body_is_not_the_signature() {
        let of = |text: &str| outline("a.rs", text).units.remove(0);
        let (a, b, c) = (of("fn f() { 1 }"), of("fn f() { 2 }"), of("fn f() -> u8 { 1 }"));
        assert_eq!(a.sig, b.sig);
        assert_ne!(a.body, b.body);
        assert_ne!(a.sig, c.sig);
        assert!(of("fn f() -> impl Copy { 2 }").leaks && of("async fn f() {}").leaks && of("const fn f() {}").leaks && !a.leaks);
    }

    #[test]
    fn only_what_can_name_an_item_is_a_mention() {
        let of = |text: &str| outline("a.rs", text).units.remove(0);
        assert_eq!(
            of("struct S { config: Config, #[serde(with = \"a::b\")] x: [u8; N] }").mentions,
            ["Config", "N", "a", "b", "serde", "u8", "with"]
        );
        let f = of("fn f(level: Level) { let A = x.get(b.c); S { d, e: 1 }; say!(\"{g} h\", i.j); }");
        assert_eq!(f.mentions, ["Level", "level"]);
        assert_eq!(f.body_mentions, ["A", "S", "b", "d", "g", "i", "say", "x"]);
        assert_eq!(f.dotted, ["c", "get", "j"]);
    }

    #[test]
    fn a_mention_knows_what_its_path_begins_with() {
        let of = |text: &str| outline("a.rs", text).units.remove(0);
        let f = of("fn f<T>(a: T, b: c::D<e::F>) { g::h::i(J); k!(l::m::N, o); use p::{q, r::S}; }");
        assert_eq!(f.bare, ["J", "a", "b", "c", "e", "g", "k", "l", "o", "p"]);
        assert_eq!(f.rooted, ["c D", "e F", "g h", "g::h i", "l m", "l::m N", "p q", "p r", "p::r S"]);
        assert!(!f.loose && of("fn f() { use a::*; }").loose && of("m!(a);").loose);
        assert_eq!(of("use a::b::C;").rooted, ["a b", "a::b C", "a::b::C *"]);
        let f = &outline("a.rs", "impl<T: X> Y for Z<T> { fn f(a: T) {} }").units[1];
        assert_eq!(f.bare, ["X", "Y", "Z", "a"]);
    }

    #[test]
    fn a_thread_local_is_its_statics() {
        let unit = outline("a.rs", "thread_local! { static A: Cell<X> = f(); pub static B: u8 = 1; }").units.remove(0);
        assert_eq!((unit.kind, unit.defines), (Kind::Const, vec!["A".to_owned(), "B".to_owned()]));
        assert!(unit.mentions.iter().any(|m| m == "X"));
    }

    #[test]
    fn a_cfg_around_an_item_is_part_of_it() {
        let of = |text: &str| outline("a.rs", text).units.remove(0).sig;
        assert_ne!(of("mod m { fn f() {} }"), of("#[cfg(test)] mod m { fn f() {} }"));
        assert_eq!(of("mod m { fn f() {} }"), of("#[allow(dead_code)] mod m { fn f() {} }"));
    }

    #[test]
    fn a_place_is_a_token_of_the_innermost_unit() {
        let text = "impl S {\n  // one\n  fn f() { a.b() }\n}\n";
        let (file, outline) = (parse(text), outline("a.rs", text));
        let places = Places::of(&file, &outline);
        let at = TextSize::from(u32::try_from(text.find("a.b").expect("there")).expect("small"));
        let (unit, token) = places.at(at).expect("in the function");
        assert_eq!((unit, offset(&file, &outline.units[1], token)), (1, Some(at)));
    }

    #[test]
    fn modules_name_their_files() {
        let files = |path: &str, text: &str| outline(path, text).mods.remove(0).files;
        assert_eq!(files("src/lib.rs", "mod a;"), ["src/a.rs", "src/a/mod.rs"]);
        assert_eq!(files("src/a.rs", "mod b;"), ["src/a/b.rs", "src/a/b/mod.rs", "src/b.rs", "src/b/mod.rs"]);
        assert_eq!(files("src/lib.rs", "#[path = \"../x/y.rs\"] mod b;"), ["x/y.rs"]);
        assert_eq!(files("src/lib.rs", "mod m { mod b; }"), ["src/m/b.rs", "src/m/b/mod.rs"]);
    }
}
