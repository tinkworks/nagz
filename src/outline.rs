//! A file's outline: the items whose place in the crate decides a finding, for the lints that no single file
//! answers ([`crate::krate`]). It depends on the file's bytes alone, so the cache keeps it by their hash.

use crate::Config;
use crate::cfg;
use crate::expansion::{Expanded, Given, HandedOn, Source};
use crate::exported_items;
use crate::gated::{self, Gate, Implemented, Pending, Via};
use crate::lints::Within;
use crate::modtree::{module_name, squeeze};
use crate::nesting;
use crate::private_items;
use crate::safety_doc::{self, Docs};
use crate::source::{LineIndex, head_start, own_attrs};
use crate::syntax::arguments::{OwnMacros, StdNames};
use crate::syntax::exported_docs;
use crate::syntax::flow::loops::{self, over_one};
use crate::syntax::walk::nodes;
use crate::syntax::{is_rewritten, leaves_the_code, may_panic};
use crate::trail::Trail;
use crate::unused_imports::{self, Unused};
use crate::work::counted;
use ra_ap_syntax::ast::{self, HasAttrs, HasGenericParams, HasModuleItem, HasName, HasVisibility, VisibilityKind};
use ra_ap_syntax::{AstNode, AstToken, NodeOrToken, SourceFile, SyntaxKind, SyntaxNode, SyntaxToken, TextRange, TextSize};
use serde::{Deserialize, Serialize};
use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

/// A line and a column, 1-based.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub(crate) struct At {
    pub line: u32,
    pub column: u32,
}

/// What an item's attributes say to the items in it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Attrs {
    /// The ones that can set a lint's level, as [`crate::modtree::attr_text`] gives them.
    pub levels: Trail,
    /// The predicates of its `#[cfg(..)]`s, in the same spelling.
    pub cfg: Trail,
    pub hidden: bool,
    pub test: bool,
}

impl Attrs {
    /// These, then `below`'s.
    pub(crate) fn then(&self, below: &Attrs) -> Attrs {
        Attrs {
            levels: self.levels.join(&below.levels),
            cfg: self.cfg.join(&below.cfg),
            hidden: self.hidden || below.hidden,
            test: self.test || below.test,
        }
    }
}

/// Something whose docs lack a safety section: a finding, if its place in the crate makes it one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Undocumented {
    /// As in [`Pending`].
    #[serde(skip)]
    pub file: Option<Arc<Path>>,
    /// Where clippy points: after the attributes.
    pub at: At,
    pub attrs: Attrs,
    pub public: bool,
    pub docs: Docs,
}

/// Who can name an item.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(crate) enum Vis {
    /// Its module and those in it.
    Private,
    /// `pub(crate)`, `pub(super)` and `pub(in ..)`: some of the crate, taken for all of it.
    Crate,
    Public,
}

/// One item.
#[expect(clippy::large_enum_variant, reason = "a box for each of the large ones is one more allocation for most items that matter")]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Item {
    Mod(Mod),
    Use(Use),
    /// A function: only a value's name, and its safety docs.
    Fn {
        name: String,
        vis: Vis,
        /// The predicates of its `#[cfg(..)]`s.
        #[serde(default, skip_serializing_if = "Trail::is_empty")]
        cfg: Trail,
        undocumented: Option<Undocumented>,
        /// Whether it is there only once a macro is expanded ([`Item::is_late`]).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        late: bool,
    },
    Trait {
        name: String,
        vis: Vis,
        attrs: Attrs,
        undocumented: Option<Undocumented>,
        methods: Vec<Undocumented>,
        /// Whether it has a lifetime among its parameters.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        lifetimes: bool,
        /// Whether it is there only once a macro is expanded ([`Item::is_late`]).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        late: bool,
    },
    /// An inherent `impl`, with the path of its type.
    Impl {
        of: Vec<String>,
        attrs: Attrs,
        methods: Vec<Undocumented>,
    },
    /// A type, and the path it is another name for.
    Type {
        name: String,
        vis: Vis,
        /// The predicates of its `#[cfg(..)]`s.
        #[serde(default, skip_serializing_if = "Trail::is_empty")]
        cfg: Trail,
        alias: Vec<String>,
        /// Whether it has a lifetime among its parameters.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        lifetimes: bool,
        /// Whether it is there only once a macro is expanded ([`Item::is_late`]).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        late: bool,
    },
    /// A constant, a static, a foreign function or the constructor of a tuple or unit struct: a name that hides
    /// a glob's.
    Value {
        name: String,
        vis: Vis,
        /// The predicates of its `#[cfg(..)]`s.
        #[serde(default, skip_serializing_if = "Trail::is_empty")]
        cfg: Trail,
        /// Whether it is there only once a macro is expanded ([`Item::is_late`]).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        late: bool,
    },
    /// A block with items, such as a function's body: a scope nothing outside it can name.
    Block {
        attrs: Attrs,
        items: Vec<Item>,
    },
    /// A macro called in the place of an item: what it may write is only known by its words.
    Macro {
        /// The last name of its path.
        name: String,
        /// The words after a `use` or a `mod` in its tokens: what it may export.
        in_use: Vec<String>,
        /// All its words.
        words: Vec<String>,
        /// The names of the modules of files of their own (`mod name;`) in its tokens, as written: `$name` too.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        mods: Vec<String>,
        /// Whether its tokens may give a module's file by its path (`path = ".."`).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        paths: bool,
        /// The predicates of its `#[cfg(..)]`s; none where another of its attributes may be a macro, which may keep it.
        #[serde(default, skip_serializing_if = "Trail::is_empty")]
        cfg: Trail,
        /// Whether it is of a `macro_rules!` of the same file that is seen to load no file, whatever it is given: the crate may have another
        /// of the name ([`Item::MacroDef`]).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        plain: bool,
        /// Whether it is a `plain` one that is seen to write no `use` and no type either: functions, constants and `impl`s alone.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        no_types: bool,
    },
    /// A `macro_rules!` whose body writes a `use`, a `mod` or an attribute, or calls a macro: a call of it may export what its arguments
    /// name, and an attribute may be a macro that writes anything.
    MacroDef {
        name: String,
        in_use: Vec<String>,
        /// Whether its body has a `use` or a `mod`.
        writes: bool,
        /// The macros that its body calls, by their last name.
        calls: Vec<String>,
        /// Whether its body has a module of a file of its own (`mod name;`, `mod $name;`), which a call puts where it is.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        mods: bool,
        /// Whether its body may give a module's file by its path (`path = $p`).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        paths: bool,
    },
    /// A finding of the item before it (`back` items before, for its [`Gate`](crate::gated::Gate)) that waits for what
    /// the crate exports.
    Gated(Pending),
    /// An `impl` of a trait that a finding may wait to hear isn't there ([`Gate::Lacks`]), and the predicates that it is under in its
    /// module. One that a macro writes has none: where the macro is called isn't looked at.
    Implements {
        what: Implemented,
        #[serde(default, skip_serializing_if = "Trail::is_empty")]
        cfg: Trail,
        /// The path of the type, from its module, where it is surely an `impl` of std's `Display` ([`Gate::Has`]).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        displayed: Vec<String>,
    },
    /// A `use` or an item with a name that nothing in the file asks for ([`crate::unused_imports`]).
    Unused(Unused),
}

impl Item {
    /// Whether rustc may have it only once a macro is expanded, as one with a `#[derive]` or one that a macro writes: after it has
    /// resolved each import that it can without. What is in a late module is late too, which isn't said of it here
    /// ([`crate::krate::Module::late`]).
    pub(crate) fn is_late(&self) -> bool {
        match self {
            Item::Mod(Mod { late, .. })
            | Item::Use(Use { late, .. })
            | Item::Fn { late, .. }
            | Item::Trait { late, .. }
            | Item::Type { late, .. }
            | Item::Value { late, .. } => *late,
            _ => false,
        }
    }

    fn set_late(&mut self) {
        if let Item::Mod(Mod { late, .. })
        | Item::Use(Use { late, .. })
        | Item::Fn { late, .. }
        | Item::Trait { late, .. }
        | Item::Type { late, .. }
        | Item::Value { late, .. } = self
        {
            *late = true;
        }
    }
}

/// A module.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Mod {
    pub name: String,
    pub vis: Vis,
    pub attrs: Attrs,
    /// Where the item starts, its attributes and docs included.
    pub start: At,
    /// Where clippy points: after them.
    pub head: At,
    /// Whether it has docs, those inside an inline one too.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub docs: bool,
    /// Where its name is, when that isn't in snake case and the module is in a file of its own: `non_snake_case` has the levels of that file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub odd_name: Option<At>,
    /// Its `#[path]`s in order, each with the predicate of the `cfg_attr` it is in.
    pub paths: Vec<(Option<String>, String)>,
    /// The items of an inline module; `None` for one in another file.
    pub items: Option<Vec<Item>>,
    /// Whether it is there only once a macro is expanded ([`Item::is_late`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub late: bool,
}

/// One name a `use` brings in: `use a::{b as c, d::*}` is two. `extern crate a as b;` is `use ::a as b;`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Use {
    pub vis: Vis,
    pub path: Trail,
    /// The name it has here; `None` for a glob, empty for `_`.
    pub name: Option<String>,
    /// The predicates of its `#[cfg(..)]`s.
    #[serde(default, skip_serializing_if = "Trail::is_empty")]
    pub cfg: Trail,
    /// Whether it is there only once a macro is expanded ([`Item::is_late`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub late: bool,
}

/// A file's items and what its inner attributes hand down.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Outline {
    pub attrs: Attrs,
    /// Where the file's own docs start, if their first paragraph is too long for the page of a module.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub long_docs: Option<At>,
    /// Whether something in it has a `#[deprecated]` ([`crate::deprecated`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub deprecates: bool,
    /// The names of std's macros that a macro defined in it has ([`crate::deprecated::own_macros`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub own_macros: Vec<String>,
    /// Whether a macro defined in it writes a glob ([`crate::unused_imports::writes_a_glob`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub writes_globs: bool,
    /// The names of the macros that it may call, but for std's ([`crate::library_macros::names_called`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub calls: Vec<String>,
    /// Whether its own macros write what may be a finding of [`exported_items::OF_CALLS`], read in edition 2024: another outline has those
    /// ([`demanded`]), and is made for this file only then.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub writes_findings: bool,
    pub items: Vec<Item>,
}

/// How many modules and bodies may hold each other in an [`Outline`] that the cache keeps: its parser allows 128 levels of
/// JSON, of which each takes three, and a set with one more is lost whole.
const MOST_KEPT: usize = 32;

/// How many bytes the lists that items share may have in an [`Outline`] that the cache keeps, which writes each of them out whole.
pub(crate) const MOST_WRITTEN: usize = 1 << 22;

impl Outline {
    /// Whether the cache can read it back. One that it can't is made again by each run that needs it.
    pub(crate) fn can_be_kept(&self) -> bool {
        levels(&self.items) <= MOST_KEPT && weight(&self.items) <= MOST_WRITTEN
    }

    /// It without what may be a finding: the items alone.
    pub(crate) fn of_items(&self) -> Outline {
        Outline { attrs: self.attrs.clone(), items: without_findings(&self.items), ..Outline::default() }
    }

    /// Whether something in it may be a finding of [`exported_items::OF_CALLS`].
    pub(crate) fn has_findings(&self) -> bool {
        has_findings(&self.items)
    }
}

fn without_findings(items: &[Item]) -> Vec<Item> {
    let is_kept = |item: &&Item| !matches!(item, Item::Gated(_) | Item::Unused(_) | Item::Impl { .. });
    let of = |item: &Item| match item {
        Item::Mod(m) => Item::Mod(Mod { items: m.items.as_deref().map(without_findings), ..m.clone() }),
        Item::Block { attrs, items } => Item::Block { attrs: attrs.clone(), items: without_findings(items) },
        _ => {
            let mut item = item.clone();
            match &mut item {
                Item::Fn { undocumented, .. } => *undocumented = None,
                Item::Trait { undocumented, methods, .. } => {
                    *undocumented = None;
                    methods.clear();
                }
                _ => {}
            }
            item
        }
    };
    items.iter().filter(is_kept).map(of).collect()
}

fn has_findings(items: &[Item]) -> bool {
    items.iter().any(|item| match item {
        Item::Gated(p) => exported_items::OF_CALLS.contains(&p.lint),
        Item::Impl { .. } | Item::Fn { undocumented: Some(_), .. } | Item::Trait { undocumented: Some(_), .. } => true,
        Item::Trait { methods, .. } => !methods.is_empty(),
        Item::Mod(Mod { items: Some(items), .. }) | Item::Block { items, .. } => has_findings(items),
        _ => false,
    })
}

/// How many bytes `items` have in lists that they may share ([`Trail::weight`]).
fn weight(items: &[Item]) -> usize {
    let attrs = |attrs: &Attrs| attrs.levels.weight() + attrs.cfg.weight();
    let methods = |methods: &[Undocumented]| methods.iter().map(|m| attrs(&m.attrs)).sum::<usize>();
    let of = |item: &Item| match item {
        Item::Mod(m) => attrs(&m.attrs) + m.items.as_deref().map_or(0, weight),
        Item::Use(u) => u.path.weight() + u.cfg.weight(),
        Item::Fn { cfg, undocumented, .. } => cfg.weight() + undocumented.as_ref().map_or(0, |u| attrs(&u.attrs)),
        Item::Trait { attrs: own, undocumented, methods: all, .. } => {
            attrs(own) + undocumented.as_ref().map_or(0, |u| attrs(&u.attrs)) + methods(all)
        }
        Item::Impl { attrs: own, methods: all, .. } => attrs(own) + methods(all),
        Item::Block { attrs: own, items } => attrs(own) + weight(items),
        Item::Type { cfg, .. } | Item::Value { cfg, .. } | Item::Macro { cfg, .. } | Item::Implements { cfg, .. } => cfg.weight(),
        Item::Gated(pending) => attrs(&pending.attrs),
        Item::Unused(unused) => attrs(&unused.attrs) + unused.leaves.iter().map(|leaf| leaf.path.weight()).sum::<usize>(),
        Item::MacroDef { .. } => 0,
    };
    items.iter().map(of).sum()
}

/// How many levels of modules and bodies there are in `items`.
fn levels(items: &[Item]) -> usize {
    let inside = items.iter().map(|item| match item {
        Item::Block { items, .. } | Item::Mod(Mod { items: Some(items), .. }) => 1 + levels(items),
        _ => 0,
    });
    inside.max().unwrap_or(0)
}

/// Can `text` hold something `missing_safety_doc` looks at? A scan, not a parse: it may say yes for nothing.
pub(crate) fn may_need_safety_docs(text: &str) -> bool {
    text.contains("target_feature")
        || text.match_indices("unsafe").any(|(at, word)| {
            let rest = &text[at + word.len()..];
            let next = rest.trim_start();
            // `unsafe {`, `unsafe impl`, `unsafe(no_mangle)`, the lint's own name and the like.
            !next.starts_with(['{', '(', '_', ')', ',', '"']) && !next.starts_with("impl")
        })
}

/// Can `text` name a module's file itself, with a `#[path]`? A scan that may say yes for nothing.
pub(crate) fn may_have_path(text: &str) -> bool {
    text.match_indices("path").any(|(at, _)| is_a_key(text, at) && value_at(text, at).is_some())
}

/// What follows the `path` at `at` and a `=`, or a comment that may have a `=` after it.
fn value_at(text: &str, at: usize) -> Option<&str> {
    let after = after_lines(&text[at + "path".len()..]);
    if is_comment(after) { Some(after) } else { after.strip_prefix('=').map(after_lines) }
}

/// How many `//` comments are skipped between two tokens: a text may be nothing but them, and each has its words looked at.
const MOST_LINES: usize = 64;

/// `text` from its first token on, or from a `/* .. */` before it: without the space and the `//` comments that it begins with.
pub(crate) fn after_lines(text: &str) -> &str {
    let mut rest = text.trim_start();
    for _ in 0..MOST_LINES {
        let Some(comment) = rest.strip_prefix("//") else { break };
        rest = comment.split_once('\n').map_or("", |(_, next)| next.trim_start());
    }
    rest
}

/// `text` without the space and the `//` comments at its end. A `//` in a string is taken for one too.
pub(crate) fn before_lines(text: &str) -> &str {
    let mut rest = text.trim_end();
    for _ in 0..MOST_LINES {
        let line = rest.rfind('\n').map_or(0, |at| at + 1);
        let Some(comment) = rest[line..].find("//") else { break };
        rest = rest[..line + comment].trim_end();
    }
    rest
}

/// Does `text` begin with a `/* .. */`? What is after one isn't looked for: a scan that may say yes for nothing takes it for what it seeks.
pub(crate) fn is_comment(text: &str) -> bool {
    text.starts_with("/*")
}

/// Does `path` name a Rust file?
fn names_rust(path: &str) -> bool {
    std::path::Path::new(path).extension().is_some_and(|e| e == "rs")
}

/// Is the word at `at` where an attribute has a key?
fn is_a_key(text: &str, at: usize) -> bool {
    let before = text[..at].strip_suffix("r#").unwrap_or(&text[..at]);
    // A comment ends with its line.
    let before = if before.trim_end_matches([' ', '\t']).ends_with('\n') { before_lines(before) } else { before.trim_end() };
    before.ends_with(['[', ',']) || before.ends_with("*/")
}

/// Where `text` may name a module's file itself, with a `#[path]` or what a macro makes one of: `m!(path = "a.rs", b)`.
fn given_paths(text: &str) -> impl Iterator<Item = usize> {
    let names_a_file = |value: &str| {
        let text = value.trim_start_matches('r').trim_start_matches('#').strip_prefix('"');
        is_comment(value) || text.and_then(|t| t.split('"').next()).is_some_and(names_rust)
    };
    let paths = text.match_indices("path").map(|(at, _)| at);
    paths.filter(move |&at| value_at(text, at).is_some_and(|value| is_a_key(text, at) || names_a_file(value)))
}

/// Can `text` give the file of a module by its path ([`given_paths`]), or a macro of it with a key that its call names (`#[$k = $p]`)?
pub(crate) fn may_give_a_path(text: &str) -> bool {
    given_paths(text).next().is_some() || given_keys(text).next().is_some()
}

/// Where `text` has an attribute whose key a macro's call gives: the `[$` of a `#[$k = $p]`.
fn given_keys(text: &str) -> impl Iterator<Item = usize> {
    let is_key = |after: &str| after_lines(after.trim_start_matches(|c: char| c.is_alphanumeric() || c == '_')).starts_with('=');
    text.match_indices("[$").filter(move |(at, open)| is_key(&text[at + open.len()..])).map(|(at, _)| at)
}

/// The [`Outline`] of a file's text in the edition `year`: empty when it nests too deep, which [`nesting::watch`] hears of.
#[must_use]
pub(crate) fn outline(text: &str, year: u16) -> Outline {
    nesting::tree_in(text, year).map_or_default(|file| outline_of(text, &file))
}

/// [`outline`] of a text that is parsed already.
pub(crate) fn outline_of(text: &str, file: &SourceFile) -> Outline {
    let calls = crate::library_macros::names_called(text).into_iter().map(String::from).collect();
    let Some(attrs) = attrs_of(metas(file.syntax())) else { return Outline { calls, ..Outline::default() } };
    let writes_findings = writes_findings(text, file, &attrs);
    Outline { calls, writes_findings, ..outline_with(text, file, attrs, None, &[]) }
}

/// [`Outline::writes_findings`] of a file. Few files have a macro that writes items, and the others cost a scan.
fn writes_findings(text: &str, file: &SourceFile, attrs: &Attrs) -> bool {
    if !exported_items::may_write_one(text, exported_items::OF_CALLS) {
        return false;
    }
    // The default is edition 2024. What a macro writes may nest too deep to be read: that is for the lints to say, not for this.
    let (found, too_deep) = nesting::watch(|| {
        let (config, others) = (Config::default(), BTreeSet::new());
        let written = exported_items::written(text, file.syntax(), &config, &others);
        !written.is_empty() && has_findings_in(text, file, attrs.clone(), &config, &written)
    });
    found || too_deep
}

/// Whether what macros write for the file, `written`, may have a finding that [`exported_items::OF_CALLS`] are about.
fn has_findings_in(text: &str, file: &SourceFile, attrs: Attrs, config: &Config, written: &[Expanded]) -> bool {
    let demand = Demand { config, exported: false, of_calls: true, definitions: None, only_asks: true };
    outline_with(text, file, attrs, Some(demand), written).has_findings()
}

/// [`Outline::writes_findings`] of what a file's calls of the macros `lent` to it write too, for the lints `on`.
pub(crate) fn writes_findings_by(
    text: &str,
    file: &SourceFile,
    config: &Config,
    lent: (&[Given<'_>], &[HandedOn]),
    on: &[crate::Lint],
) -> bool {
    let calls = exported_items::calls_that_may_write_one(text, file.syntax(), lent.0, on);
    if calls.is_empty() {
        return false;
    }
    let (found, too_deep) = nesting::watch(|| {
        let written = exported_items::written_by(text, file.syntax(), config, lent, Some(&calls));
        let attrs = attrs_of(metas(file.syntax())).filter(|_| !written.is_empty());
        attrs.is_some_and(|attrs| has_findings_in(text, file, attrs, config, &written))
    });
    found || too_deep
}

/// The file and the place there of a byte of a macro that another file defines, by the macro's number ([`Source`]).
pub(crate) type Definitions<'a> = dyn Fn(Source, TextSize) -> Option<(Arc<Path>, At)> + 'a;

/// What an outline that the cache doesn't keep is made for.
#[derive(Clone, Copy)]
pub(crate) struct Demand<'a> {
    pub(crate) config: &'a Config,
    /// Whether it has the candidates of [`crate::exported_items`] and of `absolute_paths`.
    pub(crate) exported: bool,
    /// Whether it has those of [`exported_items::OF_CALLS`] on the items that the file's own macros write.
    pub(crate) of_calls: bool,
    /// Where the macros of other files that the file calls are defined. `None` where only whether there is a finding is asked.
    pub(crate) definitions: Option<&'a Definitions<'a>>,
    /// Whether it is made only for [`Outline::has_findings`].
    pub(crate) only_asks: bool,
}

/// The [`Outline`] of a file's text with the candidates that `demand` asks for in the place of the others, and with what macros write by `written`.
#[must_use]
pub(crate) fn demanded(text: &str, demand: Demand<'_>, written: &dyn Fn(&SyntaxNode) -> Vec<Expanded>) -> Outline {
    let with = |file: SourceFile| {
        let written = written(file.syntax());
        Some(outline_with(text, &file, attrs_of(metas(file.syntax()))?, Some(demand), &written))
    };
    nesting::tree_in(text, demand.config.edition).and_then(with).unwrap_or_default()
}

/// `written` is what the macros that the file calls write, for an outline that is `demanded`.
fn outline_with(text: &str, file: &SourceFile, attrs: Attrs, demanded: Option<Demand<'_>>, written: &[Expanded]) -> Outline {
    // Only an `impl` or a trait in a function's body can be a finding, so other files' bodies aren't read.
    let calls_main = text.contains("main(") || text.contains("main (") || text.contains("main as ");
    let lines = LineIndex::new(text);
    // The outline with the demanded candidates is read for those alone.
    let (imports, writes_globs) = if demanded.is_some() {
        (Vec::new(), false)
    } else {
        crate::work::metered("unused_imports", || {
            (unused_imports::unused(text, file.syntax(), &lines), unused_imports::writes_a_glob(text, file.syntax()))
        })
    };
    let names = StdNames::default();
    let macros = demanded.map(|demand| OwnMacros::new(text, file.syntax(), &names, demand.config.edition));
    let reader = Reader {
        text,
        lines,
        calls: Rc::new(written.iter().map(|made| (made.of.clone(), made)).collect()),
        made: None,
        seen_above: None,
        imports: RefCell::new(imports),
        rules: OnceCell::new(),
        bodies: may_need_safety_docs(text),
        calls_main,
        has_async: text.contains("async"),
        has_unsafe: text.contains("unsafe"),
        may_have_sections: safety_doc::names_safety(text),
        demanded,
        macros: macros.as_ref(),
        paths: given_paths(text).filter_map(|at| u32::try_from(at).ok()).map(TextSize::from).collect(),
        keys: given_keys(text).filter_map(|at| u32::try_from(at).ok()).map(TextSize::from).collect(),
        loops: over_one(text).filter_map(|at| u32::try_from(at).ok()).map(TextSize::from).collect(),
    };
    let mut items = Vec::new();
    for item in file.items() {
        reader.item(&item, &mut items);
    }
    // An outline that only says whether there are findings needs none of the rest.
    let is_read = demanded.is_none_or(|demand| !demand.only_asks);
    let long_docs = if is_read { crate::work::metered("exported_docs", || exported_docs::too_long(file.syntax())) } else { None };
    let of_the_rest = || (crate::deprecated::deprecates(text, file.syntax()), crate::deprecated::own_macros(text));
    let (deprecates, own_macros) = if is_read { crate::work::metered("deprecated", of_the_rest) } else { <_>::default() };
    Outline {
        attrs,
        long_docs: long_docs.map(|at| reader.at(at)),
        deprecates,
        own_macros,
        writes_globs,
        calls: Vec::new(),
        writes_findings: false,
        items,
    }
}

/// An attribute that applies to `node`, with the predicate of the `cfg_attr` around it when a clippy run doesn't
/// settle it.
pub(crate) enum Meta {
    Attr(Option<String>, ast::Meta),
    Doc(ast::AnyComment),
}

fn flatten(meta: ast::Meta, when: Option<&str>, out: &mut Vec<Meta>) {
    match meta {
        ast::Meta::CfgAttrMeta(m) => {
            let predicate: String = m.cfg_predicate().map_or_default(|p| squeeze(p.syntax()));
            let open = match cfg::known(&predicate) {
                Some(false) => return,
                Some(true) => when.map(str::to_string),
                None => Some(when.map_or_else(|| predicate.clone(), |w| format!("all({w},{predicate})"))),
            };
            for inner in m.metas() {
                flatten(inner, open.as_deref(), out);
            }
        }
        ast::Meta::UnsafeMeta(m) => {
            if let Some(inner) = m.meta() {
                flatten(inner, when, out);
            }
        }
        other => out.push(Meta::Attr(when.map(str::to_string), other)),
    }
}

/// The attributes and doc comments of the item `node`, outer then inner, in source order.
pub(crate) fn metas(node: &SyntaxNode) -> Vec<Meta> {
    let mut out = Vec::new();
    let Some(item) = ast::AnyHasAttrs::cast(node.clone()) else { return out };
    let inner = item.inner_attributes_node().filter(|n| n != node);
    // Each child is looked at, and a block's are its statements.
    let children = counted(node.children().chain(inner.iter().flat_map(SyntaxNode::children)));
    for attr in children.filter_map(ast::AnyAttr::cast) {
        match attr {
            ast::AnyAttr::Attr(a) => {
                if let Some(meta) = a.meta() {
                    flatten(meta, None, &mut out);
                }
            }
            ast::AnyAttr::DocComment(d) => {
                let tokens = d.syntax().children_with_tokens().filter_map(NodeOrToken::into_token);
                out.extend(tokens.filter_map(ast::AnyComment::cast).map(Meta::Doc));
            }
        }
    }
    out
}

/// How [`given_cfg`] ends. It holds nowhere, and nobody writes it.
const GIVEN: &str = ",any())";

/// The predicate that a `cfg_attr(when, cfg(predicate))` puts on an item. It ends in a way that tells it from one that is written out,
/// since clippy looks at the `cfg` that is left after expansion.
fn given_cfg(when: &str, predicate: &str) -> String {
    format!("any(not({when}),{predicate}{GIVEN}")
}

/// The `when` and the `predicate` of [`given_cfg`].
pub(crate) fn cfg_given(text: &str) -> Option<(&str, &str)> {
    let mut parts = cfg::split(text.strip_suffix(GIVEN)?.strip_prefix("any(")?).into_iter();
    let when = parts.next()?.strip_prefix("not(")?.strip_suffix(')')?;
    parts.next().filter(|_| parts.next().is_none()).map(|predicate| (when, predicate))
}

/// Whether an attribute is one that rustc expands, or may be: a derive and `test` are too. `first` is the first token of `meta`.
fn may_be_a_macro(meta: &SyntaxNode, first: &SyntaxToken) -> bool {
    // The nodes around a token are there already: to ask for the next one makes it.
    let paths = first.parent_ancestors().take_while(|n| n != meta).filter(|n| n.kind() == SyntaxKind::PATH);
    !leaves_the_code(first.text(), paths.count() > 1)
}

/// The attributes that [`Attrs`] keeps something of.
const HANDED_DOWN: &[&str] = &["allow", "cfg", "deny", "doc", "expect", "forbid", "test", "warn"];

/// What `metas` hand down; `None` when a `cfg` among them is off in every clippy run.
pub(crate) fn attrs_of(metas: Vec<Meta>) -> Option<Attrs> {
    attrs_and_macros(metas).map(|(attrs, _)| attrs)
}

/// [`attrs_of`], and whether one of `metas` may be a macro ([`may_be_a_macro`]).
fn attrs_and_macros(metas: Vec<Meta>) -> Option<(Attrs, bool)> {
    let (mut out, mut has_a_macro) = (Attrs::default(), false);
    let (mut levels, mut cfgs) = (Vec::new(), Vec::new());
    for meta in metas {
        let Meta::Attr(when, meta) = meta else { continue };
        // Most attributes are none of these, and their texts cost the most here.
        let first = meta.syntax().first_token();
        has_a_macro = has_a_macro || first.as_ref().is_some_and(|first| may_be_a_macro(meta.syntax(), first));
        let named = first.is_some_and(|t| HANDED_DOWN.contains(&t.text()));
        if !named || matches!(meta, ast::Meta::KeyValueMeta(_)) {
            continue;
        }
        let text = squeeze(meta.syntax());
        if let Some(predicate) = text.strip_prefix("cfg(").and_then(|t| t.strip_suffix(')')) {
            let predicate = match when {
                Some(w) => given_cfg(&w, predicate),
                None => predicate.to_string(),
            };
            match cfg::known(&predicate) {
                Some(false) => return None,
                Some(true) => {}
                None => {
                    out.test |= predicate == "test";
                    cfgs.push(predicate);
                }
            }
        } else if let Some(list) = text.strip_prefix("doc(").and_then(|t| t.strip_suffix(')')) {
            // Hidden under a `cfg` that nagz can't settle: hidden, so a build of clippy's may find more.
            out.hidden |= cfg::split(list).contains(&"hidden");
        } else if text == "test" {
            out.test = true;
        } else if ["allow(", "expect(", "warn(", "deny(", "forbid("].iter().any(|k| text.starts_with(k)) {
            levels.push(match when {
                Some(w) => format!("cfg_attr({w},{text})"),
                None => text,
            });
        }
    }
    (out.levels, out.cfg) = (Trail::from(levels), Trail::from(cfgs));
    Some((out, has_a_macro))
}

/// What the attributes of `node` and of what it is in say, up to its file; `None` when one takes it out of every build. `said` keeps what
/// each node says, as a long body has many children to look for an attribute among.
pub(crate) fn attrs_between(node: &SyntaxNode, said: &mut HashMap<SyntaxNode, Option<Attrs>>) -> Option<Attrs> {
    let mut around: Vec<SyntaxNode> = node.ancestors().filter(|a| a.kind() != SyntaxKind::SOURCE_FILE).collect();
    around.reverse();
    around.into_iter().try_fold(Attrs::default(), |all, node| {
        let own = said.entry(node).or_insert_with_key(|node| attrs_of(metas(node)));
        Some(all.then(own.as_ref()?))
    })
}

pub(crate) fn vis(item: &impl HasVisibility) -> Vis {
    match item.visibility().map(|v| v.kind()) {
        Some(VisibilityKind::Pub) => Vis::Public,
        None | Some(VisibilityKind::PubSelf) => Vis::Private,
        Some(_) => Vis::Crate,
    }
}

/// The constructor of a struct that has one, with who can name it: those who can name all its fields.
fn constructor(s: &ast::Struct, cfg: &Trail) -> Option<Item> {
    let fields = match s.field_list() {
        Some(ast::FieldList::RecordFieldList(_)) => return None,
        Some(ast::FieldList::TupleFieldList(l)) => l.fields().map(|f| vis(&f)).min(),
        None => None,
    };
    Some(Item::Value { name: name(s), vis: fields.unwrap_or(Vis::Public).min(vis(s)), cfg: cfg.clone(), late: false })
}

/// The items of the `extern` block `b`, which has the attributes `attrs`.
fn foreign(b: &ast::ExternBlock, attrs: &Attrs, out: &mut Vec<Item>) {
    for item in b.extern_item_list().into_iter().flat_map(|l| l.extern_items()) {
        let before = out.len();
        let Some((own, is_late)) = attrs_and_macros(metas(item.syntax())) else { continue };
        let cfg = attrs.then(&own).cfg;
        match &item {
            ast::ExternItem::Fn(f) => out.push(Item::Value { name: name(f), vis: vis(f), cfg, late: false }),
            ast::ExternItem::Static(s) => out.push(Item::Value { name: name(s), vis: vis(s), cfg, late: false }),
            ast::ExternItem::TypeAlias(t) => {
                out.push(type_item(t, cfg, Vec::new()));
            }
            ast::ExternItem::MacroCall(_) => {}
        }
        if is_late {
            out[before..].iter_mut().for_each(Item::set_late);
        }
    }
}

/// Has `item` a lifetime among its parameters?
fn has_lifetimes(item: &impl HasGenericParams) -> bool {
    item.generic_param_list().is_some_and(|list| list.lifetime_params().next().is_some())
}

/// A type of the predicates `cfg`, another name for `alias`.
fn type_item(item: &(impl HasGenericParams + HasName + HasVisibility), cfg: Trail, alias: Vec<String>) -> Item {
    Item::Type { name: name(item), vis: vis(item), cfg, alias, lifetimes: has_lifetimes(item), late: false }
}

fn name(item: &impl HasName) -> String {
    item.name().map_or_default(|n| bare(n.text()))
}

/// `r#type` is the name `type`.
pub(crate) fn bare(name: &str) -> String {
    name.strip_prefix("r#").unwrap_or(name).to_string()
}

/// `a::b::<T>::c` as `a`, `b`, `c`; a leading `::` is an empty first name. `None` for `<T as Trait>::c`.
pub(crate) fn segments(path: &ast::Path) -> Option<Vec<String>> {
    let mut out = match path.qualifier() {
        Some(q) => segments(&q)?,
        None => Vec::new(),
    };
    let segment = path.segment()?;
    if segment.coloncolon_token().is_some() && out.is_empty() {
        out.push(String::new());
    }
    out.push(bare(segment.name_ref()?.text()));
    Some(out)
}

/// The path of the type an `impl` is for: `dyn Trait + Send` is its trait. Empty for one with no name.
pub(crate) fn type_path(ty: Option<ast::Type>) -> Vec<String> {
    let path = match ty {
        Some(ast::Type::PathType(p)) => p.path(),
        Some(ast::Type::ParenType(p)) => return type_path(p.ty()),
        Some(ast::Type::DynTraitType(d)) => {
            let first = d.type_bound_list().and_then(|l| l.bounds().find_map(|b| b.ty()));
            return type_path(first);
        }
        _ => None,
    };
    path.as_ref().and_then(segments).unwrap_or_default()
}

fn uses(tree: &ast::UseTree, above: &Trail, vis: Vis, cfg: &Trail, out: &mut Vec<Item>) {
    let mut own = Vec::new();
    if let Some(p) = tree.path() {
        let Some(more) = segments(&p) else { return };
        own = more;
    }
    if let Some(list) = tree.use_tree_list() {
        let path = above.then(own);
        for tree in list.use_trees() {
            uses(&tree, &path, vis, cfg, out);
        }
        return;
    }
    if tree.star_token().is_some() {
        out.push(Item::Use(Use { vis, path: above.then(own), name: None, cfg: cfg.clone(), late: false }));
        return;
    }
    // `a::{self}` is `a`.
    if above.len() + own.len() > 1 && own.last().is_some_and(|s| s == "self") {
        own.pop();
    }
    let path = above.then(own);
    let name = match tree.rename() {
        Some(r) => name(&r),
        None => path.last().cloned().unwrap_or_default(),
    };
    out.push(Item::Use(Use { vis, path, name: Some(name), cfg: cfg.clone(), late: false }));
}

struct Reader<'a> {
    text: &'a str,
    lines: LineIndex,
    /// What the calls of the macros that are known write, by the call, where it is looked for ([`demanded`]).
    calls: Rc<HashMap<SyntaxNode, &'a Expanded>>,
    /// The `macro_rules!` by their names, each with where it is in scope and whether it loads no file: read for the first call of one name.
    rules: OnceCell<HashMap<String, Vec<(TextRange, Writes)>>>,
    /// What a call writes, when that is the text, with the file's own.
    made: Option<(&'a Expanded, &'a str, &'a LineIndex)>,
    /// What [`private_items::seen_above`] says of the call that wrote that, when another call wrote it.
    seen_above: Option<bool>,
    /// Whether to look at methods and for items in blocks: something in the file may need safety docs.
    bodies: bool,
    /// Whether the file may call `main`, or a name that a `use` gives it: it has the text of a call or of a rename.
    calls_main: bool,
    /// Whether the file may have an `async fn`, which `unused_async` may leave to the crate.
    has_async: bool,
    /// The file has the word `unsafe`.
    has_unsafe: bool,
    /// Whether it has a word of a safety section's heading.
    may_have_sections: bool,
    /// The options of the lints whose candidates [`demanded`] has, where they are looked for.
    demanded: Option<Demand<'a>>,
    /// The macros of the file, for those of them that ask which of its calls are std's.
    macros: Option<&'a OwnMacros<'a>>,
    /// Where the file may give a module's file by its path.
    paths: Vec<TextSize>,
    /// Where it has an attribute whose key a macro's call gives.
    keys: Vec<TextSize>,
    /// Where it may have a `for` over one element, which `single_element_loop` may leave to the crate.
    loops: Vec<TextSize>,
    /// Its `use`s and items with names that nothing in it asks for, the last first, until the items that have them are read.
    imports: RefCell<Vec<(SyntaxNode, Unused)>>,
}

/// Those of `places`, which are in order, that are in `node`.
fn those_in<'a>(places: &'a [TextSize], node: &SyntaxNode) -> &'a [TextSize] {
    let range = node.text_range();
    &places[places.partition_point(|at| *at < range.start())..places.partition_point(|at| *at < range.end())]
}

impl Reader<'_> {
    fn at(&self, offset: TextSize) -> At {
        let (line, column) = self.lines.position(self.text, offset);
        At { line, column }
    }

    /// `node` as a finding, if its docs may lack a safety section.
    fn undocumented(&self, node: &SyntaxNode, attrs: &Attrs, public: bool) -> Option<Undocumented> {
        // Another outline has what the file writes itself.
        if self.demanded.is_some_and(|demand| self.made.is_none() || !demand.of_calls) {
            return None;
        }
        let docs = safety_doc::docs(&metas(node))?;
        let (file, at) = self.place(crate::Lint::MissingSafetyDoc, node, head_start(node))?;
        Some(Undocumented { file, at, attrs: attrs.clone(), public, docs })
    }

    /// A function, if it is unsafe to call: so is a safe one with `#[target_feature]`, to clippy.
    fn function(&self, f: &ast::Fn, attrs: &Attrs) -> Option<Undocumented> {
        let features =
            || metas(f.syntax()).iter().any(|m| matches!(m, Meta::Attr(None, m) if squeeze(m.syntax()).starts_with("target_feature(")));
        (f.unsafe_token().is_some() || features()).then(|| self.undocumented(f.syntax(), attrs, vis(f) == Vis::Public))?
    }

    /// The methods of a trait or an `impl`, and the blocks in them.
    fn methods(&self, list: Option<ast::AssocItemList>, out: &mut Vec<Item>) -> Vec<Undocumented> {
        let mut methods = Vec::new();
        let list = list.filter(|_| self.bodies || self.made.is_some());
        for item in list.into_iter().flat_map(|l| l.assoc_items()) {
            let Some(attrs) = attrs_of(metas(item.syntax())) else { continue };
            if let ast::AssocItem::Fn(f) = &item {
                methods.extend(self.function(f, &attrs));
            }
            self.block(item.syntax(), &attrs, out);
        }
        methods
    }

    /// The blocks with items under `node`, an item with the attributes `attrs`.
    fn block(&self, node: &SyntaxNode, attrs: &Attrs, out: &mut Vec<Item>) {
        if !self.bodies {
            return;
        }
        let mut items = Vec::new();
        self.nested(node, &mut items);
        if !items.is_empty() {
            out.push(Item::Block { attrs: attrs.clone(), items });
        }
    }

    /// A `#[path]` in a body, where rustc takes a `mod` of a file that has one: the crate's walk doesn't follow it, so it is
    /// kept as a macro that may load a file from anywhere.
    fn path_in_a_body(&self, node: &SyntaxNode, attrs: &Attrs, out: &mut Vec<Item>) {
        let (here, keys) = (those_in(&self.paths, node), those_in(&self.keys, node));
        if here.is_empty() && keys.is_empty() {
            return;
        }
        // One walk for them all: to find a token by its place takes a look at each one beside it.
        let tokens = node.descendants_with_tokens().filter_map(NodeOrToken::into_token);
        // Each place is that of the word: after the `r#` of a raw one.
        let word = |t: &SyntaxToken| t.text_range().end() - TextSize::of("path");
        let mut paths =
            tokens.filter(|t| t.kind() == SyntaxKind::IDENT && bare(t.text()) == "path" && here.binary_search(&word(t)).is_ok());
        // A `macro_rules!` of the body, whose calls give the key.
        let has_a_mod = |rules: &SyntaxNode| !out_of_line_mods(rules).is_empty();
        let by_key = || node.descendants().any(|n| n.kind() == SyntaxKind::MACRO_RULES && names_a_path(&n) && has_a_mod(&n));
        // With an `unsafe` in the file the walk follows the `mod`s in blocks, but for those of foreign items.
        let walked = self.bodies && node.kind() != SyntaxKind::EXTERN_BLOCK;
        if walked && !matches!(node.kind(), SyntaxKind::FN | SyntaxKind::CONST | SyntaxKind::STATIC) {
            // One in a discriminant, an array's length or a parameter's default: those of members are there already.
            self.block(node, attrs, out);
        }
        if paths.any(|path| gives_a_file(&path, walked)) || (!keys.is_empty() && by_key()) {
            let anywhere = Item::Macro {
                name: String::new(),
                in_use: Vec::new(),
                words: Vec::new(),
                mods: Vec::new(),
                paths: true,
                cfg: Trail::new(),
                plain: false,
                no_types: false,
            };
            out.push(Item::Block { attrs: attrs.clone(), items: vec![anywhere] });
        }
    }

    fn nested(&self, node: &SyntaxNode, out: &mut Vec<Item>) {
        for child in node.children() {
            if let Some(list) = ast::StmtList::cast(child.clone()) {
                let mut items = Vec::new();
                for statement in list.statements() {
                    if let ast::Stmt::Item(item) = statement {
                        self.item(&item, &mut items);
                    }
                }
                self.nested(&child, &mut items);
                if !items.is_empty() {
                    out.push(Item::Block { attrs: Attrs::default(), items });
                }
            } else if !ast::Item::can_cast(child.kind()) {
                self.nested(&child, out);
            }
        }
    }

    fn item(&self, item: &ast::Item, out: &mut Vec<Item>) {
        self.item_under(item, &Attrs::default(), out);
    }

    /// The [`Item::Macro`] of `call`.
    fn macro_call(&self, call: &ast::MacroCall, attrs: Attrs) -> Item {
        let node = call.syntax();
        let (in_use, words) = macro_words(node);
        let name = call.path().and_then(|p| p.segment()).and_then(|s| s.name_ref()).map_or_else(String::new, |n| bare(n.text()));
        let (mods, paths) = (out_of_line_mods(node), names_a_path(node));
        let cfg = if attrs.cfg.is_empty() || crate::syntax::impls::has_a_macro(node) { Trail::new() } else { attrs.cfg };
        let writes = self.writes(call, &name);
        let (plain, no_types) = (writes != Writes::Anything, writes == Writes::NoTypes);
        Item::Macro { name, in_use, words, mods, paths, cfg, plain, no_types }
    }

    /// What `call`, of a macro `name`, is seen to write no more than. It is seen where a `macro_rules!` before it, which it is in the scope of, has
    /// the name, by what any of that name in the file writes and what the call gives. No attribute of the call itself may be a macro, which
    /// may write anything.
    fn writes(&self, call: &ast::MacroCall, name: &str) -> Writes {
        let of = |node: &SyntaxNode| {
            let tokens = node.descendants_with_tokens().filter_map(NodeOrToken::into_token);
            let of_token = |t: SyntaxToken| match t.text() {
                "mod" | "!" | "#" => Writes::Anything,
                "use" | "struct" | "enum" | "union" | "type" | "trait" | "extern" | "macro" => Writes::NoFile,
                _ => Writes::NoTypes,
            };
            tokens.map(of_token).min().unwrap_or(Writes::NoTypes)
        };
        let read = || {
            let mut all: HashMap<String, Vec<(TextRange, Writes)>> = HashMap::new();
            let root = call.syntax().ancestors().last().filter(|_| self.text.contains("macro_rules"));
            let rules = root.into_iter().flat_map(|root| nodes(&root, |kind| kind == SyntaxKind::MACRO_RULES).collect::<Vec<_>>());
            for rules in rules.filter_map(ast::MacroRules::cast) {
                let (Some(name), Some(around)) = (rules.name(), rules.syntax().parent()) else { continue };
                let scope = TextRange::new(rules.syntax().text_range().end(), around.text_range().end());
                // One that some build lacks leaves the name to a macro of another crate there.
                let is_there = !own_attrs(rules.syntax()).any(|a| a.starts_with("cfg"));
                let body = rules.token_tree().filter(|_| is_there);
                all.entry(bare(name.text())).or_default().push((scope, body.map_or(Writes::Anything, |body| of(body.syntax()))));
            }
            all
        };
        if call.path().is_none_or(|path| path.qualifier().is_some()) {
            return Writes::Anything;
        }
        let at = call.syntax().text_range();
        let of_name = self.rules.get_or_init(read).get(name).filter(|all| all.iter().any(|(scope, _)| scope.contains_range(at)));
        let Some(least) = of_name.and_then(|all| all.iter().map(|(_, writes)| *writes).min()) else { return Writes::Anything };
        let given = || call.token_tree().map_or(Writes::Anything, |given| of(given.syntax()));
        if least == Writes::Anything || crate::syntax::impls::has_a_macro(call.syntax()) { Writes::Anything } else { least.min(given()) }
    }

    /// `item`, under the attributes `above` of the macro's call that writes it.
    fn item_under(&self, item: &ast::Item, above: &Attrs, out: &mut Vec<Item>) {
        let node = item.syntax();
        let Some((own, has_a_macro)) = attrs_and_macros(metas(node)) else { return };
        let attrs = above.then(&own);
        // The file of a module that a macro writes isn't among those that are outlined again.
        if self.made.is_some() && matches!(item, ast::Item::Module(m) if m.item_list().is_none()) {
            return;
        }
        let before = out.len();
        self.item_of(item, &attrs, out);
        // What is in a module that a macro writes is there with that.
        if has_a_macro || self.made.is_some() && node.parent().is_some_and(|list| list.kind() == SyntaxKind::SOURCE_FILE) {
            out[before..].iter_mut().for_each(Item::set_late);
        }
        if !matches!(item, ast::Item::Module(_) | ast::Item::MacroCall(_) | ast::Item::MacroRules(_)) {
            self.path_in_a_body(node, &attrs, out);
        }
        let meter = if self.demanded.is_some() { "exported_items" } else { "exports" };
        crate::work::metered(meter, || self.gated(node, &attrs, before, out));
        if !self.calls.is_empty() {
            self.written(item, &attrs, before, out);
        }
        // Those of a module are its items', which took them.
        if node.kind() != SyntaxKind::MODULE && !self.imports.borrow().is_empty() {
            self.imports_in(node, &attrs, out);
        }
    }

    /// What the calls of macros that are known write that are `item`, or in the braces of it when it is an `impl` or a trait: read as if it
    /// were where the call is. The item has the attributes `attrs`, and `before` of `out` are before it.
    fn written(&self, item: &ast::Item, attrs: &Attrs, before: usize, out: &mut Vec<Item>) {
        if !gated::in_modules(item.syntax()) {
            return;
        }
        let list = match item {
            ast::Item::MacroCall(call) => {
                let Some(reader) = self.of_call(call.syntax()) else { return };
                // The call's own `cfg`s are what it writes has too. Its levels are gone with it.
                let own = attrs_of(metas(call.syntax())).map_or(0, |own| own.levels.len());
                let mut attrs = attrs.clone();
                attrs.levels = attrs.levels.up_to(attrs.levels.len() - own);
                let Some((made, ..)) = reader.made else { return };
                // What it writes is seen, so that it may export nothing else. A module of a file of its own is left to the call.
                if out_of_line_mods(&made.root).is_empty()
                    && let Some(call) = out.get_mut(before)
                {
                    *call = Item::Block { attrs: Attrs::default(), items: Vec::new() };
                }
                for item in made.root.children().filter_map(ast::Item::cast) {
                    reader.item_under(&item, &attrs, out);
                }
                return;
            }
            ast::Item::Impl(of) => of.assoc_item_list(),
            ast::Item::Trait(of) => of.assoc_item_list(),
            _ => return,
        };
        let mut undocumented = Vec::new();
        for call in list.into_iter().flat_map(|l| counted(l.syntax().children())).filter(|n| n.kind() == SyntaxKind::MACRO_CALL) {
            let Some(reader) = self.of_call(&call) else { continue };
            let Some(own) = attrs_of(metas(&call)) else { continue };
            let of_call = Attrs { levels: Trail::new(), ..own };
            let attrs = attrs.then(&of_call);
            // The head of the `impl` or the trait is around what the call writes.
            for item in reader.made.iter().flat_map(|(made, ..)| made.root.children()).filter_map(ast::Item::cast) {
                reader.gated(item.syntax(), &attrs, before, out);
                let list = match &item {
                    ast::Item::Impl(of) => of.assoc_item_list(),
                    ast::Item::Trait(of) => of.assoc_item_list(),
                    _ => None,
                };
                let under = |u: Undocumented| Undocumented { attrs: of_call.then(&u.attrs), ..u };
                undocumented.extend(reader.methods(list, &mut Vec::new()).into_iter().map(under));
                reader.written(&item, &attrs, before, out);
            }
        }
        if undocumented.is_empty() {
            return;
        }
        match item {
            ast::Item::Impl(of) if of.trait_().is_none() => {
                out.push(Item::Impl { of: type_path(of.self_ty()), attrs: attrs.clone(), methods: undocumented });
            }
            ast::Item::Trait(_) => {
                if let Some(Item::Trait { methods, .. }) = out.get_mut(before) {
                    methods.extend(undocumented);
                }
            }
            _ => {}
        }
    }

    /// A reader of what `call` writes, when it is a call of a macro that is known and can be expanded. `None` where an attribute of
    /// the call, or of what is around it, may rewrite it: what it writes is in a tree of its own, which doesn't have them.
    fn of_call(&self, call: &SyntaxNode) -> Option<Reader<'_>> {
        let made = *self.calls.get(call).filter(|_| !is_rewritten(call))?;
        let (text, lines) = self.made.map_or((self.text, &self.lines), |(_, text, lines)| (text, lines));
        Some(Reader {
            text: &made.text,
            lines: LineIndex::new(&made.text),
            calls: Rc::clone(&self.calls),
            made: Some((made, text, lines)),
            seen_above: self.made.and_then(|(made, ..)| private_items::seen_above(made, call, self.seen_above)),
            imports: RefCell::default(),
            rules: OnceCell::new(),
            // Only what the crate exports is asked of it.
            bodies: false,
            calls_main: false,
            has_async: false,
            has_unsafe: false,
            may_have_sections: false,
            demanded: self.demanded,
            macros: None,
            paths: Vec::new(),
            keys: Vec::new(),
            loops: Vec::new(),
        })
    }

    /// Where the file, or the one that it names, has the finding of `lint` on `node` at `start`. `None` when a macro writes what it is on and rustc's place for
    /// it isn't known.
    fn place(&self, lint: crate::Lint, node: &SyntaxNode, start: TextSize) -> Option<(Option<Arc<Path>>, At)> {
        let Some((made, text, lines)) = self.made else { return Some((None, self.at(start))) };
        if lint == crate::Lint::MissingDocsInPrivateItems && private_items::seen_above(made, node, self.seen_above) == Some(false) {
            return None;
        }
        // Clippy has the finding from the start to the name.
        if lint == crate::Lint::RedundantPubCrate && made.is_named_in_another_file(node) {
            return None;
        }
        // Clippy asks of most of these lints whether a macro wrote the item.
        let of_a_call = private_items::LINTS.contains(&lint) && lint != crate::Lint::RedundantPubCrate;
        let within = match lint.within() {
            Within::Nothing if of_a_call => Within::Given,
            Within::Nothing => Within::Written,
            within => within,
        };
        let whole = crate::source::compared_whole(lint, node, start);
        let (of, start) = made.place(node, start, None, lint).filter(|_| made.has(whole.as_ref().unwrap_or(node), within))?;
        if of != 0 {
            let Some(definitions) = self.demanded.and_then(|demand| demand.definitions) else { return Some((None, At::default())) };
            return definitions(of, start).map(|(file, at)| (Some(file), at));
        }
        let (line, column) = lines.position(text, start);
        Some((None, At { line, column }))
    }

    /// The `use`s and items in `node`, an item with the attributes `attrs`, or itself, that no item in it took.
    fn imports_in(&self, node: &SyntaxNode, attrs: &Attrs, out: &mut Vec<Item>) {
        let range = node.text_range();
        // The last in the file is the first here, and the items are read in order.
        let mut imports = self.imports.borrow_mut();
        let from_on = |at: TextSize| move |(u, _): &(SyntaxNode, Unused)| u.text_range().start() >= at;
        let (from, to) = (imports.partition_point(from_on(range.end())), imports.partition_point(from_on(range.start())));
        let mut said: HashMap<SyntaxNode, Option<Attrs>> = HashMap::new();
        for (u, unused) in imports.drain(from..to).rev() {
            let mut between: Vec<SyntaxNode> = u.ancestors().take_while(|a| a != node).collect();
            between.reverse();
            let own = between.into_iter().try_fold(attrs.clone(), |all, around| {
                let more = said.entry(around).or_insert_with_key(|around| attrs_of(metas(around)));
                Some(all.then(more.as_ref()?))
            });
            out.extend(own.map(|attrs| Item::Unused(Unused { attrs, ..unused })));
        }
    }

    /// The candidates of `node`: those of every run, or those that are looked for where something turns their lints on.
    fn candidates(&self, node: &SyntaxNode) -> Vec<gated::Candidate> {
        if let Some(Demand { config, exported, of_calls, .. }) = self.demanded {
            let mut out = Vec::new();
            if of_calls && self.made.is_some() {
                crate::work::metered("exports", || {
                    crate::item_names::candidates(node, &mut out);
                    crate::item_names::inception_by_a_call(node, &mut out);
                    crate::syntax::impls::to_string_by_a_call(node, &mut out);
                });
                exported_docs::candidates(node, true, false, &mut out);
                crate::syntax::uses::unused_async::candidates(node, &mut out);
                // A function that another file may name has no finding of its file's that a macro could take back.
                out.retain(|c| exported_items::OF_CALLS.contains(&c.lint) && !matches!(c.via, Via::Unnamed(_)));
            }
            if exported {
                exported_items::candidates(node, &mut out);
                if let Some(own) = self.macros.filter(|_| config.on.has(crate::Lint::MissingPanicsDoc)) {
                    may_panic::candidates(node, false, config, own, &mut out);
                }
                crate::work::metered("private_items", || private_items::candidates(node, config, &mut out));
                if self.made.is_none() {
                    crate::work::metered("absolute_paths", || crate::syntax::absolute_paths::candidates(node, config, &mut out));
                }
            }
            return out;
        }
        let mut out = gated::candidates(node);
        exported_docs::candidates(node, self.may_have_sections, false, &mut out);
        if self.calls_main {
            crate::main_recursion::candidates(node, &mut out);
        }
        if self.has_async {
            crate::syntax::uses::unused_async::candidates(node, &mut out);
        }
        if self.has_unsafe {
            crate::metavars::candidates(node, &mut out);
        }
        // Those of a module's items are theirs.
        if node.kind() != SyntaxKind::MODULE && !those_in(&self.loops, node).is_empty() {
            loops::candidates(node, &mut out);
        }
        out
    }

    /// The candidates of `node` that wait for what the crate exports, after the items that it made.
    fn gated(&self, node: &SyntaxNode, attrs: &Attrs, before: usize, out: &mut Vec<Item>) {
        let exportable = gated::may_export(node);
        let candidates = self.candidates(node);
        // What each node between says, once for all the candidates in it: a long body has many.
        let mut said: HashMap<SyntaxNode, Option<Attrs>> = HashMap::new();
        for c in candidates {
            // What can't be exported has been reported by the file.
            let gate = match &c.via {
                Via::Item if exportable && out.len() > before => Gate::Item { back: out.len() - before },
                Via::Method(of) if gated::exportable_method(&c.node) => Gate::Type(of.clone()),
                Via::Entry(path) => Gate::Entry(path.clone()),
                Via::Unnamed(name) => Gate::Unnamed(name.clone()),
                Via::Lacks(what) => Gate::Lacks(what.clone()),
                Via::Has(what) => Gate::Has(what.clone()),
                Via::Elsewhere(of) => Gate::Elsewhere(of.clone()),
                Via::ByMacro(name) => Gate::ByMacro(name.clone()),
                Via::Jumps(calls) => Gate::Jumps(calls.clone()),
                Via::Expands { name, public } => Gate::Expands { name: name.clone(), public: *public },
                Via::InOneNamed(name) => Gate::InOneNamed(name.clone()),
                Via::Placed(placed) => Gate::Placed { back: out.len() - before, placed: placed.clone() },
                // Those of what nothing exports are made here too.
                Via::Item if private_items::LINTS.contains(&c.lint) && out.len() > before => Gate::Item { back: out.len() - before },
                _ if private_items::LINTS.contains(&c.lint) => Gate::Never,
                // What nothing exports waits for its traits, if it has any.
                Via::Never if c.asks.is_some() => Gate::Never,
                _ if !c.traits.is_empty() || !c.hides.is_empty() => Gate::Never,
                _ => continue,
            };
            // The attributes of what is between the item and the node that the lint is at.
            let mut own = Some(attrs.clone());
            let mut between: Vec<SyntaxNode> = c.node.ancestors().take_while(|a| a != node).collect();
            between.reverse();
            for around in between {
                let more = said.entry(around).or_insert_with_key(|around| attrs_of(metas(around)));
                own = own.and_then(|own| more.as_ref().map(|more| own.then(more)));
            }
            let (Some(attrs), Some((file, at))) = (own, self.place(c.lint, &c.node, c.start)) else { continue };
            // An edit of a definition would be one of all its calls.
            let (suggestion, message) = if c.lint.suggests() && self.made.is_none() {
                let (config, docs) = (crate::Config::default(), crate::suggest::Docs::default());
                crate::suggest::beside(c.lint, self.text, (&c.node, c.start), c.message, &config, &docs)
            } else {
                (None, c.message)
            };
            out.push(Item::Gated(Pending {
                lint: c.lint,
                file,
                at,
                message,
                suggestion,
                attrs,
                when: c.when,
                gate,
                traits: c.traits,
                hides: c.hides,
                asks: c.asks,
                unbuilt: c.unbuilt,
                spare: c.spare,
                unless: self.demanded.map_or_else(Vec::new, |_| exported_items::spared_under(c.lint, &c.node)),
            }));
        }
    }

    fn item_of(&self, item: &ast::Item, attrs: &Attrs, out: &mut Vec<Item>) {
        let node = item.syntax();
        let attrs = attrs.clone();
        match item {
            ast::Item::Module(m) => {
                let items = m.item_list().map(|list| {
                    let mut items = Vec::new();
                    list.items().for_each(|i| self.item(&i, &mut items));
                    items
                });
                let paths = metas(node).into_iter().filter_map(path_attr).collect();
                // A plain comment above it is the node's and not the item's.
                let comment = |k| matches!(k, SyntaxKind::COMMENT | SyntaxKind::WHITESPACE);
                let first = node.children_with_tokens().find(|c| !comment(c.kind()));
                let start = self.at(first.map_or(node.text_range().start(), |c| c.text_range().start()));
                let head = self.at(crate::source::head_start(node));
                let is_doc = |m: &Meta| match m {
                    Meta::Doc(_) => true,
                    Meta::Attr(_, m) => m.syntax().first_token().is_some_and(|t| t.text() == "doc"),
                };
                let docs = metas(node).iter().any(is_doc);
                let name = module_name(m).unwrap_or_default();
                let is_odd = items.is_none() && !crate::syntax::cases::is_snake_case(&name);
                let odd_name = m.name().filter(|_| is_odd).map(|n| self.at(n.syntax().text_range().start()));
                out.push(Item::Mod(Mod { name, vis: vis(m), attrs, start, head, docs, odd_name, paths, items, late: false }));
            }
            ast::Item::Use(u) => {
                if let Some(tree) = u.use_tree() {
                    uses(&tree, &Trail::new(), vis(u), &attrs.cfg, out);
                }
            }
            ast::Item::Fn(f) => {
                let undocumented = self.function(f, &attrs);
                out.push(Item::Fn { name: name(f), vis: vis(f), cfg: attrs.cfg.clone(), undocumented, late: false });
                self.block(node, &attrs, out);
            }
            ast::Item::Trait(t) => {
                let undocumented = t.unsafe_token().and_then(|_| self.undocumented(node, &attrs, vis(t) == Vis::Public));
                let mut blocks = Vec::new();
                let methods = self.methods(t.assoc_item_list(), &mut blocks);
                let lifetimes = has_lifetimes(t);
                out.push(Item::Trait { name: name(t), vis: vis(t), attrs: attrs.clone(), undocumented, methods, lifetimes, late: false });
                if !blocks.is_empty() {
                    out.push(Item::Block { attrs, items: blocks });
                }
            }
            ast::Item::Impl(i) => {
                let mut blocks = Vec::new();
                let methods = self.methods(i.assoc_item_list(), &mut blocks);
                out.extend(crate::work::metered("exports", || {
                    let what = crate::syntax::impls::implemented(i)?;
                    let displayed = if what.of == "Display" { crate::syntax::impls::displayed(i) } else { Vec::new() };
                    Some(Item::Implements { what, cfg: attrs.cfg.clone(), displayed })
                }));
                // The trait documents an impl's methods.
                if i.trait_().is_none() && !methods.is_empty() {
                    out.push(Item::Impl { of: type_path(i.self_ty()), attrs: attrs.clone(), methods });
                }
                if !blocks.is_empty() {
                    out.push(Item::Block { attrs, items: blocks });
                }
            }
            ast::Item::Struct(s) => {
                out.push(type_item(s, attrs.cfg.clone(), Vec::new()));
                out.extend(constructor(s, &attrs.cfg));
            }
            ast::Item::ExternCrate(c) => {
                let Some(of) = c.name_ref().map(|n| bare(n.text())) else { return };
                let name = c.rename().map_or_else(|| of.clone(), |r| name(&r));
                out.push(Item::Use(Use {
                    vis: vis(c),
                    path: vec![String::new(), of].into(),
                    name: Some(name),
                    cfg: attrs.cfg,
                    late: false,
                }));
            }
            ast::Item::ExternBlock(b) => foreign(b, &attrs, out),
            ast::Item::Enum(e) => {
                out.push(type_item(e, attrs.cfg.clone(), Vec::new()));
            }
            ast::Item::Union(u) => {
                out.push(type_item(u, attrs.cfg.clone(), Vec::new()));
            }
            ast::Item::TypeAlias(t) => {
                out.push(type_item(t, attrs.cfg.clone(), type_path(t.ty())));
            }
            ast::Item::Const(c) => {
                out.push(Item::Value { name: name(c), vis: vis(c), cfg: attrs.cfg.clone(), late: false });
                self.block(node, &attrs, out);
            }
            ast::Item::Static(s) => {
                out.push(Item::Value { name: name(s), vis: vis(s), cfg: attrs.cfg.clone(), late: false });
                self.block(node, &attrs, out);
            }
            // What a macro may export, for the lints that wait for the crate's exports.
            ast::Item::MacroCall(call) => out.push(crate::work::metered("exports", || self.macro_call(call, attrs))),
            ast::Item::MacroRules(rules) => crate::work::metered("exports", || {
                out.extend(macro_def(rules));
                let written = crate::syntax::impls::written_by(rules).into_iter();
                out.extend(written.map(|what| Item::Implements { what, cfg: Trail::new(), displayed: Vec::new() }));
            }),
            _ => {}
        }
    }
}

/// Whether `path`, a token in a body, is the key of a `#[path = ".."]` on a `mod`, or may be made one by a macro that has it among
/// its tokens. `walked` says that the `mod`s in bodies are in the outline.
fn gives_a_file(path: &SyntaxToken, walked: bool) -> bool {
    if path.kind() != SyntaxKind::IDENT {
        return false;
    }
    if path.parent_ancestors().any(|a| a.kind() == SyntaxKind::ATTR) {
        // An attribute of another item is none of rustc's `path`s.
        let of = path.parent_ancestors().find(|a| ast::Item::can_cast(a.kind()));
        return !walked && of.is_some_and(|a| a.kind() == SyntaxKind::MODULE);
    }
    // A field `path = ".."` of a call that logs isn't one: it is in no `#[..]` and names no Rust file.
    let in_an_attribute = |a: SyntaxNode| a.prev_sibling_or_token().is_some_and(|b| b.kind() == SyntaxKind::POUND);
    let mut trees = path.parent_ancestors().filter(|a| a.kind() == SyntaxKind::TOKEN_TREE).peekable();
    let after = std::iter::successors(path.next_token(), SyntaxToken::next_token).filter(|t| !t.kind().is_trivia()).nth(1);
    let names_a_file = after.is_some_and(|t| names_rust(t.text().trim_end_matches(['#', '"'])));
    trees.peek().is_some() && (names_a_file || trees.any(in_an_attribute))
}

/// What a macro's call is seen to write no more than, the least known first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Writes {
    Anything,
    /// Nothing that loads a file: it has no `mod`, calls no macro and has no attribute.
    NoFile,
    /// Nor a `use` or a type.
    NoTypes,
}

/// The [`Item::MacroDef`] of a `macro_rules!`, when its body writes a `use`, a `mod` or an attribute, or calls a macro.
fn macro_def(rules: &ast::MacroRules) -> Option<Item> {
    let (in_use, _) = macro_words(rules.syntax());
    let body = rules.token_tree()?;
    let tokens: Vec<_> = body.syntax().descendants_with_tokens().filter_map(NodeOrToken::into_token).collect();
    let writes = tokens.iter().any(|t| matches!(t.text(), "use" | "mod"));
    let mut calls: Vec<String> = tokens
        .windows(2)
        .filter(|w| w[0].kind() == SyntaxKind::IDENT && w[1].kind() == SyntaxKind::BANG)
        .map(|w| bare(w[0].text()))
        .collect();
    calls.sort_unstable();
    calls.dedup();
    let (mods, paths) = (!out_of_line_mods(rules.syntax()).is_empty(), writes && names_a_path(rules.syntax()));
    let has_an_attribute = || tokens.iter().any(|t| t.kind() == SyntaxKind::POUND);
    let name = rules.name().filter(|_| writes || !calls.is_empty() || has_an_attribute())?;
    Some(Item::MacroDef { name: bare(name.text()), in_use, writes, calls, mods, paths })
}

/// Do the tokens of a macro have `path =`, as a `#[path = ".."]` does, or a `#[$key =` that a call may make one?
fn names_a_path(node: &SyntaxNode) -> bool {
    // Whether the token before is a `[`, a `$` after one, and a key.
    let (mut open, mut dollar, mut key) = (false, false, false);
    node.descendants_with_tokens().filter_map(NodeOrToken::into_token).filter(|t| !t.kind().is_trivia()).any(|t| {
        let found = key && t.kind() == SyntaxKind::EQ;
        key = t.text() == "path" || (dollar && t.kind() == SyntaxKind::IDENT);
        dollar = open && t.kind() == SyntaxKind::DOLLAR;
        open = t.kind() == SyntaxKind::L_BRACK;
        found
    })
}

/// The words in the tokens of a macro: those after a `use` (up to its `;`) or a `mod`, and all of them.
fn macro_words(node: &SyntaxNode) -> (Vec<String>, Vec<String>) {
    let (mut in_use, mut all) = (Vec::new(), Vec::new());
    let (mut using, mut module) = (false, false);
    for token in node.descendants_with_tokens().filter_map(NodeOrToken::into_token) {
        match (token.kind(), token.text()) {
            (SyntaxKind::IDENT, text) => {
                let word = bare(text);
                if using || module {
                    in_use.push(word.clone());
                }
                all.push(word);
                module = false;
            }
            (_, "use") => using = true,
            (_, "mod") => module = true,
            (SyntaxKind::SEMICOLON, _) => using = false,
            _ => {}
        }
    }
    for list in [&mut in_use, &mut all] {
        list.sort_unstable();
        list.dedup();
    }
    (in_use, all)
}

/// The names of the modules of files of their own that the tokens of a macro may declare: a `mod` whose name (a word, or
/// `$` and a word) is followed by `;`.
pub(crate) fn out_of_line_mods(node: &SyntaxNode) -> Vec<String> {
    let mut mods = Vec::new();
    // What follows the last `mod`: `$`, then the name.
    let (mut after_mod, mut dollar, mut name) = (false, false, None::<String>);
    for token in node.descendants_with_tokens().filter_map(NodeOrToken::into_token).filter(|t| !t.kind().is_trivia()) {
        match (after_mod, name.take()) {
            (true, Some(word)) => {
                if token.kind() == SyntaxKind::SEMICOLON {
                    mods.push(word);
                }
                after_mod = false;
            }
            (true, None) if token.kind() == SyntaxKind::DOLLAR && !dollar => dollar = true,
            (true, None) => {
                let word = bare(token.text());
                name = Some(if std::mem::take(&mut dollar) { format!("${word}") } else { word });
            }
            (false, _) => {}
        }
        if token.text() == "mod" {
            (after_mod, dollar, name) = (true, false, None);
        }
    }
    mods
}

/// The file a `path = ".."` names, and when.
fn path_attr(meta: Meta) -> Option<(Option<String>, String)> {
    let Meta::Attr(when, ast::Meta::KeyValueMeta(kv)) = meta else { return None };
    let is_path = kv.path().is_some_and(|p| squeeze(p.syntax()) == "path");
    let ast::Expr::Literal(lit) = kv.expr().filter(|_| is_path)? else { return None };
    let ast::LiteralKind::String(s) = lit.kind() else { return None };
    Some((when, s.value().ok()?.into_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_use_is_one_entry_per_name() {
        let items = outline("pub use a::{self, b as c, d::{e, f::*}};\nuse ::g;\n", 2024).items;
        let got: Vec<_> = items
            .iter()
            .filter_map(|i| {
                if let Item::Use(u) = i { Some((u.vis == Vis::Public, u.path.names().join("::"), u.name.as_deref())) } else { None }
            })
            .collect();
        let want = [
            (true, "a", Some("a")),
            (true, "a::b", Some("c")),
            (true, "a::d::e", Some("e")),
            (true, "a::d::f", None),
            (false, "::g", Some("g")),
        ];
        assert_eq!(got, want.map(|(p, path, n)| (p, path.to_string(), n)));
    }

    #[test]
    fn a_module_keeps_its_paths_and_starts_at_its_attributes() {
        let text = "fn f() {}\n/// docs\n#[cfg_attr(windows, path = \"win.rs\")]\n#[path = \"a b.rs\"]\npub mod m;\n";
        let items = outline(text, 2024).items;
        let Some(Item::Mod(m)) = items.last() else { panic!("{items:?}") };
        assert_eq!(m.start, At { line: 2, column: 1 });
        assert_eq!(m.paths, [(Some("windows".to_string()), "win.rs".to_string()), (None, "a b.rs".to_string())]);
        assert!(m.vis == Vis::Public && m.items.is_none());
    }

    #[test]
    fn a_predicate_has_one_spelling() {
        let cfg = |text: &str| match outline(&format!("#[cfg({text})]\nuse a;\n"), 2024).items.as_slice() {
            [Item::Use(u), ..] => u.cfg.iter().cloned().collect::<Vec<_>>(),
            other => panic!("{other:?}"),
        };
        assert_eq!(cfg("all(// for a, b\nunix, /* ) */ feature = \"a\")"), ["all(unix,feature=\"a\")"]);
        assert_eq!(cfg("target_os = r#\"linux\"#"), ["target_os=\"linux\""]);
    }

    #[test]
    fn an_item_whose_cfg_is_off_in_every_clippy_run_is_gone() {
        assert_eq!(outline("#[cfg(docsrs)]\nmod a;\n#[cfg(any())]\nfn f() {}\n", 2024).items, []);
        assert_eq!(outline("#![cfg(miri)]\nfn f() {}\n", 2024), Outline::default());
    }

    #[test]
    fn the_scans_skip_what_neither_lint_looks_at() {
        assert!(may_need_safety_docs("pub unsafe fn f() {}"));
        assert!(may_need_safety_docs("unsafe\ntrait T {}"));
        assert!(!may_need_safety_docs("fn f() { unsafe { g() } }\nunsafe impl Send for A {}\n#[unsafe(no_mangle)]"));
        assert!(may_have_path("#[path = \"a.rs\"]"));
        assert!(may_have_path("#[cfg_attr(unix, path=\"a.rs\")]"));
        assert!(!may_have_path("let path = 1;"));
        for text in [
            "#[path // c\n= \"a.rs\"]",
            "#[path = // c\n// d\n$p]",
            "#[// c\npath = $p]",
            "#[a, // c\n  // d\n r#path = $p]",
            "#[$k // c\n= $p]",
        ] {
            assert!(may_give_a_path(text), "{text}");
        }
        for text in ["// the path\n// = $p", "// a, // the path // or\nlet x = 1;", "// a,\nlet path = $p", "// a path\n// and more\n"] {
            assert!(!may_give_a_path(text), "{text}");
        }
        assert!(may_give_a_path("#[path = $p]") && may_give_a_path("m!(path = r#\"a.rs\"#, b)") && may_give_a_path("#[r#path=\"a.rs\"]"));
        for text in ["#[path /* c */ = $p]", "#[/* c */ path = $p]", "m!(path = /* c */ \"a.rs\", b)", "#[r#path = $p]", "#[$k = $p]"] {
            assert!(may_give_a_path(text), "{text}");
        }
        assert!(!may_give_a_path("#[$m] mod a; [$a, $b]") && !may_give_a_path("// the name, path\n// and so on"));
        assert!(!may_give_a_path("let path = \"a\";") && !may_give_a_path("path == b && c == \"a.rs\""));
    }
}
