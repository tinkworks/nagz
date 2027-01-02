//! `unused_imports`: a name that a `use` brings in and no code of its module asks for, ported from rustc 1.100.1's
//! `rustc_resolve/src/check_unused.rs`.
//!
//! rustc has resolved every name and knows which import each came by. Here an import is unused when nothing that could mean it has its
//! name: a file's outline keeps those that the file itself doesn't name ([`unused`]), so a crate where all are named costs a run with a
//! cache nothing, and the crate's pass ([`check`]) asks the files that could name one of those from outside.
//!
//! A trait may be used without its name, by its methods. So an import counts only when what it names is seen to be something else: by how
//! it is written (`fmt`, `MAX_LEN`, `Kind::A`), as a type of std's ([`OF_STD`]), or as an item of the crate ([`Names`]).
//!
//! `dead_code` and `unused_macros` ask the same of an item that only its module sees, and of a `macro_rules!` that isn't exported
//! ([`items_of`]): one with a name that nothing has but itself is dead, whatever types say.

mod locals;

use self::locals::Local;
use crate::cfg::MaybeSet;
use crate::gated::{levels_in, levels_of, macros_of};
use crate::hidden::Tree;
use crate::krate::Crate;
use crate::macros::Macros;
use crate::modtree::{attr_text, squeeze};
use crate::names::Names;
use crate::outline::{At, Attrs, Item, Mod, Use, Vis, attrs_of, metas, segments, vis};
use crate::source::{LineIndex, cfg_attr};
use crate::syntax::impls::{has_a_macro, may_be_rewritten};
use crate::syntax::uses::is_primitive;
use crate::syntax::walk::nodes;
use crate::texts::{Texts, Wanted};
use crate::trail::Trail;
use crate::{Config, Finding, Lint, nesting};
use ra_ap_parser::LexedStr;
use ra_ap_syntax::ast::{self, HasGenericParams, HasName};
use ra_ap_syntax::{AstNode, Edition, NodeOrToken, SyntaxKind, SyntaxNode, SyntaxToken, TextRange, TextSize};
use rowan::GreenNodeData;
use serde::{Deserialize, Serialize};
use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::OnceLock;

pub(crate) const GAP: &str = "a trait, or what may be one: a type of another crate or one that is named by an import, a name of std's that isn't one of its types; a glob, but for one of a module in braces in the same file with nothing in it that may have a name that isn't seen (a trait, a macro's call, a `use` that isn't private, an attribute that may be a macro) and no more than 64 names; \
     an `as _`, a `crate as name` and a `pub use` that the crate exports, or may; a `pub` glob that gives nothing `pub`, where something uses it or the crate exports its module; an import whose name the \
     module has for a second import too, or in a macro's arguments, where that isn't std's or may have a variable of its own or stand for a type there; one called as a variable of a body, where a glob in it, or a macro that may write one, is nearer; an import of the crate's or of another crate's that a `match` or an `if let` has a variable called as, \
     which may be a constant; one called as a variable under an attribute that may be a macro; one that only a macro of the crate, or of a package that it depends on by a path, \
     may name; one called as a primitive type, where that type is named and the import is of another crate's or a macro is called beside what it names, or where a macro's arguments or the definition of one that may be called there have that type; one in a file with an `include!`, or under an attribute that may be a macro; one that only code under a `cfg` that nagz can't tell to be off here uses, or a macro that only such code calls, or code that has it by a glob under one; a glob before a `pub` one of a module that isn't seen, unless that starts at a dependency by the name that the manifest gives it, nothing in the module may be called so and there are no more than eight such; and an import that a macro of a \
     crate outside of the tree uses by its bare name, one that is named through a module with a capital or one imported as `alloc`, `core` or `std` (`use super as M; M::name`), \
     one that is named through a module by another name, where the `use` that gives it is in a macro's arguments after something else on its line than a bracket, a `;` or `pub` (`m!(x, use a as b; ..)`), where a macro of another crate writes it, \
     or where a macro's call has the name (`use a as $name`), or one that the package's library has for the package's other crates, is taken for unused, as is a unit struct with a small first letter that a `let` names as its pattern";

pub(crate) const GAP_OF_ITEMS: &str = "a `pub` or `pub(crate)` item, a method, a variant and a field; an item in a body or in an `extern` block; one that only dead code names, or that \
     something else shares its name with, such as what another module has (`other::name`) or a variable of a `match` or an `if let`; one under an attribute that may be a macro or ask for it, or a derive that isn't std's; one with an `allow` or an `expect` of `dead_code` inside it or on an `impl` of it; a function `main`; one in a file with an `include!`; \
     one that only code under a `cfg` that nagz can't tell to be off here uses, or a macro that only such code calls, or code that has it by a glob under one; and an item that is named through a module with a capital or one imported as `alloc`, `core` or `std` (`use super as M; M::f()`), or that a macro of a crate outside of the tree uses by its bare name, is taken for dead";

pub(crate) const GAP_OF_MACROS: &str = "a macro that only another unused macro calls, or that an import nothing uses names; one in a body, or under an attribute that may be a macro; one in a file with an \
     `include!`; one that only code under a `cfg` that nagz can't tell to be off here calls, or a macro that only such code calls; and a macro that one of a crate outside of the tree calls by its bare name is taken for unused";

/// The public types of std that share their name with no trait of its, made by `scripts/std-types.sh`.
const OF_STD: &str = include_str!("std-types.txt");

fn is_a_type_of_std(name: &str) -> bool {
    static TYPES: OnceLock<HashSet<&str>> = OnceLock::new();
    TYPES.get_or_init(|| OF_STD.lines().filter(|line| !line.starts_with('#')).collect()).contains(name)
        // Those that a macro of std's writes.
        || name.strip_prefix("NonZero").or_else(|| name.strip_prefix("Atomic")).is_some_and(|of| {
            let of = of.strip_prefix(['I', 'U']).unwrap_or(of);
            matches!(of, "8" | "16" | "32" | "64" | "128" | "size" | "Bool" | "Ptr")
        })
}

/// A `use` with names that nothing in its file asks for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Unused {
    /// The attributes from the module to the `use`, its own too. Most have none, and the cache has many of them.
    #[serde(default, skip_serializing_if = "has_none")]
    pub attrs: Attrs,
    pub vis: Vis,
    /// It is in a body: no other file sees its names.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub block: bool,
    /// What it is, when it is no `use`: an item, with its name as the one leaf.
    #[serde(default, skip_serializing_if = "is_a_use")]
    pub kind: Kind,
    pub leaves: Vec<Leaf>,
}

/// For serde, which gives a reference.
#[expect(clippy::trivially_copy_pass_by_ref, reason = "`skip_serializing_if` calls it with one")]
fn is_a_use(kind: &Kind) -> bool {
    kind.is_use()
}

fn has_none(attrs: &Attrs) -> bool {
    *attrs == Attrs::default()
}

/// What has a name that nothing asks for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Kind {
    #[default]
    Use,
    Fn,
    Const,
    Static,
    Struct,
    Enum,
    Union,
    Trait,
    Alias,
    Macro,
}

impl Kind {
    fn is_use(self) -> bool {
        self == Kind::Use
    }

    fn of(kind: SyntaxKind) -> Option<Kind> {
        Some(match kind {
            SyntaxKind::FN => Kind::Fn,
            SyntaxKind::CONST => Kind::Const,
            SyntaxKind::STATIC => Kind::Static,
            SyntaxKind::STRUCT => Kind::Struct,
            SyntaxKind::ENUM => Kind::Enum,
            SyntaxKind::UNION => Kind::Union,
            SyntaxKind::TRAIT => Kind::Trait,
            SyntaxKind::TYPE_ALIAS => Kind::Alias,
            SyntaxKind::MACRO_RULES => Kind::Macro,
            _ => return None,
        })
    }

    /// The namespaces that the crate asks for its name in.
    fn spaces(self) -> u8 {
        match self {
            Kind::Use => ALL,
            Kind::Macro => MACROS,
            Kind::Fn | Kind::Const | Kind::Static => VALUES,
            Kind::Struct => TYPES | VALUES,
            Kind::Enum | Kind::Union | Kind::Trait | Kind::Alias => TYPES,
        }
    }

    fn lint(self) -> Lint {
        match self {
            Kind::Use => Lint::UnusedImports,
            Kind::Macro => Lint::UnusedMacros,
            _ => Lint::DeadCode,
        }
    }

    /// What rustc says of the item `name`.
    fn message(self, name: &str) -> String {
        let (what, never) = match self {
            Kind::Use => return format!("unused import: `{name}`"),
            Kind::Macro => return format!("unused macro definition: `{name}`"),
            Kind::Fn => ("function", "used"),
            Kind::Const => ("constant", "used"),
            Kind::Static => ("static", "used"),
            Kind::Struct => ("struct", "constructed"),
            Kind::Enum => ("enum", "used"),
            Kind::Union => ("union", "used"),
            Kind::Trait => ("trait", "used"),
            Kind::Alias => ("type alias", "used"),
        };
        format!("{what} `{name}` is never {never}")
    }
}

/// One name of a `use`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Leaf {
    pub at: At,
    /// As it is written, without the path before a `{`.
    pub text: String,
    /// None for an item.
    #[serde(default, skip_serializing_if = "Trail::is_empty")]
    pub path: Trail,
    /// `None` for a `{}`, which has none.
    pub name: Option<String>,
    /// Code that only tests have names it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tests: bool,
    /// A path that ends as the one that it comes from names it, if its module has that name too: `crate::path::Path` for the
    /// `use std::path::Path;` of a module `path`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub if_alike: bool,
    /// It is a name that a glob gives: the glob has one for each, with the same place and text, and is unused when all are.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub glob: bool,
    /// A path from the crate's root names it, as every `use` and `::name` in edition 2015, if it is there.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub if_root: bool,
    /// The names of std's crates that something in the file has it after: a use of it where its module or one around it is called so.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub if_std: u8,
    /// The `pub` globs after this one that give the same, or may: to rustc this one is as exported as those, where other crates may have the
    /// module's names.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub if_open: Vec<OpenGlob>,
    /// The globs before this one that give the same, each as the attributes with a `cfg` around it: in a build with one of them, that one is exported and this one isn't.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub if_first: Vec<Vec<String>>,
    /// Code of the file under a `cfg` names it: for each such place, the attributes with a `cfg` around it. No other place names it, but for
    /// what `tests` says.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub under: Vec<Vec<String>>,
    /// The other modules of the file that name it if a glob there gives it: the crate says where the globs lead.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub by_globs: Vec<ByGlob>,
    /// Another module of the file has the name beside a macro's call, and names it if a macro of the crate writes a glob.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub by_a_macro: bool,
    /// Places that call a type as a primitive one, `f32` in `x: f32`, name it if it gives a type or a module: for each, the attributes with a
    /// `cfg` around it, and none for one that every build with the import has.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub if_a_type: Vec<Vec<String>>,
    /// Such a place that only tests have does.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tests_if_a_type: bool,
}

/// A `pub` glob that may give what one before it does.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct OpenGlob {
    /// The attributes with a `cfg` around it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cfgs: Vec<String>,
    /// How its path starts, `other` or `::other`, where that may be another crate, which gives nothing of this one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub start: Vec<String>,
}

/// A module in braces, with a glob, that has the name of an import or an item of another module of its file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ByGlob {
    /// The names of the modules from the file to it.
    pub module: Vec<String>,
    /// Only tests have the code there that has the name.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tests: bool,
    /// It has it as [`Leaf::if_a_type`] says.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub if_a_type: bool,
}

/// Whether an import of `path` may bring in a trait.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Trait {
    No,
    Maybe,
    /// The crate may say.
    Ask,
}

fn is_capital(name: &str) -> bool {
    name.starts_with(char::is_uppercase)
}

pub(crate) fn is_std(path: &Trail) -> bool {
    // The first may be empty, for a leading `::`, and no other is.
    path.iter().find(|name| !name.is_empty()).is_some_and(|first| std_crate(first) != 0)
}

/// The crate of std's called `name`, as a bit: none for any other name.
fn std_crate(name: &str) -> u8 {
    match name {
        "alloc" => 1,
        "core" => 2,
        "std" => 4,
        _ => 0,
    }
}

#[expect(clippy::trivially_copy_pass_by_ref, reason = "serde calls it so")]
fn is_zero(bits: &u8) -> bool {
    *bits == 0
}

/// Does `path` start in the crate, whatever is imported?
fn is_relative(path: &Trail) -> bool {
    path.first().is_some_and(|first| matches!(first.as_str(), "crate" | "self" | "super"))
}

fn may_be_a_trait(path: &Trail) -> Trait {
    let Some(last) = path.last() else { return Trait::No };
    let of = path.before_last().map_or("", String::as_str);
    let is_constant = !last.contains(char::is_lowercase);
    if !is_capital(last) || is_capital(of) || (is_constant && last.contains('_')) {
        // A module, a function or a macro, an enum's variant, a constant.
        Trait::No
    } else if !is_std(path) {
        Trait::Ask
    } else if is_constant || is_a_type_of_std(last) || (last == "Error" && of != "error") {
        Trait::No
    } else {
        Trait::Maybe
    }
}

// --- What names an import ---

/// The bytes that a word has, as the bytes of a whole text are asked.
const OF_WORDS: [bool; 256] = {
    let mut of = [false; 256];
    let mut c: u8 = 0;
    while c < u8::MAX {
        of[c as usize] = c.is_ascii_alphanumeric() || c == b'_' || !c.is_ascii();
        c += 1;
    }
    of
};

fn is_word(c: u8) -> bool {
    static WORDS: [bool; 256] = OF_WORDS;
    WORDS[usize::from(c)]
}

/// Each word of `text` that `is_wanted` says yes to, with its place. In a format, the `0` of `{:0W$}` is a flag and `W` the word.
fn words(text: &str, is_wanted: impl Fn(&str) -> bool) -> impl Iterator<Item = (usize, &str)> {
    let bytes = text.as_bytes();
    let mut at = 0;
    std::iter::from_fn(move || {
        while at < bytes.len() {
            if !is_word(bytes[at]) {
                at += 1;
                continue;
            }
            let mut from = at;
            while at < bytes.len() && is_word(bytes[at]) {
                at += 1;
            }
            if bytes[from] == b'0' && bytes.get(at) == Some(&b'$') {
                from += 1;
            }
            if is_wanted(&text[from..at]) {
                return Some((from, &text[from..at]));
            }
        }
        None
    })
}

/// Names that a text is searched for: most of its words aren't one, which their first byte and their length say.
struct Sought {
    all: HashMap<String, usize>,
    /// By the first byte, the lengths as bits: the last is of all that are longer.
    lengths: Box<[u64; 256]>,
}

impl Sought {
    /// `names`, each with its place among them.
    fn new(names: impl IntoIterator<Item = String>) -> Sought {
        let mut out = Sought { all: HashMap::new(), lengths: Box::new([0; 256]) };
        for name in names {
            if let Some(first) = name.bytes().next() {
                out.lengths[usize::from(first)] |= 1 << name.len().min(63);
                let next = out.all.len();
                out.all.entry(name).or_insert(next);
            }
        }
        out
    }

    fn has(&self, word: &str) -> bool {
        word.bytes().next().is_some_and(|first| self.lengths[usize::from(first)] >> word.len().min(63) & 1 == 1)
            && self.all.contains_key(word)
    }
}

/// Whether something names an import, in which builds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Named {
    No,
    /// Only in those with `cfg(test)`.
    Tests,
    /// Only in those without it.
    Plain,
    Yes,
}

impl Named {
    /// By whether the builds without `cfg(test)` have it, and those with it.
    fn of(plain: bool, tests: bool) -> Named {
        match (plain, tests) {
            (true, true) => Named::Yes,
            (true, false) => Named::Plain,
            (false, true) => Named::Tests,
            (false, false) => Named::No,
        }
    }

    /// In the builds of either.
    fn or(self, other: Named) -> Named {
        match (self, other) {
            (Named::No, named) | (named, Named::No) => named,
            _ if self == other => self,
            _ => Named::Yes,
        }
    }

    /// In the builds of both: what a file says of itself, where only some have it.
    fn and(self, other: Named) -> Named {
        match (self, other) {
            (Named::Yes, named) | (named, Named::Yes) => named,
            _ if self == other => self,
            _ => Named::No,
        }
    }

    /// Whether nothing of the build with `cfg(test)`, or of the one without, as `test` says, names it.
    fn lacks(self, test: bool) -> bool {
        match self {
            Named::No => true,
            Named::Tests => !test,
            Named::Plain => test,
            Named::Yes => false,
        }
    }
}

/// A parsed file.
struct Code {
    /// The names of other tools that something in its package may set.
    may: MaybeSet,
    tree: SyntaxNode,
    /// Its `use`s, those in bodies too, in order.
    uses: Vec<ast::Use>,
    /// Where those with a glob start.
    globs: Vec<TextSize>,
    /// The modules and bodies with a `use` that has a glob.
    glob_lists: HashSet<SyntaxNode>,
    /// Those of `globs` that are in a macro's arguments or its definition.
    globs_in_tokens: Vec<TextSize>,
    /// The definitions of its macros.
    macros: Vec<TextRange>,
    /// Where it first has the word `test`: what is before that is in every build.
    first_test: Option<TextSize>,
    /// Where it first has a `cfg` that isn't `cfg(test)`, which [`Code::is_for_tests`] knows.
    first_cfg: Option<TextSize>,
    /// Whether a node is for tests alone, by its own attributes.
    tests: RefCell<HashMap<SyntaxNode, bool>>,
    /// The attributes with a `cfg` that a node has itself, `None` where one of its others may be a macro.
    cfgs: RefCell<HashMap<SyntaxNode, Option<Vec<String>>>>,
    /// What a module itself has in every build, by its list of items.
    names: RefCell<HashMap<SyntaxNode, Rc<HashMap<String, Own>>>>,
    /// Whether a macro is called in the place of a statement or an item of a list.
    calls: RefCell<HashMap<SyntaxNode, bool>>,
    bodies: locals::Bodies,
}

/// What a module's own items have a name for, which hides what a glob gives for the same.
#[derive(Default)]
struct Own {
    /// [`TYPES`], [`VALUES`] and [`MACROS`].
    spaces: u8,
    /// The paths of the `use`s that bring it in.
    paths: Vec<Trail>,
}

/// The namespaces of a name, as bits.
const TYPES: u8 = 1;
const VALUES: u8 = 2;
const MACROS: u8 = 4;
const ALL: u8 = TYPES | VALUES | MACROS;

/// The namespaces that `item` has its name in. A `macro_rules!` is left out: it is there only for what comes after it.
fn spaces_of(item: &SyntaxNode) -> u8 {
    spaces_of_green(item.green())
}

/// Whether a macro is called in the place of a statement or an item of `list`, with no node made.
fn has_a_call(list: &GreenNodeData) -> bool {
    let kind_of = |node: &GreenNodeData| SyntaxKind::from(node.kind().0);
    let of_a_statement = |c| if kind_of(c) == SyntaxKind::EXPR_STMT { c.children().find_map(NodeOrToken::into_node) } else { Some(c) };
    let mut all = list.children().filter_map(NodeOrToken::into_node).filter_map(of_a_statement);
    all.any(|c| matches!(kind_of(c), SyntaxKind::MACRO_CALL | SyntaxKind::MACRO_EXPR))
}

/// [`spaces_of`], with no node made.
fn spaces_of_green(item: &GreenNodeData) -> u8 {
    let has_fields = || item.children().any(|c| SyntaxKind::from(c.kind().0) == SyntaxKind::RECORD_FIELD_LIST);
    match SyntaxKind::from(item.kind().0) {
        SyntaxKind::STRUCT if has_fields() => TYPES,
        SyntaxKind::STRUCT => TYPES | VALUES,
        SyntaxKind::ENUM | SyntaxKind::UNION | SyntaxKind::TRAIT | SyntaxKind::TYPE_ALIAS | SyntaxKind::MODULE => TYPES,
        SyntaxKind::FN | SyntaxKind::CONST | SyntaxKind::STATIC => VALUES,
        SyntaxKind::MACRO_DEF => MACROS,
        _ => 0,
    }
}

/// A word of a file that may name an import.
struct Spot {
    token: SyntaxToken,
    node: SyntaxNode,
    how: Written,
    /// What the module around it has its items in.
    module: Option<SyntaxNode>,
    /// It is in a macro's definition: what that writes is where its call is.
    in_a_macro: bool,
}

impl Spot {
    /// The namespaces that its name may be looked for in.
    fn spaces(&self) -> u8 {
        if self.token.kind() == SyntaxKind::STRING {
            return ALL;
        }
        if self.is_in_tokens() {
            let mut rest = std::iter::successors(self.token.next_token(), SyntaxToken::next_token).filter(|t| !t.kind().is_trivia());
            let next = rest.next();
            let is_a_path = match &next {
                Some(t) if t.text() == ":" => t.next_token().is_some_and(|t| t.text() == ":") && rest.next().is_some(),
                next => next.as_ref().is_some_and(|t| t.text() == "::"),
            };
            let after = rest.next();
            // The arguments of a function are after a `::` too: `f::<u8>()`.
            if is_a_path && after.as_ref().is_none_or(|t| !t.text().starts_with('<')) {
                return TYPES;
            }
            let is_a_call = next.is_some_and(|t| t.text() == "!") && after.is_some_and(|t| matches!(t.text(), "(" | "[" | "{"));
            return if is_a_call { MACROS } else { ALL };
        }
        let Some(around) = self.node.parent() else { return ALL };
        if around.kind() != SyntaxKind::PATH_SEGMENT {
            return if around.kind() == SyntaxKind::IDENT_PAT { VALUES } else { ALL };
        }
        let Some(of) = around.parent().and_then(|path| path.parent()) else { return ALL };
        match of.kind() {
            // `[u8; N]` is an expression, and the `N` of `Buffer<N>` looks like a type.
            SyntaxKind::PATH_TYPE if of.parent().is_some_and(|p| p.kind() == SyntaxKind::TYPE_ARG) => TYPES | VALUES,
            // What is before a `::`.
            SyntaxKind::PATH | SyntaxKind::PATH_TYPE | SyntaxKind::RECORD_EXPR | SyntaxKind::RECORD_PAT => TYPES,
            SyntaxKind::PATH_EXPR | SyntaxKind::PATH_PAT | SyntaxKind::TUPLE_STRUCT_PAT => VALUES,
            SyntaxKind::MACRO_CALL => MACROS,
            _ => ALL,
        }
    }

    /// Whether it is the name of a primitive type in the place of one: `f32` in `x: f32`, `Vec<f32>` and `f32::MAX`. To rustc that is an import's
    /// only where the import gives a type or a module, and the primitive beside a function or a constant.
    fn is_a_primitive(&self) -> bool {
        matches!(self.how, Written::Alone)
            && is_primitive(self.token.text())
            && (self.spaces() == TYPES || self.node.ancestors().nth(3).is_some_and(|of| of.kind() == SyntaxKind::PATH_TYPE))
            && !self.node.ancestors().any(|a| a.kind() == SyntaxKind::USE)
    }

    /// Whether it is a type that an item around it has as a parameter: `fn f<T>(x: T)`, whatever `T` is outside. An `import` in the item
    /// is nearer than its parameters.
    fn is_a_parameter(&self, import: &Import<'_>) -> bool {
        let path = self.node.ancestors().take(6).find(|a| a.kind() == SyntaxKind::PATH_TYPE);
        // The first name of a path, which may be all of it: `T` and `T::Item`.
        let is_a_type = path.is_some_and(|of| of.first_token().as_ref() == Some(&self.token));
        let has_it = |list: ast::GenericParamList| {
            let mut names = list.generic_params().filter_map(|param| match param {
                ast::GenericParam::TypeParam(param) => param.name(),
                _ => None,
            });
            names.any(|name| name.text().trim_start_matches("r#") == self.token.text().trim_start_matches("r#"))
        };
        let has_the_import = |item: &ast::AnyHasGenericParams| match import.seen {
            Seen::Own(scope, _) => item.syntax().text_range().contains_range(scope.list.text_range()),
            Seen::Below | Seen::Macros => false,
        };
        let mut items = self.node.ancestors().filter_map(ast::AnyHasGenericParams::cast).filter(|item| !has_the_import(item));
        is_a_type && matches!(self.how, Written::Alone) && items.any(|item| item.generic_param_list().is_some_and(has_it))
    }

    fn is_in_tokens(&self) -> bool {
        self.node.ancestors().any(|a| a.kind() == SyntaxKind::TOKEN_TREE)
    }

    /// Whether a macro's arguments have a `mod name { .. }` around it.
    fn is_in_a_mod_of_tokens(&self) -> bool {
        self.node.ancestors().filter(|a| a.kind() == SyntaxKind::TOKEN_TREE).any(|tree| {
            let name = tree.first_token().and_then(|open| before(&open));
            name.and_then(|name| before(&name)).is_some_and(|t| t.text() == "mod")
        })
    }

    /// Whether a `use` has it, or may, in a macro's arguments.
    fn is_in_a_use(&self) -> bool {
        self.node.ancestors().any(|a| matches!(a.kind(), SyntaxKind::USE | SyntaxKind::TOKEN_TREE))
    }
}

/// The import that is asked about.
#[derive(Clone, Copy)]
struct Import<'a> {
    name: &'a str,
    path: &'a Trail,
    /// More of the crate than its module sees it.
    shared: bool,
    /// Its module is called as the one that it comes from, `use std::path::Path;` in a `mod path`, or a `use` of the crate may call it
    /// so ([`Asker::is_renamed`]).
    is_alike: bool,
    /// The names of std's crates ([`std_crate`]) that its module has, or one around it: `alloc::name` may be it in a `mod alloc`.
    std_around: u8,
    /// It is in the root of a crate of edition 2015, where every `use` and each `::name` starts.
    is_root: bool,
    /// It is a `macro_rules!`, which all that comes after it sees by its bare name, in whatever module or file.
    is_a_macro: bool,
    /// The namespaces that it has its name in: all, for a `use`.
    spaces: u8,
    /// It is seen to give no type and no module.
    gives_no_type: bool,
    seen: Seen<'a>,
}

impl Import<'_> {
    /// Whether its name after `names` may be it, where it is seen. `is_direct` says that this is in its own module.
    fn is_given_by(&self, names: &[String], is_direct: bool) -> bool {
        let Some(of) = names.last() else { return false };
        // The name where the import has it from isn't the import: `use std::fmt;` and `std::fmt::Error`. But its own module may have the same
        // name, and more of the crate may have such a module when it sees the import.
        // The same path is the same module only from where the import is: `parser::Parser` in the root goes through `mod parser`, whose
        // `pub use parser::Parser;` is of the `parser` inside it. One from `crate` is the same everywhere.
        let is_same_path = self.path.len() == names.len() + 1
            && self.path.iter().zip(names).all(|(one, other)| one == other)
            && (is_direct || !self.is_alike || names[0] == "crate");
        let is_its_own = is_same_path || (!self.shared && !self.is_alike && self.path.before_last() == Some(of));
        let first = names.iter().find(|name| !name.is_empty()).map_or(0, |first| std_crate(first));
        let is_of_std = first & !self.std_around != 0;
        match of.as_str() {
            "self" => true,
            // From the import's own module that is what is above it.
            "super" => !is_direct,
            _ => !(is_its_own || is_capital(of) || is_of_std),
        }
    }
}

/// What a file has to do with the import.
#[derive(Clone, Copy)]
enum Seen<'a> {
    /// It has the `use`: what this is in, the module around that and the name's place. Of an item, the places are its own and those
    /// of its `impl`s.
    Own(&'a Scope, &'a [TextRange]),
    /// It is a module in the import's own, or one that sees it.
    Below,
    /// Only a macro that it defines may use the import.
    Macros,
}

/// Where a `use` is: a list of items or statements, and the list of items that is the module around it.
struct Scope {
    list: SyntaxNode,
    module: Option<SyntaxNode>,
    /// Whether an attribute around it may be a macro, which may write anything.
    is_rewritten: bool,
    /// Whether only tests have it: a use that only they have is one of every build then.
    is_for_tests: bool,
}

/// How a word is written.
enum Written {
    /// It is no name, or one that no import gives: a field, a method, what an item is called.
    Not,
    Alone,
    /// After a `::` that nothing is before: from the crate's root in edition 2015, and another crate's name since.
    Root,
    /// After these names, each with a `::`.
    After(Vec<String>),
}

/// The token before `token`, but for spaces and comments.
fn before(token: &SyntaxToken) -> Option<SyntaxToken> {
    std::iter::successors(token.prev_token(), SyntaxToken::prev_token).find(|t| !t.kind().is_trivia())
}

/// How `token`, an argument of a macro or of an attribute, is written.
fn written_in_tokens(token: &SyntaxToken) -> Written {
    let Some(one) = before(token) else { return Written::Alone };
    let two = before(&one);
    if one.text() == "." && two.is_none_or(|t| !t.text().starts_with('.')) {
        return Written::Not;
    }
    let mut names = Vec::new();
    let mut next = token.clone();
    while let Some(colons) = colons_before(&next) {
        let name = before(&colons).filter(|t| t.kind() == SyntaxKind::IDENT || t.kind().is_keyword(Edition::LATEST));
        let Some(name) = name else {
            // `::name`, and `<T as Trait>::name`, which is taken for one.
            if names.is_empty() {
                return Written::Root;
            }
            break;
        };
        names.push(name.text().trim_start_matches("r#").to_string());
        next = name;
    }
    names.reverse();
    if names.is_empty() { Written::Alone } else { Written::After(names) }
}

/// The first token of the `::` before `token`, which a macro's arguments may have as two.
fn colons_before(token: &SyntaxToken) -> Option<SyntaxToken> {
    let last = before(token)?;
    match last.text() {
        "::" => Some(last),
        ":" => last.prev_token().filter(|first| first.text() == ":"),
        _ => None,
    }
}

/// How `token`, an identifier in `parent`, is written.
fn written(token: &SyntaxToken, parent: &SyntaxNode) -> Written {
    if parent.ancestors().any(|a| a.kind() == SyntaxKind::TOKEN_TREE) {
        return written_in_tokens(token);
    }
    let Some(around) = parent.parent() else { return Written::Alone };
    if parent.kind() == SyntaxKind::NAME {
        // A pattern may be a constant's name.
        return if around.kind() == SyntaxKind::IDENT_PAT { Written::Alone } else { Written::Not };
    }
    match around.kind() {
        SyntaxKind::METHOD_CALL_EXPR | SyntaxKind::FIELD_EXPR | SyntaxKind::ASSOC_TYPE_ARG | SyntaxKind::EXTERN_CRATE => Written::Not,
        SyntaxKind::RECORD_EXPR_FIELD | SyntaxKind::RECORD_PAT_FIELD => {
            let is_a_label = around.children_with_tokens().any(|c| c.kind() == SyntaxKind::COLON);
            if is_a_label { Written::Not } else { Written::Alone }
        }
        SyntaxKind::PATH_SEGMENT => {
            let Some(path) = around.parent().and_then(ast::Path::cast) else { return Written::Alone };
            if let Some(of) = path.qualifier() {
                return segments(&of).map_or(Written::Not, Written::After);
            }
            // `use a::{b}`: what is before the brace.
            let trees = path.syntax().ancestors().skip(1).take_while(|a| a.kind() != SyntaxKind::USE).filter_map(ast::UseTree::cast);
            let mut names = Vec::new();
            for of in trees.skip(1).filter_map(|tree| tree.path()) {
                let Some(mut all) = segments(&of) else { return Written::Not };
                all.append(&mut names);
                names = all;
            }
            if !names.is_empty() {
                return Written::After(names);
            }
            let is_absolute = around.first_token().is_some_and(|t| t.kind() == SyntaxKind::COLON2);
            if is_absolute { Written::Root } else { Written::Alone }
        }
        _ => Written::Alone,
    }
}

/// How the name after `text` is written, which begins after the word `use`; `None` where a comment is between.
fn written_in_a_use(text: &str) -> Option<Written> {
    if text.contains('/') {
        return None;
    }
    // The names before the word, and how many there are before each `{` that is open.
    let (mut names, mut open): (Vec<String>, Vec<usize>) = (Vec::new(), vec![0]);
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        let word = rest.bytes().take_while(|b| is_word(*b)).count();
        if word > 0 {
            if &rest[..word] != "r" || !rest[word..].starts_with('#') {
                names.push(rest[..word].to_string());
            }
            rest = &rest[word..];
            continue;
        }
        match c {
            '{' => open.push(names.len()),
            '}' => {
                open.pop();
            }
            ',' => names.truncate(*open.last()?),
            _ => {}
        }
        rest = &rest[c.len_utf8()..];
    }
    let is_new_name = names.last().is_some_and(|name| name == "as");
    Some(if is_new_name {
        Written::Not
    } else if names.is_empty() && text.trim_end().ends_with("::") {
        Written::Root
    } else if names.is_empty() {
        Written::Alone
    } else {
        Written::After(names)
    })
}

/// A `use` of `from` as `to`.
#[derive(Debug, PartialEq, Eq)]
struct Rename {
    /// The last name of its path; `None` where the text doesn't say what that is: `super as to`, or a macro's `$from as to`.
    from: Option<String>,
    to: String,
}

/// What the `use`s in `text` call by another name, those in bodies and macros too.
fn renames(text: &str) -> Vec<Rename> {
    // Most files have none, and their `use`s aren't looked for.
    if words(text, |word| word == "as").next().is_none() {
        return Vec::new();
    }
    let mut out = Vec::new();
    // One that is first in a macro's arguments too, unless it starts a line, as `Uses` has those.
    let in_brackets = uses_in_brackets(text).filter(|at| !may_import(text, *at)).map(|at| (at, end_of_use(text, at)));
    for (start, end) in Uses::new(text).all.into_iter().chain(in_brackets) {
        let of = &text[start + "use".len()..end];
        for (at, _) in words(of, |word| word == "as") {
            let after = of[at + "as".len()..].trim_start();
            let after = after.strip_prefix("r#").unwrap_or(after);
            let Some((_, to)) = words(after, |_| true).next() else { continue };
            let before = of[..at].trim_end();
            let is_a_macros = before.trim_end_matches(|c: char| c.is_alphanumeric() || c == '_').ends_with('$');
            let from = match written_in_a_use(before) {
                // `a::{self as to}` is of `a`.
                Some(Written::After(names)) if !is_a_macros => names.into_iter().rfind(|name| name != "self"),
                _ => None,
            };
            let from = from.filter(|from| !matches!(from.as_str(), "super" | "crate"));
            out.push(Rename { from, to: to.to_string() });
        }
    }
    out
}

/// How the name after `text` is written, by the path before it; `None` where that has more than names. It may be in a string or a comment.
fn written_after(text: &str) -> Option<Written> {
    let mut names = Vec::new();
    let mut rest = text.trim_end().trim_end_matches("r#").trim_end();
    while let Some(before) = rest.strip_suffix("::") {
        let before = before.trim_end();
        let from = before.len() - before.bytes().rev().take_while(|b| is_word(*b)).count();
        if from == before.len() {
            return None;
        }
        names.push(before[from..].to_string());
        rest = before[..from].trim_end_matches("r#").trim_end();
    }
    names.reverse();
    if rest.ends_with('/') {
        return None;
    }
    Some(if names.is_empty() { Written::Alone } else { Written::After(names) })
}

/// Is `token`, a string, one that a macro or an attribute may read `name` in: `"{MAX}"`, `"{:W$}"`, `#[serde(with = "module")]`?
fn is_read(token: &SyntaxToken, at: TextSize, name: &str) -> bool {
    let attribute = token.parent_ancestors().find(|a| a.kind() == SyntaxKind::ATTR);
    if let Some(attribute) = attribute {
        return !attribute.text().to_string().trim_start_matches(['#', '!', '[', ' ']).starts_with("doc");
    }
    let from = usize::from(at - token.text_range().start());
    let (before, after) = (&token.text()[..from], &token.text()[from + name.len()..]);
    before.trim_end().ends_with('{') || after.starts_with('$')
}

fn is_a_macro(kind: SyntaxKind) -> bool {
    matches!(kind, SyntaxKind::MACRO_RULES | SyntaxKind::MACRO_DEF)
}

/// The items or the file that is the module `node` is directly in.
fn module_around(node: &SyntaxNode) -> Option<SyntaxNode> {
    node.ancestors().find(|a| matches!(a.kind(), SyntaxKind::ITEM_LIST | SyntaxKind::SOURCE_FILE))
}

/// Whether the `use` at `at` in `text` may be the word that starts an item: most are in a comment.
fn may_import(text: &str, at: usize) -> bool {
    let (before, after) = (&text[..at], &text[at + "use".len()..]);
    let line = &before[before.rfind('\n').map_or(0, |end| end + 1)..];
    after.starts_with(|c: char| c.is_whitespace() || matches!(c, ':' | '{' | '/'))
        && (line.trim().is_empty() || line.trim_end().ends_with(['{', '}', ';', ')', ']', '/']) || line.trim_end().ends_with("pub"))
}

/// Where `text` may have a `use` right after a `(` or a `[`, which only a macro's arguments do.
fn uses_in_brackets(text: &str) -> impl Iterator<Item = usize> {
    let is_one = |at: usize| {
        text[..at].trim_end().ends_with(['(', '[']) && text[at + "use".len()..].starts_with(|c: char| c.is_whitespace() || c == ':')
    };
    text.match_indices("use").map(|(at, _)| at).filter(move |at| is_one(*at))
}

/// Whether the `use` that `token` starts, in a macro's arguments, has a glob.
fn has_a_glob_in_tokens(token: &SyntaxToken) -> bool {
    let rest = std::iter::successors(token.next_token(), SyntaxToken::next_token);
    rest.take_while(|t| t.text() != ";").any(|t| t.text() == "*")
}

/// The token that has the word `word` at `at`. `token_at_offset` looks at every node beside those around it, and a file may have many.
fn token_at(tree: &SyntaxNode, at: usize, word: &str) -> Option<SyntaxToken> {
    let range = TextRange::at(u32::try_from(at).ok()?.into(), TextSize::of(word));
    tree.covering_element(range).into_token()
}

/// Whether `text` may define a macro.
fn may_define(text: &str) -> bool {
    text.contains("macro_rules") || text.contains("macro ")
}

/// Where a `use` may start in `text`.
fn use_places(text: &str) -> impl Iterator<Item = usize> {
    text.match_indices("use").map(|(at, _)| at).filter(|at| may_import(text, *at))
}

/// Where the `;` of the `use` at `at` in `text` is.
fn end_of_use(text: &str, at: usize) -> usize {
    text[at..].find(';').map_or(text.len(), |end| at + end)
}

impl Code {
    fn new(text: &str, tree: SyntaxNode, may: &MaybeSet) -> Code {
        // By the text, as most of a tree has none.
        let tokens = |places: &mut dyn Iterator<Item = usize>| -> Vec<SyntaxToken> {
            places.filter_map(|at| token_at(&tree, at, "use")).filter(|t| t.kind() == SyntaxKind::USE_KW).collect()
        };
        let of_items = tokens(&mut use_places(text));
        let uses: Vec<ast::Use> = of_items.iter().filter_map(|t| t.parent().and_then(ast::Use::cast)).collect();
        let has_a_glob = |u: &&ast::Use| {
            let range = u.syntax().text_range();
            text[range].contains('*') && u.syntax().descendants().filter_map(ast::UseTree::cast).any(|tree| tree.star_token().is_some())
        };
        let mut globs: Vec<TextSize> = uses.iter().filter(has_a_glob).map(|u| u.syntax().text_range().start()).collect();
        // Those in a macro's arguments, which are tokens alone.
        let in_brackets = tokens(&mut uses_in_brackets(text));
        let is_an_argument = |t: &&SyntaxToken| t.parent().is_some_and(|p| p.kind() == SyntaxKind::TOKEN_TREE);
        let of_macros = of_items.iter().chain(&in_brackets).filter(is_an_argument).filter(|t| has_a_glob_in_tokens(t));
        let in_tokens: Vec<TextSize> = of_macros.map(|t| t.text_range().start()).collect();
        let glob_lists = uses.iter().filter(has_a_glob).filter_map(|u| u.syntax().parent()).collect();
        globs.extend(&in_tokens);
        globs.sort_unstable();
        let macros = if may_define(text) { nodes(&tree, is_a_macro).map(|n| n.text_range()).collect() } else { Vec::new() };
        let place = |at: usize| u32::try_from(at).ok().map(TextSize::from);
        let is_other = |at: &usize| !text[*at..].starts_with("cfg(test)");
        Code {
            may: may.clone(),
            uses,
            globs,
            glob_lists,
            globs_in_tokens: in_tokens,
            macros,
            first_test: text.find("test").and_then(place),
            first_cfg: text.match_indices("cfg").map(|(at, _)| at).find(is_other).and_then(place),
            tree,
            tests: RefCell::default(),
            cfgs: RefCell::default(),
            names: RefCell::default(),
            calls: RefCell::default(),
            bodies: locals::Bodies::default(),
        }
    }

    /// Whether `spot`, in another module than `import`, means it if a macro called around it writes a glob: `m!(); name();`.
    fn may_be_by_a_macro(&self, spot: &Spot, import: &Import<'_>) -> bool {
        let is_elsewhere = match import.seen {
            Seen::Own(scope, own) => {
                let at = spot.node.text_range();
                let is_seen = import.shared || scope.list.text_range().contains_range(at);
                is_seen && spot.module != scope.module && !own.iter().any(|own| own.contains_range(at))
            }
            Seen::Below => true,
            Seen::Macros => false,
        };
        let is_a_list = |a: &SyntaxNode| matches!(a.kind(), SyntaxKind::STMT_LIST | SyntaxKind::ITEM_LIST | SyntaxKind::SOURCE_FILE);
        // Those outside of the module are of what is around it.
        let is_in_it = |a: &SyntaxNode| spot.module.as_ref().is_none_or(|of| of.text_range().contains_range(a.text_range()));
        is_elsewhere
            && !import.is_a_macro
            && matches!(spot.how, Written::Alone)
            && spot.spaces() & import.spaces != 0
            && spot.node.ancestors().filter(is_a_list).take_while(is_in_it).any(|list| self.calls_a_macro(&list))
    }

    /// Whether a macro is called in the place of a statement or an item of `list`.
    fn calls_a_macro(&self, list: &SyntaxNode) -> bool {
        *self.calls.borrow_mut().entry(list.clone()).or_insert_with_key(|list| has_a_call(list.green()))
    }

    /// Whether a `use` in `range` has a glob.
    fn has_a_glob_in(&self, range: TextRange) -> bool {
        self.globs.get(self.globs.partition_point(|at| *at < range.start())).is_some_and(|at| *at < range.end())
    }

    /// Whether a macro's arguments or its definition in `range` have a glob.
    fn has_a_glob_in_tokens_in(&self, range: TextRange) -> bool {
        self.globs_in_tokens.iter().any(|at| range.contains(*at))
    }

    /// Whether what is at `at` is in a macro's definition.
    fn defines_at(&self, at: usize) -> bool {
        let next = self.macros.partition_point(|range| usize::from(range.start()) <= at);
        // One in another's body is in that.
        self.macros[..next].iter().rev().any(|range| at < usize::from(range.end()))
    }

    /// Whether only tests have `node`.
    fn is_for_tests(&self, node: &SyntaxNode) -> bool {
        let mut known = self.tests.borrow_mut();
        // What begins with an attribute of its own has the word in itself.
        self.first_test.is_some_and(|at| at < node.text_range().end())
            && node.ancestors().any(|a| {
                // Only what begins with an attribute, or may have one inside, is asked.
                let is_attribute = |c: SyntaxNode| matches!(c.kind(), SyntaxKind::ATTR | SyntaxKind::DOC_COMMENT);
                let may_say = matches!(a.kind(), SyntaxKind::MODULE | SyntaxKind::SOURCE_FILE) || a.first_child().is_some_and(is_attribute);
                may_say && *known.entry(a).or_insert_with_key(|a| attrs_of(metas(a, &self.may), &self.may).is_some_and(|attrs| attrs.test))
            })
    }

    /// The attributes with a `cfg` on `node` and on what is around it in the file; none where one of the others may be a macro, which may
    /// keep what it is on.
    fn cfgs_around(&self, node: &SyntaxNode) -> Vec<String> {
        if self.first_cfg.is_none_or(|at| at >= node.text_range().end()) {
            return Vec::new();
        }
        let own = |node: &SyntaxNode| {
            // Those in a module's or a body's braces are about it too, and are children of what the braces are.
            let may_be_one = |a: &ast::Attr| a.meta().and_then(|m| m.syntax().first_token()).is_some_and(|t| t.text().starts_with("cfg"));
            let is_one = |text: &String| text.starts_with("cfg(") || (text.starts_with("cfg_attr(") && text.contains(",cfg("));
            let attrs = node.children().filter_map(ast::Attr::cast).filter(may_be_one);
            let found: Vec<String> = attrs.map(|a| attr_text(&a)).filter(is_one).collect();
            (found.is_empty() || !has_a_macro(node)).then_some(found)
        };
        let mut known = self.cfgs.borrow_mut();
        let mut out = Vec::new();
        // Attributes come first in what they are on or in, after its docs.
        let may_have = |a: &SyntaxNode| a.first_child().is_some_and(|c| matches!(c.kind(), SyntaxKind::ATTR | SyntaxKind::DOC_COMMENT));
        for around in node.ancestors().filter(may_have) {
            match known.entry(around).or_insert_with_key(own) {
                Some(found) => out.extend(found.iter().cloned()),
                None => return Vec::new(),
            }
        }
        out.sort_unstable();
        out.dedup();
        out
    }

    /// [`Code::cfgs_around`], with the `cfg(test)` that it leaves to [`Code::is_for_tests`].
    fn builds_of(&self, node: &SyntaxNode) -> Vec<String> {
        let mut out = self.cfgs_around(node);
        if self.is_for_tests(node) && !out.iter().any(|cfg| cfg == "cfg(test)") {
            out.push("cfg(test)".to_string());
        }
        out
    }

    /// The lists with a glob around `spot`, in its module `list`: that module and the bodies there. A glob in another body, or in a module
    /// inside this one, gives `spot` nothing.
    fn glob_lists_around<'a>(&'a self, list: &SyntaxNode, spot: &Spot) -> impl Iterator<Item = SyntaxNode> + use<'a> {
        let range = list.text_range();
        let is_in_it = move |a: &SyntaxNode| range.contains_range(a.text_range());
        spot.node.ancestors().take_while(is_in_it).filter(|a| self.glob_lists.contains(a))
    }

    /// Whether the module `list` has a glob that reaches `spot`, and doesn't itself say what that is, which may be `import`.
    fn may_get(&self, list: &SyntaxNode, spot: &Spot, import: &Import<'_>) -> bool {
        let range = list.text_range();
        // What a macro is given, or writes, may go anywhere.
        if !self.has_a_glob_in(range) || (self.glob_lists_around(list, spot).next().is_none() && !self.has_a_glob_in_tokens_in(range)) {
            return false;
        }
        let names = self.names_of(list);
        let Some(own) = names.get(import.name) else { return true };
        // The same item, in whatever namespaces it is.
        let is_same = !matches!(import.path.first().map(String::as_str), Some("self" | "super")) && own.paths.contains(import.path);
        !is_same && spot.spaces() & !own.spaces != 0
    }

    fn names_of(&self, list: &SyntaxNode) -> Rc<HashMap<String, Own>> {
        let read = |list: &SyntaxNode| {
            let mut names: HashMap<String, Own> = HashMap::new();
            for item in list.children().filter(|item| attrs_of(metas(item, &self.may), &self.may).is_some_and(|attrs| attrs.cfg.is_empty()))
            {
                if let Some(tree) = ast::Use::cast(item.clone()).and_then(|u| u.use_tree()) {
                    for (_, path, name) in leaves(&tree) {
                        let Some(name) = name else { continue };
                        // What is written as a type is one; any other may be a module, a function or a macro.
                        let is_a_type = path.last().is_some_and(|last| is_capital(last) && last.contains(char::is_lowercase));
                        let own = names.entry(name).or_default();
                        own.spaces |= if is_a_type { TYPES } else { 0 };
                        own.paths.push(path);
                    }
                    continue;
                }
                let spaces = spaces_of(&item);
                if let Some(name) = ast::AnyHasName::cast(item).and_then(|i| i.name()) {
                    names.entry(name.text().trim_start_matches("r#").to_string()).or_default().spaces |= spaces;
                }
            }
            Rc::new(names)
        };
        self.names.borrow_mut().entry(list.clone()).or_insert_with_key(read).clone()
    }

    /// The word `name` at `at`, if it may be the name of an import there.
    fn spot(&self, at: usize, name: &str) -> Option<Spot> {
        let token = token_at(&self.tree, at, name)?;
        let at = u32::try_from(at).ok().map(TextSize::from)?;
        let node = token.parent()?;
        let how = match token.kind() {
            SyntaxKind::IDENT => written(&token, &node),
            SyntaxKind::STRING if is_read(&token, at, name) => Written::Alone,
            _ => Written::Not,
        };
        if matches!(how, Written::Not) {
            return None;
        }
        let in_a_macro = node.ancestors().any(|a| is_a_macro(a.kind()));
        Some(Spot { module: module_around(&node), in_a_macro, how, node, token })
    }

    /// In which builds `spot` may mean `import`.
    fn names(&self, spot: &Spot, import: &Import<'_>) -> Named {
        if spot.spaces() & import.spaces == 0
            || !self.may_mean(spot, import)
            || spot.is_a_parameter(import)
            || (import.gives_no_type && spot.is_a_primitive())
        {
            return Named::No;
        }
        if self.is_for_tests(&spot.node) { Named::Tests } else { Named::Yes }
    }

    /// Whether only a glob among the items of a module can make `spot`, in another file than `import`, mean it. One in a body around it, in a
    /// macro's arguments or in its definition isn't among those that the crate knows, and what is in a macro's arguments may go anywhere.
    fn is_by_a_glob(&self, spot: &Spot, import: &Import<'_>) -> bool {
        let is_in_tokens = || spot.node.ancestors().any(|a| a.kind() == SyntaxKind::TOKEN_TREE);
        let are_items = || {
            let Some(list) = &spot.module else { return self.globs.is_empty() };
            self.glob_lists_around(list, spot).all(|of| of == *list && crate::gated::in_modules(&of))
        };
        let is_elsewhere = import.is_a_macro || spot.in_a_macro || (import.is_root && spot.is_in_a_use()) || is_in_tokens();
        matches!(spot.how, Written::Alone) && !is_elsewhere && self.globs_in_tokens.is_empty() && are_items()
    }

    /// The names of the modules from the file to the one that has `spot`, where that is another than the one of `scope`, which has
    /// `import`, and only a glob there can make the word mean it. `None` where this is no question for the crate: one that the file answers
    /// too (`use super::*;`), and code under a `cfg`.
    fn asks_the_globs(&self, spot: &Spot, import: &Import<'_>, scope: &Scope) -> Option<Vec<String>> {
        let (list, of) = (spot.module.as_ref()?, scope.module.as_ref()?);
        if list == of || !self.is_by_a_glob(spot, import) || spot.is_in_a_use() || !crate::gated::in_modules(list) {
            return None;
        }
        // The module `ups` above `list` in the file.
        let above = |ups: usize| std::iter::successors(Some(list.clone()), module_around).nth(ups);
        let leads_there = |item: &ast::Use| {
            let tree = item.use_tree().filter(|tree| tree.star_token().is_some());
            let path = tree.and_then(|tree| tree.path()).and_then(|path| segments(&path));
            path.is_some_and(|path| path.iter().all(|name| name == "super") && above(path.len()).as_ref() == Some(of))
        };
        if list.children().filter_map(ast::Use::cast).any(|item| leads_there(&item)) || !self.cfgs_around(&spot.node).is_empty() {
            return None;
        }
        let name = |m: ast::Module| Some(m.name()?.text().trim_start_matches("r#").to_string());
        let mut names: Vec<String> = list.ancestors().filter_map(ast::Module::cast).map(name).collect::<Option<_>>()?;
        names.reverse();
        Some(names)
    }

    /// What only the crate can say of `import`, in `scope`: its module's name and those around it, and whether it is the root of one of edition
    /// 2015. As [`Leaf::if_alike`], [`Leaf::if_root`] and [`Leaf::if_std`], where `spot` means the import by it.
    fn asks_the_crate(&self, spot: &Spot, import: &Import<'_>, scope: &Scope) -> (bool, bool, u8) {
        let alike = Import { is_alike: true, ..*import };
        let first = match &spot.how {
            Written::After(names) => names.iter().find(|name| !name.is_empty()).map_or(0, |first| std_crate(first)),
            _ => 0,
        };
        let is_of_std = first != 0 && self.may_mean(spot, &Import { std_around: first, ..alike });
        let is_root = scope.list.kind() == SyntaxKind::SOURCE_FILE && self.may_mean(spot, &Import { is_root: true, ..*import });
        (self.may_mean(spot, &alike), is_root, if is_of_std { first } else { 0 })
    }

    fn may_mean(&self, spot: &Spot, import: &Import<'_>) -> bool {
        let (is_in, is_direct) = match import.seen {
            Seen::Own(scope, own) => {
                let at = spot.node.text_range();
                if own.iter().any(|own| own.contains_range(at)) {
                    return false;
                }
                let is_in = scope.list.text_range().contains_range(at);
                (is_in, is_in && spot.module == scope.module)
            }
            Seen::Below => (true, false),
            Seen::Macros => (false, false),
        };
        if import.is_a_macro {
            return !matches!(spot.how, Written::Not);
        }
        let is_seen = is_in || import.shared && !matches!(import.seen, Seen::Macros);
        match &spot.how {
            Written::Not => false,
            Written::Alone => {
                is_direct
                    || spot.in_a_macro
                    || is_seen && spot.module.as_ref().is_none_or(|list| self.may_get(list, spot, import))
                    || import.is_root && is_in && spot.is_in_a_use()
            }
            Written::Root => import.is_root && (is_in || spot.in_a_macro),
            Written::After(names) => {
                // A module in a macro's arguments is below this one.
                let is_direct = is_direct && !(names.last().is_some_and(|of| of == "super") && spot.is_in_a_mod_of_tokens());
                import.is_given_by(names, is_direct) && (is_seen || spot.in_a_macro)
            }
        }
    }
}

// --- What a file says ---

/// Each name that `tree` brings in, or its `{}`: with the whole path, and the name it has here. Globs and `as _` are left out.
pub(crate) fn leaves(tree: &ast::UseTree) -> Vec<(ast::UseTree, Trail, Option<String>)> {
    fn add(tree: &ast::UseTree, above: &Trail, out: &mut Vec<(ast::UseTree, Trail, Option<String>)>) {
        let mut own = Vec::new();
        if let Some(path) = tree.path() {
            let Some(more) = segments(&path) else { return };
            own = more;
        }
        if let Some(list) = tree.use_tree_list() {
            let path = above.then(own);
            let mut inner = list.use_trees().peekable();
            if inner.peek().is_none() && list.syntax().children().next().is_none() {
                out.push((tree.clone(), path, None));
            } else {
                inner.for_each(|tree| add(&tree, &path, out));
            }
            return;
        }
        if tree.star_token().is_some() {
            return;
        }
        if above.len() + own.len() > 1 && own.last().is_some_and(|name| name == "self") {
            own.pop();
        }
        let path = above.then(own);
        let name = match tree.rename() {
            Some(rename) => rename.name().map(|n| n.text().trim_start_matches("r#").to_string()),
            None => path.last().cloned(),
        };
        if let Some(name) = name.filter(|name| !name.is_empty()) {
            out.push((tree.clone(), path, Some(name)));
        }
    }
    let mut out = Vec::new();
    add(tree, &Trail::new(), &mut out);
    out
}

/// The most names of a glob that are asked for.
const MOST_OF_A_GLOB: usize = 64;

/// Each glob of `tree`, a `use` in `scope`, that is of a module in braces in the same file, with its path and the names that it gives; none
/// where one of them can't be seen, or may be a trait's.
fn globs(tree: &ast::UseTree, scope: &Scope) -> Vec<(ast::UseTree, Trail, Vec<String>)> {
    let stars = tree.syntax().descendants().filter_map(ast::UseTree::cast).filter(|tree| tree.star_token().is_some());
    let read = |glob: ast::UseTree| {
        let mut path = Vec::new();
        for of in glob.syntax().ancestors().take_while(|a| a.kind() != SyntaxKind::USE).filter_map(ast::UseTree::cast) {
            let Some(own) = of.path() else { continue };
            let mut all = segments(&own)?;
            all.append(&mut path);
            path = all;
        }
        let (first, rest) = path.split_first()?;
        let (mut list, rest) = match first.as_str() {
            "self" => (scope.module.clone()?, rest),
            // What a body has itself may have the name too.
            _ if scope.list.kind() == SyntaxKind::STMT_LIST => return None,
            _ => (scope.list.clone(), path.as_slice()),
        };
        if rest.is_empty() {
            return None;
        }
        for name in rest {
            let has_it = |m: &ast::Module| m.name().is_some_and(|n| n.text().trim_start_matches("r#") == name.as_str());
            let mut all = list.children().filter_map(ast::Module::cast).filter(has_it);
            let one = all.next().filter(|m| all.next().is_none() && !has_a_macro(m.syntax()))?;
            list = one.item_list()?.syntax().clone();
        }
        let given = given_by(&list)?;
        Some((glob, path.into(), given))
    };
    stars.filter_map(read).collect()
}

/// The names that a glob gives of the items in `list`, a module that it isn't in. `None` where that can't be told,
/// or one may be a trait.
fn given_by(list: &SyntaxNode) -> Option<Vec<String>> {
    let mut names = BTreeSet::new();
    for item in list.children() {
        match item.kind() {
            SyntaxKind::ATTR | SyntaxKind::DOC_COMMENT | SyntaxKind::MACRO_RULES => continue,
            SyntaxKind::IMPL if !has_a_macro(&item) => continue,
            _ if !is_plain(&item) => return None,
            _ => {}
        }
        let vis = vis(&ast::AnyHasVisibility::cast(item.clone())?);
        match item.kind() {
            _ if vis == Vis::Private && !matches!(item.kind(), SyntaxKind::MACRO_CALL | SyntaxKind::EXTERN_BLOCK) => continue,
            SyntaxKind::FN
            | SyntaxKind::CONST
            | SyntaxKind::STATIC
            | SyntaxKind::STRUCT
            | SyntaxKind::ENUM
            | SyntaxKind::UNION
            | SyntaxKind::TYPE_ALIAS
            | SyntaxKind::MODULE => {}
            _ => return None,
        }
        names.insert(ast::AnyHasName::cast(item)?.name()?.text().trim_start_matches("r#").to_string());
        if names.len() > MOST_OF_A_GLOB {
            return None;
        }
    }
    Some(names.into_iter().collect())
}

/// The attributes that leave what they are on as dead as it is: any other may be a macro, or have the linker or the compiler ask for it.
const SAYS_NOTHING_OF_USES: &[&str] = &[
    "allow",
    "cfg",
    "cold",
    "deny",
    "deprecated",
    "doc",
    "expect",
    "forbid",
    "inline",
    "must_use",
    "non_exhaustive",
    "repr",
    "target_feature",
    "track_caller",
    "warn",
];

/// The derives of std, whose `impl`s ask for nothing.
const DERIVES: &[&str] = &["Clone", "Copy", "Debug", "Default", "Eq", "Hash", "Ord", "PartialEq", "PartialOrd"];

/// Whether each attribute of `item` is known to ask for nothing.
fn is_plain(item: &SyntaxNode) -> bool {
    item.children().filter_map(ast::Attr::cast).filter_map(|a| a.meta()).all(|meta| asks_for_nothing(&squeeze(meta.syntax())))
}

/// [`is_plain`] of one attribute, `text`: a `cfg_attr` is what it gives.
fn asks_for_nothing(text: &str) -> bool {
    if let Some((_, given)) = cfg_attr(text) {
        return given.into_iter().all(asks_for_nothing);
    }
    let name = text.split(['(', '=']).next().unwrap_or_default();
    match text.strip_prefix("derive(") {
        Some(list) => list.trim_end_matches(')').split(',').all(|of| of.is_empty() || DERIVES.contains(&of)),
        None => SAYS_NOTHING_OF_USES.contains(&name) || ["clippy::", "rustfmt::"].iter().any(|tool| name.starts_with(tool)),
    }
}

/// The items in `list` that only its module sees, and the macros that aren't exported, each with the places that are its own; those of the
/// modules in it too, but none in a body.
fn items_of(list: &SyntaxNode, text: &str, out: &mut Vec<(SyntaxNode, Kind, String, Vec<TextRange>)>) {
    let from = out.len();
    // Each `impl` of a type that is named alone, by that name.
    let mut impls: HashMap<String, Vec<TextRange>> = HashMap::new();
    for item in list.children() {
        if let Some(module) = ast::Module::cast(item.clone()) {
            if let Some(inner) = module.item_list().filter(|_| !has_a_macro(&item)) {
                items_of(inner.syntax(), text, out);
            }
            continue;
        }
        if let Some(of) = ast::Impl::cast(item.clone()) {
            let Some(ast::Type::PathType(ty)) = of.self_ty() else { continue };
            let range = item.text_range();
            // The linker may ask for a function of it.
            let is_asked_for = ["no_mangle", "export_name", "link_section"].iter().any(|name| text[range].contains(name));
            if let Some([name]) = ty.path().and_then(|path| segments(&path)).as_deref()
                && !is_asked_for
                && !has_a_macro(&item)
            {
                impls.entry(name.clone()).or_default().push(range);
            }
            continue;
        }
        let Some(kind) = Kind::of(item.kind()) else { continue };
        if ast::AnyHasVisibility::cast(item.clone()).is_some_and(|item| vis(&item) != Vis::Private) {
            continue;
        }
        let Some(name) = ast::AnyHasName::cast(item.clone()).and_then(|i| i.name()) else { continue };
        let name = name.text().trim_start_matches("r#").to_string();
        // rustc says nothing of a `_name`, and what a file calls `main` may be where the program starts.
        if name.starts_with('_') || (kind == Kind::Fn && name == "main" && list.kind() == SyntaxKind::SOURCE_FILE) {
            continue;
        }
        let own = vec![item.text_range()];
        out.push((item, kind, name, own));
    }
    for (_, kind, name, own) in &mut out[from..] {
        if matches!(kind, Kind::Struct | Kind::Enum | Kind::Union) {
            own.extend(impls.get(name).into_iter().flatten().copied().filter(|range| list.text_range().contains_range(*range)));
        }
    }
}

/// Whether the text says by itself that the word `name` at `at` is no use of it: it is a field's or a method's, or in a comment.
fn is_plainly_no_use(text: &str, at: usize, name: &str) -> bool {
    // A format may read it: `{:.N$}`.
    if text[at + name.len()..].starts_with('$') {
        return false;
    }
    let line = text[text[..at].rfind('\n').map_or(0, |end| end + 1)..at].trim_start();
    // A line of a string or of a block comment may start with `//` too: a format reads what is after a `{`, and code is after the end.
    let is_in_a_comment = line.starts_with("//") && !line.trim_end().ends_with('{') && !line.contains('"') && !line.contains("*/");
    is_in_a_comment || (line.ends_with('.') && !line.ends_with(".."))
}

/// Whether the text says by itself that the word `name` at `at` is the function that is called there: `f(a)` and `m::f(a)`, but no `.f(a)`.
fn is_plainly_a_call(text: &str, at: usize, name: &str) -> bool {
    let line = text[text[..at].rfind('\n').map_or(0, |end| end + 1)..at].trim_start();
    text[at + name.len()..].starts_with('(')
        && !line.contains("//")
        && !line.contains('"')
        && !line.starts_with('*')
        && !text[..at].trim_end().ends_with('.')
}

/// Whether the word at `at` may be what an item is called: `fn name`.
fn may_be_defined(text: &str, at: usize) -> bool {
    let before = text[..at].trim_end();
    let from = before.len() - before.bytes().rev().take_while(|b| is_word(*b)).count();
    matches!(&before[from..], "as" | "const" | "crate" | "enum" | "fn" | "mod" | "mut" | "static" | "struct" | "trait" | "type" | "union")
}

/// Whether an `allow` or an `expect` in what is an item's own has rustc take a part of it as live, and so what that names: the item too.
/// One on the item itself is its level, and one on a field, a variant or a parameter is about that alone.
fn has_a_live_part(c: &Candidate, text: &str, tree: &SyntaxNode) -> bool {
    let is_live = |at: usize, word: &str| {
        let Some(token) = token_at(tree, at, word).filter(|t| t.kind() == SyntaxKind::IDENT) else { return false };
        let Some(attribute) = token.parent_ancestors().find(|a| a.kind() == SyntaxKind::ATTR) else {
            // A macro's arguments may have an attribute.
            return token.parent_ancestors().any(|a| a.kind() == SyntaxKind::TOKEN_TREE);
        };
        let is_of_a_part = |on: SyntaxNode| {
            let about_itself = [SyntaxKind::RECORD_FIELD, SyntaxKind::TUPLE_FIELD, SyntaxKind::VARIANT, SyntaxKind::PARAM];
            on != c.of && !about_itself.contains(&on.kind())
        };
        let said = squeeze(&attribute);
        ["allow(", "expect("].iter().any(|level| said.contains(level)) && attribute.parent().is_some_and(is_of_a_part)
    };
    c.own.iter().any(|own| {
        let from = usize::from(own.start());
        words(&text[*own], |word| matches!(word, "dead_code" | "unused" | "warnings")).any(|(at, word)| is_live(from + at, word))
    })
}

/// A name of a `use` of the file, or of an item, while its words are read.
struct Candidate {
    /// The `use` or the item.
    of: SyntaxNode,
    kind: Kind,
    spaces: u8,
    /// What isn't asked for a use of it.
    own: Vec<TextRange>,
    scope: Rc<Scope>,
    shared: bool,
    /// What a finding points at.
    tree: SyntaxNode,
    path: Trail,
    name: Option<String>,
    named: Named,
    /// [`Leaf::glob`].
    glob: bool,
    /// [`Leaf::if_alike`], [`Leaf::if_root`] and [`Leaf::if_std`].
    if_alike: bool,
    if_root: bool,
    if_std: u8,
    /// [`Leaf::if_open`], [`Leaf::if_first`], [`Leaf::under`], [`Leaf::by_globs`], [`Leaf::by_a_macro`], [`Leaf::if_a_type`]
    /// and [`Leaf::tests_if_a_type`].
    if_open: Vec<OpenGlob>,
    if_first: Vec<Vec<String>>,
    under: Vec<Vec<String>>,
    by_globs: Vec<ByGlob>,
    by_a_macro: bool,
    if_a_type: Vec<Vec<String>>,
    tests_if_a_type: bool,
}

impl Candidate {
    /// What its file knows of it, where it is called `name`.
    fn import<'a>(&'a self, name: &'a str) -> Import<'a> {
        Import {
            name,
            path: &self.path,
            shared: self.shared,
            is_alike: false,
            std_around: 0,
            is_root: false,
            is_a_macro: self.kind == Kind::Macro,
            spaces: self.spaces,
            gives_no_type: false,
            seen: Seen::Own(&self.scope, &self.own),
        }
    }
}

/// The most places under a `cfg` that are kept of a name, in tests and outside of them each: one with more is taken for used there. Of the
/// globs around one too.
const MOST_UNDER_A_CFG: usize = 8;

/// The most modules that are kept of a name in [`Leaf::by_globs`]: one with more is taken for used.
const MOST_BY_GLOBS: usize = 8;

/// What is after each `mod ` of `text`, each once and in order.
fn words_after_mod(text: &str) -> Vec<&str> {
    let word = |at: usize| text[at..].split(|c: char| c != '_' && !c.is_alphanumeric()).next().unwrap_or_default();
    let mut all: Vec<&str> = text.match_indices("mod ").map(|(at, found)| word(at + found.len())).collect();
    all.sort_unstable();
    all.dedup();
    all
}

/// Each name of a `use` of the file and each item of it that may be a finding, in the order of the file.
fn candidates(text: &str, tree: &SyntaxNode, code: &Code) -> Vec<Candidate> {
    let mut found: Vec<Candidate> = Vec::new();
    // What is after each `mod ` of the text, in order: whether one starts as a name does is asked for each `use` of it.
    let modules = OnceCell::new();
    let names_a_module = |name: &str| {
        let all: &Vec<&str> = modules.get_or_init(|| words_after_mod(text));
        all.get(all.partition_point(|word| *word < name)).is_some_and(|word| word.starts_with(name))
    };
    let mut scopes: HashMap<SyntaxNode, Rc<Scope>> = HashMap::new();
    let scope_of = |list: &SyntaxNode| {
        let (list, module) = (list.clone(), module_around(list));
        Rc::new(Scope { is_rewritten: may_be_rewritten(&list), is_for_tests: code.is_for_tests(&list), list, module })
    };
    for item in &code.uses {
        let list = item.syntax().parent();
        let (Some(list), Some(tree)) = (list, item.use_tree()) else { continue };
        let is_a_body = list.kind() == SyntaxKind::STMT_LIST;
        if !is_a_body && !matches!(list.kind(), SyntaxKind::ITEM_LIST | SyntaxKind::SOURCE_FILE) {
            continue;
        }
        let scope = scopes.entry(list).or_insert_with_key(scope_of);
        if scope.is_rewritten || has_a_macro(item.syntax()) {
            continue;
        }
        // The crate's names are of modules that are in no body.
        let is_known = scope.module.as_ref().is_some_and(crate::gated::in_modules);
        let may_be_told = |path: &Trail, name: &str| match may_be_a_trait(path) {
            // `use crate as serde;` is there for what a derive writes.
            Trait::No => path.len() > 1 || path.first().is_some_and(|first| first == name),
            Trait::Maybe => false,
            // Any other path that the crate can answer starts at a module of the file. What starts at another crate is most of them.
            Trait::Ask => is_known && (is_relative(path) || (!is_a_body && path.first().is_some_and(|first| names_a_module(first)))),
        };
        let shared = vis(item) != Vis::Private;
        let leaves = leaves(&tree).into_iter().filter(|(_, path, name)| name.as_ref().is_none_or(|name| may_be_told(path, name)));
        let candidate = |tree: &ast::UseTree, path: Trail, name: Option<String>, glob: bool| Candidate {
            of: item.syntax().clone(),
            kind: Kind::Use,
            spaces: ALL,
            own: vec![tree.syntax().text_range()],
            scope: scope.clone(),
            shared,
            tree: tree.syntax().clone(),
            path,
            name,
            named: Named::No,
            glob,
            if_alike: false,
            if_root: false,
            if_std: 0,
            if_open: Vec::new(),
            if_first: Vec::new(),
            under: Vec::new(),
            by_globs: Vec::new(),
            by_a_macro: false,
            if_a_type: Vec::new(),
            tests_if_a_type: false,
        };
        found.extend(leaves.map(|(tree, path, name)| candidate(&tree, path, name, false)));
        if code.has_a_glob_in(item.syntax().text_range()) {
            for (tree, path, names) in globs(&tree, scope) {
                if names.is_empty() {
                    found.push(candidate(&tree, path.clone(), None, true));
                }
                let of = |name: String| (path.then(vec![name.clone()]), name);
                found.extend(names.into_iter().map(of).map(|(path, name)| candidate(&tree, path, Some(name), true)));
            }
        }
    }
    let mut items = Vec::new();
    items_of(tree, text, &mut items);
    for (of, kind, name, own) in items {
        let Some(list) = of.parent() else { continue };
        let scope = scopes.entry(list).or_insert_with_key(scope_of);
        let named = ast::AnyHasName::cast(of.clone()).and_then(|i| i.name()).filter(|_| !scope.is_rewritten);
        let Some(named) = named else { continue };
        found.push(Candidate {
            spaces: kind.spaces(),
            of,
            kind,
            own,
            scope: scope.clone(),
            shared: false,
            tree: named.syntax().clone(),
            path: Trail::new(),
            name: Some(name),
            named: Named::No,
            glob: false,
            if_alike: false,
            if_root: false,
            if_std: 0,
            if_open: Vec::new(),
            if_first: Vec::new(),
            under: Vec::new(),
            by_globs: Vec::new(),
            by_a_macro: false,
            if_a_type: Vec::new(),
            tests_if_a_type: false,
        });
    }
    // In the order of the file, as the outline takes them.
    found.sort_by_key(|c| c.of.text_range().start());
    hand_on(&mut found, code);
    found
}

/// Says of each glob in `found` whether a `pub` one after it in the same module gives the same items. rustc keeps the first of two globs that
/// give an item, and the item is as visible as the second makes it: where that exports it, the first isn't unused. The crate says which of
/// them a build here has.
fn hand_on(found: &mut [Candidate], code: &Code) {
    if !found.iter().any(|c| c.glob) {
        return;
    }
    // The path of a module, however it is written from beside it.
    let of = |path: &Trail| path.iter().skip_while(|name| *name == "self").cloned().collect::<Trail>();
    // The `pub` globs, by the list that they are in.
    let mut open: HashMap<SyntaxNode, Vec<PubGlob>> = HashMap::new();
    for item in code.uses.iter().filter(|item| vis(*item) == Vis::Public && code.has_a_glob_in(item.syntax().text_range())) {
        let Some(list) = item.syntax().parent() else { continue };
        let trees = item.syntax().descendants().filter_map(ast::UseTree::cast).filter(|tree| tree.star_token().is_some());
        let cfgs = Rc::new(code.builds_of(item.syntax()));
        open.entry(list).or_default().extend(trees.filter_map(|tree| {
            let mut path = Vec::new();
            for tree in tree.syntax().ancestors().filter_map(ast::UseTree::cast) {
                let mut all = tree.path().map_or(Some(Vec::new()), |path| segments(&path))?;
                all.append(&mut path);
                path = all;
            }
            let path = Trail::from(path);
            // What std gives is nothing of this crate.
            let at = tree.syntax().text_range().start();
            (!is_std(&path)).then(|| PubGlob { at, path: of(&path), start: start_of(&path), cfgs: cfgs.clone() })
        }));
    }
    if open.is_empty() {
        return;
    }
    let is_glob = |c: &Candidate| c.glob && c.scope.list.kind() != SyntaxKind::STMT_LIST;
    // The path of each that is a candidate, without the name that it gives.
    let from = |c: &Candidate| of(&if c.name.is_some() { c.path.up_to(c.path.len() - 1) } else { c.path.clone() });
    let known: HashMap<TextSize, Trail> = found.iter().filter(|c| is_glob(c)).map(|c| (c.tree.text_range().start(), from(c))).collect();
    // Those of each path so far, with their `cfg`s: the first that a build has gives the item there, and those after it nothing.
    let mut before: HashMap<(SyntaxNode, Trail), Vec<GlobAt>> = HashMap::new();
    for c in found.iter_mut().filter(|c| is_glob(c) && c.name.is_some()) {
        let Some(open) = open.get(&c.scope.list) else { continue };
        let (at, path) = (c.tree.text_range().start(), from(c));
        // One of a module that isn't seen may give the same item under another path.
        let gives = |other: &&PubGlob| other.at > at && (other.path == path || !known.contains_key(&other.at));
        let mut after: Vec<OpenGlob> = Vec::new();
        for other in open.iter().filter(gives) {
            let other = OpenGlob { cfgs: other.cfgs.to_vec(), start: other.start.clone() };
            if !after.contains(&other) {
                after.push(other);
            }
            // More say nothing more: a module may have thousands.
            if after.len() > MOST_UNDER_A_CFG {
                break;
            }
        }
        let before = before.entry((c.scope.list.clone(), path)).or_default();
        // A glob is here once for each name that it gives.
        if before.last().is_none_or(|(last, _)| *last != at) {
            before.push((at, code.builds_of(&c.of)));
        }
        let [before @ .., (_, own)] = before.as_slice() else { continue };
        // Every build with this one has that one.
        if after.is_empty() || before.iter().any(|(_, cfgs)| cfgs.iter().all(|cfg| own.contains(cfg))) {
            continue;
        }
        if after.len() > MOST_UNDER_A_CFG || after.contains(&OpenGlob::default()) {
            after = vec![OpenGlob::default()];
        }
        c.if_open = after;
        c.if_first = before.iter().take(MOST_UNDER_A_CFG).map(|(_, cfgs)| cfgs.clone()).collect();
    }
}

/// Where a glob is, and the attributes with a `cfg` around it.
type GlobAt = (TextSize, Vec<String>);

/// [`OpenGlob::start`] of a `path`: none where that starts in the crate.
fn start_of(path: &Trail) -> Vec<String> {
    let until = path.iter().position(|name| !name.is_empty()).filter(|_| !is_relative(path));
    until.map_or_else(Vec::new, |first| path.iter().take(first + 1).cloned().collect())
}

/// A `pub` glob that may give items of the crate: where it is, the path of its module, [`OpenGlob::start`], and the attributes with a `cfg`
/// around it.
struct PubGlob {
    at: TextSize,
    path: Trail,
    start: Vec<String>,
    cfgs: Rc<Vec<String>>,
}

/// The `use`s and the items of a file with names that nothing in it asks for, the last first. The outline adds the attributes around each.
pub(crate) fn unused(text: &str, tree: &SyntaxNode, lines: &LineIndex, may: &MaybeSet) -> Vec<(SyntaxNode, Unused)> {
    if includes(text) {
        return Vec::new();
    }
    let code = Code::new(text, tree.clone(), may);
    let mut found = candidates(text, tree, &code);
    let sought = Sought::new(found.iter().filter_map(|c| c.name.clone()));
    // The candidates of each name that have no use yet.
    let mut open: Vec<Vec<usize>> = vec![Vec::new(); sought.all.len()];
    for (i, candidate) in found.iter().enumerate() {
        if let Some(name) = &candidate.name {
            open[sought.all[name]].push(i);
        }
    }
    if found.is_empty() {
        return Vec::new();
    }
    let place = |at: usize| u32::try_from(at).map_or(TextSize::from(u32::MAX), TextSize::from);
    let mut left = found.iter().filter(|c| c.name.is_some()).count();
    for (at, word) in words(text, |word| sought.has(word)) {
        let open = &mut open[sought.all[word]];
        if open.is_empty() {
            continue;
        }
        if matches!(open.as_slice(), [one] if found[*one].own.iter().any(|own| own.contains(place(at)))) {
            continue;
        }
        if is_plainly_no_use(text, at, word) {
            continue;
        }
        let Some(spot) = code.spot(at, word) else { continue };
        let cfgs = OnceCell::new();
        let is_a_primitive = spot.is_a_primitive();
        open.retain(|&i| {
            let c = &found[i];
            let import = c.import(word);
            let local = code.local(&spot, &import);
            if local != Local::No {
                found[i].by_a_macro |= local == Local::UnlessByAMacro;
                return true;
            }
            let named = code.names(&spot, &import);
            // The crate says where the globs of another module that has the word lead.
            let of_globs = if named == Named::No { None } else { code.asks_the_globs(&spot, &import, &c.scope) };
            // Where the globs that are seen settle it, one that a macro writes may still give it.
            let is_asked = !c.by_a_macro && (named == Named::No || of_globs.is_some());
            let by_a_macro = is_asked && code.may_be_by_a_macro(&spot, &import);
            let (if_alike, if_root, if_std) =
                if named == Named::No { code.asks_the_crate(&spot, &import, &c.scope) } else { (false, false, 0) };
            found[i].if_alike |= if_alike;
            found[i].if_root |= if_root;
            found[i].if_std |= if_std;
            found[i].by_a_macro |= by_a_macro;
            let c = &found[i];
            // The crate says whether it gives a type. What starts at std is a module, most of the time.
            let if_a_type = is_a_primitive && c.kind.is_use() && !is_std(&c.path);
            let named = if named == Named::Tests && c.scope.is_for_tests { Named::Yes } else { named };
            if let Some(module) = of_globs.filter(|_| c.by_globs.len() < MOST_BY_GLOBS) {
                let by = ByGlob { module, tests: named == Named::Tests, if_a_type };
                if !c.by_globs.contains(&by) {
                    found[i].by_globs.push(by);
                }
                return true;
            }
            // The crate says whether a build here has what is under a `cfg`, unless the candidate is under the same.
            let around: &Vec<String> = if named == Named::No { &Vec::new() } else { cfgs.get_or_init(|| code.cfgs_around(&spot.node)) };
            // That only tests have it is what `named` says.
            let is_said = |cfg: &String| named == Named::Tests && cfg == "cfg(test)";
            let under = if if_a_type { &c.if_a_type } else { &c.under };
            // Places in tests take no room from the others, which say more.
            let in_tests = |cfgs: &Vec<String>| cfgs.iter().any(|cfg| cfg == "cfg(test)");
            let is_in_tests = named == Named::Tests || in_tests(around);
            let is_full = || under.iter().filter(|cfgs| in_tests(cfgs) == is_in_tests).count() >= MOST_UNDER_A_CFG;
            let is_told = around.iter().all(is_said) || is_full() || {
                let own = code.cfgs_around(&c.of);
                around.iter().all(|cfg| is_said(cfg) || own.contains(cfg))
            };
            // A `#[test]` has no `cfg` of its own.
            let of_tests = (!is_told && named == Named::Tests && !around.iter().any(is_said))
                .then(|| around.iter().cloned().chain(["cfg(test)".to_string()]).collect());
            let around = of_tests.as_ref().unwrap_or(around);
            if if_a_type {
                match named {
                    Named::No => {}
                    Named::Tests if is_told => found[i].tests_if_a_type = true,
                    // Every build has this one: the others say nothing more.
                    _ if is_told => found[i].if_a_type = vec![Vec::new()],
                    _ if under.iter().any(|cfgs| cfgs.is_empty() || cfgs == around) => {}
                    _ => found[i].if_a_type.push(around.clone()),
                }
                return true;
            }
            if !is_told {
                if !c.under.contains(around) {
                    found[i].under.push(around.clone());
                }
                return true;
            }
            found[i].named = c.named.or(named);
            let is_open = found[i].named != Named::Yes;
            left -= usize::from(!is_open);
            is_open
        });
        if left == 0 {
            break;
        }
    }
    by_use(found, text, tree, lines)
}

/// What is left of `found`, by its `use`s and items, the last first.
fn by_use(found: Vec<Candidate>, text: &str, tree: &SyntaxNode, lines: &LineIndex) -> Vec<(SyntaxNode, Unused)> {
    let mut out: Vec<(SyntaxNode, Unused)> = Vec::new();
    let is_left = |c: &Candidate| match c.kind {
        Kind::Use => true,
        Kind::Macro => is_plain(&c.of),
        _ => is_plain(&c.of) && !has_a_live_part(c, text, tree),
    };
    // One name of a glob is a use of it.
    let used: HashSet<TextRange> = found.iter().filter(|c| c.glob && c.named == Named::Yes).map(|c| c.tree.text_range()).collect();
    let is_unused = |c: &Candidate| c.named != Named::Yes && !(c.glob && used.contains(&c.tree.text_range()));
    for c in found.into_iter().filter(|c| is_unused(c) && is_left(c)) {
        if out.last().is_none_or(|(of, _)| *of != c.of) {
            let block = c.scope.list.kind() == SyntaxKind::STMT_LIST;
            let vis = ast::Use::cast(c.of.clone()).map_or(Vis::Private, |item| vis(&item));
            out.push((c.of, Unused { attrs: Attrs::default(), vis, block, kind: c.kind, leaves: Vec::new() }));
        }
        let (line, column) = lines.position(text, c.tree.text_range().start());
        let leaf = Leaf {
            at: At { line, column },
            text: if c.kind.is_use() { c.tree.text().to_string() } else { c.name.clone().unwrap_or_default() },
            path: c.path,
            name: c.name,
            tests: c.named == Named::Tests,
            glob: c.glob,
            if_alike: c.if_alike,
            if_root: c.if_root,
            if_std: c.if_std,
            if_open: c.if_open,
            if_first: c.if_first,
            under: c.under,
            by_globs: c.by_globs,
            by_a_macro: c.by_a_macro,
            if_a_type: c.if_a_type,
            tests_if_a_type: c.tests_if_a_type,
        };
        if let Some((_, unused)) = out.last_mut() {
            unused.leaves.push(leaf);
        }
    }
    out.reverse();
    out
}

/// Whether a macro defined in the file writes a `use` with a glob, by the text of its definition. Anything may be before the `use` there:
/// `() => (use super::*;)`, `$v use super::*;`.
pub(crate) fn writes_a_glob(text: &str, tree: &SyntaxNode) -> bool {
    let has_a_glob = |at: &usize| text[*at..].split(';').next().is_some_and(|item| item.contains('*'));
    let is_a_word = |at: &usize| {
        let (before, after) = (&text.as_bytes()[..*at], &text.as_bytes()[at + "use".len()..]);
        !before.last().is_some_and(|b| is_word(*b)) && !after.first().is_some_and(|b| is_word(*b))
    };
    let is_in_a_macro = |at: usize| {
        let token = token_at(tree, at, "use").filter(|t| t.kind() == SyntaxKind::USE_KW);
        token.is_some_and(|t| t.parent_ancestors().any(|a| is_a_macro(a.kind())))
    };
    may_define(text) && text.match_indices("use").map(|(at, _)| at).filter(is_a_word).filter(has_a_glob).any(is_in_a_macro)
}

/// Whether `text` has an `include!`, whose file may name anything.
fn includes(text: &str) -> bool {
    text.contains("include") && text.match_indices("include").any(|(at, word)| text[at + word.len()..].trim_start().starts_with('!'))
}

// --- What the crate says ---

/// A file, as far as the names that are asked for go.
struct Known {
    /// Whether it has an `include!`, whose file may name anything.
    includes: bool,
    /// Where it has each of the names.
    places: HashMap<String, Vec<usize>>,
    /// Read for a file that has a name that is asked for: most have none.
    uses: OnceCell<Uses>,
    /// Read for a file with a name that is told but for the word `test` before it.
    covered: OnceCell<Covered>,
    /// Where the first word `test` in it ends; the last number for none.
    test: OnceCell<usize>,
    /// See [`Known::may_be_off`].
    off: OnceCell<Vec<Range<usize>>>,
    /// Its parse, once one of them is asked for; none for one that nests too deep.
    code: OnceCell<Option<Code>>,
}

impl Known {
    /// Its `use`s: `text` is its own.
    fn uses(&self, text: &str) -> &Uses {
        self.uses.get_or_init(|| Uses::new(text))
    }

    /// Whether what its text has at `at` may be under a `cfg` that one of the two builds here is known to lack, but for `cfg(test)`, which is
    /// told by the word.
    fn may_be_off(&self, text: &str, config: &Config, at: usize) -> bool {
        let is_off = |of: &str| {
            // One with a comment in it is left to the parse.
            if of.contains('/') {
                return true;
            }
            let cfg: String = "cfg".chars().chain(of.chars().filter(|c| !c.is_whitespace())).collect();
            cfg != "cfg(test)" && [false, true].iter().any(|test| config.leaves_out(*test, std::iter::once(cfg.as_str())))
        };
        let is_off = |at: &usize| in_parentheses(&text[at + "cfg".len()..]).is_some_and(is_off);
        let read = || {
            // Most files have none, and aren't read for where one ends.
            let mut found = text.match_indices("cfg").map(|(at, _)| at).filter(is_off).peekable();
            let Some(_) = found.peek() else { return Vec::new() };
            let lexed = LexedStr::new(nesting::edition(config.edition), text);
            found.map(|at| at..end_of_what_it_is_on(&lexed, at)).collect()
        };
        self.off.get_or_init(read).iter().any(|off| off.contains(&at))
    }
}

/// No less than what the attribute with the `cfg` at `at` is on, by its end: the first `;` that is in no bracket after it, or the end of what
/// the attribute is in. The end of the file for one that isn't plainly `#[cfg(..)]`, as `#![cfg(..)]` is about all that it is in.
fn end_of_what_it_is_on(lexed: &LexedStr<'_>, at: usize) -> usize {
    use SyntaxKind as K;
    let (mut from, mut to) = (0, lexed.len());
    while from < to {
        let middle = usize::midpoint(from, to);
        if lexed.text_start(middle) < at { from = middle + 1 } else { to = middle }
    }
    let end = lexed.text_start(lexed.len());
    let is_plain = from >= 2 && from < lexed.len() && lexed.text_start(from) == at;
    if !is_plain || lexed.kind(from - 1) != K::L_BRACK || lexed.kind(from - 2) != K::POUND {
        return end;
    }
    // In the brackets of the attribute.
    let mut depth = 1_usize;
    for i in from..lexed.len() {
        match lexed.kind(i) {
            K::L_PAREN | K::L_BRACK | K::L_CURLY => depth += 1,
            K::R_PAREN | K::R_BRACK | K::R_CURLY | K::SEMICOLON if depth == 0 => return lexed.text_start(i),
            K::R_PAREN | K::R_BRACK | K::R_CURLY => depth -= 1,
            _ => {}
        }
    }
    end
}

/// What `text` starts with, after any space, from a `(` to its `)`.
fn in_parentheses(text: &str) -> Option<&str> {
    let text = text.trim_start();
    let mut depth = 0_usize;
    for (at, c) in text.char_indices() {
        match c {
            '(' => depth += 1,
            // None is open where the text starts with it: `f(cfg)`.
            ')' => depth = depth.checked_sub(1)?,
            _ => {}
        }
        if depth == 0 {
            return (at > 0).then(|| &text[..=at]);
        }
    }
    None
}

/// What the text of a file says of what brings names into it.
struct Uses {
    /// Whether it may define a macro.
    defines: bool,
    /// Whether it may have a glob.
    has_a_glob: bool,
    /// From each of its `use`s to its `;`.
    all: Vec<(usize, usize)>,
}

impl Uses {
    fn new(text: &str) -> Uses {
        let all: Vec<(usize, usize)> = use_places(text).map(|at| (at, end_of_use(text, at))).collect();
        let in_brackets = |at: usize| text[at..].split(';').next().is_some_and(|of| of.contains('*'));
        let has_a_glob = all.iter().any(|(from, to)| text[*from..*to].contains('*')) || uses_in_brackets(text).any(in_brackets);
        Uses { defines: may_define(text), has_a_glob, all }
    }
}

/// The parts of a file that its tokens don't say are code in every build that has the file: comments, literals, attributes, and what an
/// attribute with the word `test` may be on. Reading them costs a small part of what a parse does.
struct Covered(Vec<Range<usize>>);

impl Covered {
    fn new(text: &str, edition: Edition) -> Covered {
        use SyntaxKind as K;
        let lexed = LexedStr::new(edition, text);
        let after = |i: usize| (i + 1..lexed.len()).find(|i| !lexed.kind(*i).is_trivia());
        let mut out = Vec::new();
        // For each bracket that is open, whether such an attribute may be on what is read now, and whether it is on all of it. The first
        // is the file.
        let mut open = vec![(false, false)];
        let mut from = None;
        let mut i = 0;
        while i < lexed.len() {
            let start = i;
            let kind = lexed.kind(i);
            match kind {
                K::POUND => {
                    let bang = after(i).filter(|i| lexed.kind(*i) == K::BANG);
                    if let Some(bracket) = after(bang.unwrap_or(i)).filter(|i| lexed.kind(*i) == K::L_BRACK) {
                        let (mut depth, mut has_test) = (0_usize, false);
                        for at in bracket..lexed.len() {
                            i = at;
                            match lexed.kind(at) {
                                K::L_BRACK => depth += 1,
                                K::R_BRACK => depth -= 1,
                                _ => has_test |= lexed.text(at) == "test",
                            }
                            if depth == 0 {
                                break;
                            }
                        }
                        if depth != 0 {
                            return Covered::all(text);
                        }
                        if let Some((next, all)) = open.last_mut() {
                            *(if bang.is_some() { all } else { next }) |= has_test;
                        }
                        out.push(lexed.text_start(start)..lexed.text_range(i).end);
                    }
                }
                K::L_CURLY | K::L_PAREN | K::L_BRACK => open.push((false, false)),
                K::R_CURLY | K::R_PAREN | K::R_BRACK => {
                    open.pop();
                    // Only what can't go on with what the attribute is on says that this ended: not the `if` of `A { a } if b => c`.
                    let is_over = kind == K::R_CURLY && after(i).is_none_or(|i| starts_another(lexed.kind(i)));
                    match open.last_mut() {
                        Some((next, _)) => *next &= !is_over,
                        None => return Covered::all(text),
                    }
                }
                K::SEMICOLON => open.last_mut().into_iter().for_each(|(next, _)| *next = false),
                _ if kind == K::COMMENT || kind.is_literal() => out.push(lexed.text_range(i)),
                _ => {}
            }
            let is_for_tests = open.iter().any(|(next, all)| *next || *all);
            if is_for_tests {
                from.get_or_insert(lexed.text_start(start));
            } else if let Some(from) = from.take() {
                out.push(from..lexed.text_range(i).end);
            }
            i += 1;
        }
        if open.len() != 1 || lexed.errors().next().is_some() {
            return Covered::all(text);
        }
        out.extend(from.map(|from| from..text.len()));
        out.sort_unstable_by_key(|range| (range.start, range.end));
        // Those in another go, so that the last one that starts before a place is the one that may have it.
        let mut end = 0;
        out.retain(|range| {
            let is_more = range.end > end;
            end = end.max(range.end);
            is_more
        });
        Covered(out)
    }

    fn all(text: &str) -> Covered {
        Covered(std::iter::once(0..text.len()).collect())
    }

    fn has(&self, at: usize) -> bool {
        let next = self.0.partition_point(|range| range.start <= at);
        next.checked_sub(1).is_some_and(|i| self.0[i].end > at)
    }
}

/// Whether a token after a `}` is of another item, statement or arm than the one that the `}` is of.
fn starts_another(kind: SyntaxKind) -> bool {
    use SyntaxKind as K;
    let is_word = matches!(
        kind,
        K::IDENT
            | K::CONST_KW
            | K::ENUM_KW
            | K::FN_KW
            | K::IMPL_KW
            | K::LET_KW
            | K::MOD_KW
            | K::PUB_KW
            | K::RETURN_KW
            | K::SELF_KW
            | K::STATIC_KW
            | K::STRUCT_KW
            | K::TRAIT_KW
            | K::TYPE_KW
            | K::USE_KW
    );
    is_word || matches!(kind, K::POUND | K::R_CURLY)
}

/// What the text of a file says of a name.
enum Told {
    Named(Named),
    /// Its parse says what these places are.
    Asks(Asks),
}

/// The places of a name that the parse of a file is asked of.
struct Asks {
    known: Rc<Known>,
    places: Vec<usize>,
}

/// See [`Asker::files_of`].
type SeenBy<'k> = Rc<BTreeMap<&'k Path, [Named; 2]>>;

struct Asker<'c, 'k, 't, 'f> {
    krate: &'c Crate<'k>,
    config: &'c Config,
    texts: &'c Texts<'t>,
    tree: &'c Tree<'f>,
    names: OnceCell<Names<'c, 'k>>,
    /// The modules whose `pub` names other crates may have.
    open: OnceCell<Vec<bool>>,
    macros: OnceCell<Option<Macros>>,
    /// Of each of [`CALLED_IN`].
    hidden: [OnceCell<Option<Vec<PathBuf>>>; 3],
    /// The crate's files.
    own: BTreeSet<&'k Path>,
    /// Those that may define a macro.
    definers: OnceCell<Vec<&'k Path>>,
    /// Whether each module may have one that the crate's walk doesn't ([`loads_more`]), in each of [`CALLED_IN`].
    loads: Vec<[bool; 3]>,
    /// The names of every [`Leaf`], and `include`.
    wanted: Sought,
    /// The files of the modules that see a name, by those modules ([`Asker::files_of`]).
    seers: RefCell<HashMap<Range<usize>, SeenBy<'k>>>,
    /// The files that were asked, `None` for one that can't be read.
    files: RefCell<HashMap<PathBuf, Option<Rc<Known>>>>,
    /// The modules of each file, once one is asked for.
    of_files: OnceCell<HashMap<&'k Path, Vec<usize>>>,
    /// What the globs of a file's modules give the names of ([`Names::given_from`]).
    given: RefCell<HashMap<PathBuf, Option<BTreeSet<usize>>>>,
    /// What the `use`s of the crate's files call by another name ([`renames`]), once an import is about to be unused.
    renames: OnceCell<Vec<Rename>>,
    /// The same of the files of [`Asker::hidden`].
    hidden_renames: [OnceCell<Vec<Rename>>; 3],
    /// The names that the package's manifest gives its dependencies, once a glob may be of one.
    dependencies: OnceCell<BTreeSet<String>>,
}

/// The builds that a call of a macro may load a file in, by whether they have `cfg(test)`; `None` is any, known here or not.
const CALLED_IN: [Option<bool>; 3] = [None, Some(false), Some(true)];

/// The lints that [`check`] has the findings of.
const LINTS: [Lint; 3] = [Lint::DeadCode, Lint::UnusedImports, Lint::UnusedMacros];

/// Which builds here may have one of `places` of the file, each the attributes with a `cfg` around it, that name a leaf of `found` in the module
/// `m`: [`Leaf::under`] or [`Leaf::if_a_type`].
fn named_under(krate: &Crate<'_>, config: &Config, m: usize, found: &Unused, places: &[Vec<String>]) -> Named {
    if places.is_empty() {
        return Named::No;
    }
    if places.iter().any(Vec::is_empty) {
        return Named::Yes;
    }
    named_where(krate, config, m, found, &|test| may_have_one(config, test, places))
}

/// Which builds here may have one of `open`, those of [`Leaf::if_open`] that may give what the glob `leaf` does, if other crates may have the
/// names of the module `m`.
fn open_under(krate: &Crate<'_>, config: &Config, m: usize, found: &Unused, leaf: &Leaf, open: &[Vec<String>]) -> Named {
    if open.is_empty() {
        return Named::No;
    }
    let is_first = |test: bool| !leaf.if_first.iter().any(|cfgs| config.surely_has(test, cfgs.iter().map(String::as_str)));
    named_where(krate, config, m, found, &|test| may_have_one(config, test, open) && is_first(test))
}

/// Whether the build that `test` says may have one of `places`, each the attributes with a `cfg` around it. One without `cfg(test)` has none
/// of tests, also where code under a `cfg` that is off is checked and [`Config::leaves_out`] leaves out nothing.
fn may_have_one(config: &Config, test: bool, places: &[Vec<String>]) -> bool {
    let has = |cfgs: &Vec<String>| {
        (test || !cfgs.iter().any(|cfg| cfg == "cfg(test)")) && !config.leaves_out(test, cfgs.iter().map(String::as_str))
    };
    places.iter().any(has)
}

/// In which builds `found`, in the module `m`, is named, when `has` says it of the one with `cfg(test)` and of the one without.
fn named_where(krate: &Crate<'_>, config: &Config, m: usize, found: &Unused, has: &dyn Fn(bool) -> bool) -> Named {
    // Where no build here has the import, it is looked at for one that isn't known, which may have what names it too.
    if is_in_no_build(krate, config, m, found) {
        return Named::Yes;
    }
    // An integration test has no build without `cfg(test)`, and an example none with it.
    let (builds, _) = krate.may_have(&krate.modules[m]);
    let has = |test: bool| (!config.only_built || builds.all().contains(&test)) && has(test);
    Named::of(has(false), has(true))
}

/// Whether every build here is known to lack `found`, in the module `m`.
fn is_in_no_build(krate: &Crate<'_>, config: &Config, m: usize, found: &Unused) -> bool {
    let of_it = || krate.modules[m].attrs.cfg.iter().chain(&found.attrs.cfg);
    let (builds, _) = krate.may_have(&krate.modules[m]);
    of_it().next().is_some() && builds.all().iter().all(|&test| lacks(config, Some(test), of_it()))
}

/// Whether the build that is one of [`CALLED_IN`] is known to lack what is under the predicates `cfgs`.
fn lacks<'c>(config: &Config, build: Option<bool>, cfgs: impl Iterator<Item = &'c String>) -> bool {
    let attrs = || cfgs.map(|cfg| format!("cfg({cfg})")).collect::<Vec<_>>();
    build.is_some_and(|test| config.leaves_out(test, attrs().iter().map(String::as_str)))
}

/// What the crate has to say of: each with its module, and whether only builds with tests have it. What those name is used then, which
/// leaves out most of a file of tests: its names are searched for in no file.
fn asked<'k>(krate: &Crate<'k>, config: &Config) -> Vec<(usize, &'k Unused, bool)> {
    let mut out = Vec::new();
    // The modules that a `pub mod` at each step leads to, which export every `pub use`: no name is looked up for those. One without a
    // name exports nothing.
    let mut is_public = vec![false; krate.modules.len()];
    for (m, module) in krate.modules.iter().enumerate() {
        is_public[m] |= m == 0;
        for (i, of) in &module.children {
            if is_public[m] && matches!(&module.items[*i], Item::Mod(found) if found.vis == Vis::Public) {
                for child in of {
                    is_public[*child] = true;
                }
            }
        }
        // It is the same for all without attributes in a module.
        let mut of_module: BTreeMap<Lint, [Option<bool>; 2]> = BTreeMap::new();
        for item in module.items {
            let Item::Unused(found) = item else { continue };
            let lint = found.kind.lint();
            let is_exported = found.vis == Vis::Public && !found.block && is_public[m];
            if !config.on.has(lint) || (is_exported && found.leaves.iter().all(|leaf| leaf.name.is_some())) {
                continue;
            }
            // Most of what is under a `cfg` is in a build here, and takes no look at the other files.
            if found.leaves.iter().all(|leaf| named_under(krate, config, m, found, &leaf.under) == Named::Yes) {
                continue;
            }
            let mut own = [None; 2];
            let [without_tests, in_any] = if found.attrs == Attrs::default() { of_module.entry(lint).or_default() } else { &mut own };
            let ask = || levels_in(krate, config, lint, module, &found.attrs, &|test| !test).is_empty();
            let only_tests = *without_tests.get_or_insert_with(ask);
            let is_told = || found.leaves.iter().all(|leaf| leaf.tests);
            if only_tests && (is_told() || *in_any.get_or_insert_with(|| levels_of(krate, config, lint, module, &found.attrs).is_empty())) {
                continue;
            }
            out.push((m, found, only_tests));
        }
    }
    out
}

/// Every finding of the crate.
pub(crate) fn check(krate: &Crate<'_>, config: &Config, texts: &Texts<'_>, tree: &Tree<'_>, out: &mut Vec<(PathBuf, Finding)>) {
    if !LINTS.iter().any(|lint| config.on.has(*lint)) {
        return;
    }
    let mut asked = asked(krate, config);
    let names = OnceCell::new();
    // What the crate exports is used, and no file is searched for its name.
    let open: OnceCell<Vec<bool>> = OnceCell::new();
    let is_open = |m: usize| open.get_or_init(|| names.get_or_init(|| Names::new(krate)).open_modules())[m];
    asked.retain(|(m, found, _)| {
        let may_be_exported = found.vis == Vis::Public && !found.block && found.leaves.iter().all(|leaf| leaf.name.is_some());
        !(may_be_exported && is_open(*m))
    });
    if asked.is_empty() {
        return;
    }
    let leaves = asked.iter().flat_map(|(_, found, _)| &found.leaves);
    let wanted = Sought::new(leaves.filter_map(|leaf| leaf.name.clone()).chain(["include".to_string()]));
    let asker = Asker {
        krate,
        config,
        texts,
        tree,
        names,
        open,
        macros: OnceCell::new(),
        hidden: Default::default(),
        own: krate.modules.iter().map(|module| module.file).collect(),
        definers: OnceCell::new(),
        loads: krate
            .modules
            .iter()
            .map(|module| CALLED_IN.map(|build| loads_more(module, &|cfg| lacks(config, build, cfg.iter()))))
            .collect(),
        wanted,
        seers: RefCell::default(),
        files: RefCell::default(),
        of_files: OnceCell::new(),
        given: RefCell::default(),
        renames: OnceCell::new(),
        hidden_renames: Default::default(),
        dependencies: OnceCell::new(),
    };
    for (m, found, only_tests) in asked {
        let (module, lint) = (&krate.modules[m], found.kind.lint());
        let named = |leaf| match asker.named(m, found, leaf, only_tests) {
            Named::Tests if only_tests => Named::Yes,
            named => named,
        };
        let mut leaves: Vec<(&Leaf, Named)> = Vec::new();
        for leaf in &found.leaves {
            match leaves.last_mut().filter(|(last, _)| leaf.glob && last.at == leaf.at) {
                // Another name of the same glob.
                Some((_, all)) if *all == Named::Yes => {}
                Some((_, all)) => *all = named(leaf).or(*all),
                None => leaves.push((leaf, named(leaf))),
            }
        }
        let mut said: Vec<&Leaf> = Vec::new();
        // Each of the two builds may have some that the other one lacks: rustc has a warning in each. The one with `cfg(test)` says
        // nothing new when it starts at the same place and all of its names are in the other's.
        for test in [false, true] {
            let unused: Vec<&Leaf> = leaves.iter().filter(|(_, named)| named.lacks(test)).map(|(leaf, _)| *leaf).collect();
            let Some(at) = unused.iter().map(|leaf| leaf.at).min() else { continue };
            let is_said = said.iter().map(|leaf| leaf.at).min() == Some(at)
                && unused.iter().all(|leaf| said.iter().any(|other| std::ptr::eq(*leaf, *other)));
            if is_said {
                continue;
            }
            let levels = levels_in(krate, config, lint, module, &found.attrs, &|t| t == test);
            if levels.is_empty() {
                continue;
            }
            crate::work::found(lint);
            let (At { line, column }, message) =
                (at, if found.kind.is_use() { message(&unused) } else { found.kind.message(&unused[0].text) });
            out.extend(levels.into_iter().map(|level| {
                let finding = Finding { lint, level, line, column, message: message.clone(), suggestion: None };
                (module.file.to_path_buf(), finding)
            }));
            said = unused;
        }
    }
}

/// What rustc says of `unused`: their texts, in the order of the letters.
fn message(unused: &[&Leaf]) -> String {
    let mut texts: Vec<String> = unused.iter().map(|leaf| format!("`{}`", leaf.text)).collect();
    texts.sort_unstable();
    match texts.as_slice() {
        [one] => format!("unused import: {one}"),
        [one, two] => format!("unused imports: {one} and {two}"),
        [some @ .., last] => format!("unused imports: {}, and {last}", some.join(", ")),
        [] => String::new(),
    }
}

impl<'k> Asker<'_, 'k, '_, '_> {
    /// The crate's files that may define a macro, those that can't be read too.
    fn definers(&self) -> &[&'k Path] {
        // By the text alone: most define none, and aren't searched for the names.
        let find = || self.own.iter().copied().filter(|file| self.texts.read(file).is_none_or(|text| may_define(&text))).collect();
        self.definers.get_or_init(find)
    }

    /// The files of the modules `of`, each with the builds that may have one of those that it is: here, and where no other `cfg` than
    /// `cfg(test)` is known. Once for all that these see.
    fn files_of(&self, of: Range<usize>) -> SeenBy<'k> {
        let read = |of: &Range<usize>| {
            let mut files: BTreeMap<&'k Path, [Named; 2]> = BTreeMap::new();
            for module in &self.krate.modules[of.clone()] {
                let (_, unsure) = self.krate.may_have(module);
                let has =
                    |test: bool| (test || !module.attrs.test) && !lacks(self.config, Some(test), module.attrs.cfg.iter().skip(unsure));
                let any = if module.attrs.test { Named::Tests } else { Named::Yes };
                let builds = files.entry(module.file).or_insert([Named::No; 2]);
                *builds = [builds[0].or(Named::of(has(false), has(true))), builds[1].or(any)];
            }
            Rc::new(files)
        };
        self.seers.borrow_mut().entry(of).or_insert_with_key(read).clone()
    }

    /// Whether something names `leaf`, of a `use` in the module `m`, or may, as far as the crate says.
    fn named(&self, m: usize, found: &Unused, leaf: &Leaf, only_tests: bool) -> Named {
        let from = leaf.path.before_last();
        let is_alike = from.is_some_and(|from| from == self.krate.modules[m].name);
        let named = self.named_as(m, found, leaf, only_tests, is_alike);
        // Few imports come this far, and the other files are read for a new name of the module for those alone.
        if named == Named::Yes || is_alike || !from.is_some_and(|from| self.is_renamed(m, found, from)) {
            return named;
        }
        self.named_as(m, found, leaf, only_tests, true)
    }

    /// Whether a `use` of the crate, or of a file that a macro may load, may call the module `m` of `found` `name`, by itself or through
    /// another: `use a as b; use b as name;`.
    fn is_renamed(&self, m: usize, found: &Unused, name: &str) -> bool {
        let read = || self.own.iter().filter_map(|file| self.texts.read(file)).flat_map(|text| renames(&text)).collect();
        let own = self.renames.get_or_init(read);
        let hidden = self.loaded_in(&self.loads, m, found).flat_map(|i| self.hidden_renames(i));
        let all: Vec<&Rename> = own.iter().chain(hidden).collect();
        // From `name` back to what it may be.
        let (mut seen, mut next) = (HashSet::from([name]), vec![name]);
        while let Some(name) = next.pop() {
            for Rename { from, .. } in all.iter().filter(|rename| rename.to == name) {
                match from.as_deref() {
                    None => return true,
                    Some(from) if from == self.krate.modules[m].name => return true,
                    Some(from) => {
                        if seen.insert(from) {
                            next.push(from);
                        }
                    }
                }
            }
        }
        false
    }

    /// What the `use`s of the files of [`Asker::hidden`] call by another name. None where those may be anywhere: [`Asker::named_by_loaded`]
    /// takes an import that they may see for named then.
    fn hidden_renames(&self, i: usize) -> &[Rename] {
        let read = || {
            let files = self.hidden(i).into_iter().flatten();
            files.filter_map(|file| self.texts.read(file)).flat_map(|text| renames(&text)).collect()
        };
        self.hidden_renames[i].get_or_init(read)
    }

    /// [`Asker::named`], where `is_alike` is [`Import::is_alike`].
    fn named_as(&self, m: usize, found: &Unused, leaf: &Leaf, only_tests: bool, is_alike: bool) -> Named {
        // In edition 2015 a path starts at the crate's root, and the glob's module was looked for beside it.
        if leaf.glob && self.krate.edition_2015 && m != 0 && leaf.path.first().is_some_and(|first| first != "self") {
            return Named::Yes;
        }
        let Some(name) = &leaf.name else { return Named::No };
        let gives_no_type = found.kind.is_use() && is_primitive(name) && self.names().gives_no_type(m, &leaf.path.names());
        let mut under = named_under(self.krate, self.config, m, found, &leaf.under);
        if !gives_no_type {
            let by_a_type = named_under(self.krate, self.config, m, found, &leaf.if_a_type);
            under = under.or(by_a_type).or(if leaf.tests_if_a_type { Named::Tests } else { Named::No });
        }
        if under == Named::Yes || (only_tests && (leaf.tests || under == Named::Tests)) {
            return Named::Yes;
        }
        if found.vis == Vis::Public && !found.block && self.may_be_exported(m) {
            return Named::Yes;
        }
        // What a glob gives was seen to be no trait.
        if found.kind.is_use() && !leaf.glob && may_be_a_trait(&leaf.path) == Trait::Ask && !self.is_no_trait(m, &leaf.path) {
            return Named::Yes;
        }
        let own = self.krate.modules[m].file;
        let is_root = m == 0 && !found.block && self.krate.edition_2015;
        let around = std::iter::successors(Some(m), |m| self.krate.modules[*m].parent);
        let std_around = around.fold(0, |all, m| all | std_crate(self.krate.modules[m].name));
        if (leaf.if_alike && is_alike) || (leaf.if_root && is_root) || leaf.if_std & std_around != 0 {
            return Named::Yes;
        }
        let is_exported = !leaf.if_open.is_empty() && self.may_be_exported(m);
        let may_give = |other: &&OpenGlob| is_exported && !self.is_of_a_dependency(m, &other.start);
        let open: Vec<Vec<String>> = leaf.if_open.iter().filter(may_give).map(|other| other.cfgs.clone()).collect();
        let open = open_under(self.krate, self.config, m, found, leaf, &open);
        if open == Named::Yes || (only_tests && open == Named::Tests) {
            return Named::Yes;
        }
        if leaf.by_a_macro && self.krate.writes_globs {
            return Named::Yes;
        }
        let by_globs = self.named_by_globs(m, leaf, gives_no_type);
        if by_globs == Named::Yes || (only_tests && by_globs == Named::Tests) {
            return Named::Yes;
        }
        // The modules that see the import, by their files.
        let is_shared = found.vis != Vis::Private && !found.block;
        let seers = if is_shared { 0..self.krate.modules.len() } else { m..self.krate.modules[m].end };
        let seers = if found.block { m..m } else { seers };
        let is_a_macro = found.kind == Kind::Macro;
        // A macro's name has no module.
        let seers = if is_a_macro { 0..self.krate.modules.len() } else { seers };
        let spaces = found.kind.spaces();
        let below = self.files_of(seers.clone());
        let below_it = Import {
            name,
            path: &leaf.path,
            shared: is_shared,
            is_alike,
            std_around,
            is_root,
            is_a_macro,
            spaces,
            gives_no_type,
            seen: Seen::Below,
        };
        // Where only tests have it, one of them that names it is all there is to know: the macros are read for no more.
        let is_told = |all: Named| all == Named::Yes || (only_tests && all == Named::Tests);
        let mut all = under.or(open).or(by_globs).or(if leaf.tests { Named::Tests } else { Named::No });
        // The answer is the same in any order, and a parse costs the most: every file's text is asked first, then the files that are
        // parsed already.
        // Where no build here has the import, neither do those have the files below it.
        let unknown = usize::from(is_in_no_build(self.krate, self.config, m, found));
        let mut asks = Vec::new();
        for (&file, builds) in below.iter().filter(|(file, _)| **file != own) {
            let builds = builds[unknown];
            if builds == Named::No {
                continue;
            }
            match self.by_text(file, &below_it, builds == Named::Tests) {
                Told::Named(named) => all = all.or(named.and(builds)),
                Told::Asks(of) => asks.push((file, builds, of)),
            }
            if is_told(all) {
                return Named::Yes;
            }
        }
        asks.sort_by_key(|(_, _, of)| of.known.code.get().is_none());
        for (file, builds, of) in asks {
            // One that can't say more isn't parsed.
            if all.or(builds) != all {
                all = all.or(self.by_parse(file, m, found, &below_it, of).and(builds));
            }
            if is_told(all) {
                return Named::Yes;
            }
        }
        let of_macros = Import { seen: Seen::Macros, ..below_it };
        let mut naming: BTreeSet<String> = BTreeSet::new();
        for file in self.definers().iter().filter(|file| **file != own && !below.contains_key(*file)) {
            let Some(more) = self.macros_naming(file, &of_macros) else { return Named::Yes };
            naming.extend(more);
        }
        if self.may_call(naming, below.keys().copied().filter(|file| *file != own).chain([own])) {
            return Named::Yes;
        }
        all = all.or(self.named_by_loaded(m, found, seers, &below_it));
        if is_told(all) {
            return Named::Yes;
        }
        if self.macros().is_some_and(|macros| macros.may_use(name, self.texts)) { Named::Yes } else { all }
    }

    /// Those of [`CALLED_IN`] in which one of the modules that `loads` is of may load a file, as far as the answer for `found` in the module
    /// `m` depends on it.
    fn loaded_in<'l>(&self, loads: &'l [[bool; 3]], m: usize, found: &Unused) -> impl Iterator<Item = usize> + use<'l> {
        // Where no call is under a `cfg`, or no build here is asked about, one answer is for all.
        let is_one =
            loads.iter().all(|[any, plain, test]| any == plain && any == test) || is_in_no_build(self.krate, self.config, m, found);
        let in_builds = if is_one { 0..1 } else { 1..3 };
        in_builds.filter(|i| loads.iter().any(|loads| loads[*i]))
    }

    /// Whether a module that a macro loads names `import`, of `found` in the module `m`, which the modules `seers` see.
    fn named_by_loaded(&self, m: usize, found: &Unused, seers: Range<usize>, import: &Import<'_>) -> Named {
        let mut all = Named::No;
        for i in self.loaded_in(&self.loads[seers], m, found) {
            let named = match self.hidden(i) {
                Some(hidden) => hidden.iter().map(|file| self.in_file(file, m, found, import)).fold(Named::No, Named::or),
                None => Named::Yes,
            };
            all = all.or(named.and([Named::Yes, Named::Plain, Named::Tests][i]));
        }
        all
    }

    /// Whether another module of the file of the module `m` names `leaf`, by a glob that leads to it.
    fn named_by_globs(&self, m: usize, leaf: &Leaf, gives_no_type: bool) -> Named {
        let may_mean = |by: &&ByGlob| !(by.if_a_type && gives_no_type) && self.may_be_given_in(m, &by.module);
        let named = |by: &ByGlob| if by.tests { Named::Tests } else { Named::Yes };
        leaf.by_globs.iter().filter(may_mean).map(named).fold(Named::No, Named::or)
    }

    fn names(&self) -> &Names<'_, 'k> {
        self.names.get_or_init(|| Names::new(self.krate))
    }

    /// Whether other crates may have the `pub` names of the module `m`.
    fn may_be_exported(&self, m: usize) -> bool {
        self.open.get_or_init(|| self.names().open_modules())[m]
    }

    /// Whether a path of a `use` in the module `m` that starts as `start` says is seen to lead to a dependency of the package.
    fn is_of_a_dependency(&self, m: usize, start: &[String]) -> bool {
        let Some(name) = start.last() else { return false };
        self.dependencies.get_or_init(|| self.tree.dependency_names(self.krate)).contains(name) && self.names().is_a_crate(m, start)
    }

    /// Whether `path`, of a `use` in the module `m`, is seen to name an item of the crate that isn't a trait.
    fn is_no_trait(&self, m: usize, path: &Trail) -> bool {
        let from = if self.krate.edition_2015 { 0 } else { m };
        // Most are of another crate, which takes no look at the names.
        let Some(first) = path.first() else { return false };
        let is_here = |item: &Item| match item {
            Item::Mod(Mod { name, .. }) | Item::Type { name, .. } => name == first,
            Item::Use(Use { name, .. }) => name.as_ref().is_none_or(|name| name == first),
            _ => false,
        };
        let is_block = self.krate.modules[from].block;
        if !is_relative(path) && !is_block && !self.krate.modules[from].items.iter().any(is_here) {
            return false;
        }
        let names = self.names();
        let item = names.only(m, &path.names(), false, true).or_else(|| {
            // What a macro, another crate or a `cfg` may make a type of the name too is a trait for all that is known.
            names.types(m, &path.names()).is_empty().then(|| names.only(m, &path.names(), true, true))?
        });
        item.is_some_and(|(m, i)| matches!(self.krate.modules[m].items[i], Item::Type { .. } | Item::Value { .. }))
    }

    /// The files that a macro may load as modules, beside the crate's, in the `i`th of [`CALLED_IN`]; `None` when they may be anywhere.
    fn hidden(&self, i: usize) -> Option<&Vec<PathBuf>> {
        let find = || {
            let is_off = |cfg: &Trail| lacks(self.config, CALLED_IN[i], cfg.iter());
            let hidden = self.tree.hidden_but(self.krate, true, false, &is_off).filter(|_| !self.krate.lacks_a_file(true))?;
            Some(hidden.files().filter(|file| !self.own.contains(file)).map(Path::to_path_buf).collect())
        };
        self.hidden[i].get_or_init(find).as_ref()
    }

    /// The macros of the packages that this one depends on by a path, if there are any.
    fn macros(&self) -> Option<&Macros> {
        let read = || {
            let all = Wanted::new(self.wanted.all.keys().cloned().collect());
            let has_some = self.tree.outside(self.krate).get().is_some_and(|outside| !outside.is_empty());
            has_some.then(|| macros_of(self.krate, self.texts, self.tree, true, &all, &|path| self.texts.scan_once(path, &all)))
        };
        self.macros.get_or_init(read).as_ref()
    }

    /// Whether one of `files` may call a macro of `naming`, or one of the crate's that calls it.
    fn may_call<'p>(&self, mut naming: BTreeSet<String>, mut files: impl Iterator<Item = &'p Path>) -> bool {
        if naming.is_empty() {
            return false;
        }
        let items = || self.krate.modules.iter().flat_map(|module| module.items);
        loop {
            let more = items().filter_map(|item| match item {
                Item::MacroDef { name, calls, .. } if calls.iter().any(|to| naming.contains(to)) => Some(name),
                // What imports one by another name.
                Item::Use(Use { path, name: Some(name), .. }) if path.last().is_some_and(|last| naming.contains(last)) => Some(name),
                _ => None,
            });
            let more: Vec<String> = more.filter(|name| !naming.contains(*name)).cloned().collect();
            if more.is_empty() {
                break;
            }
            naming.extend(more);
        }
        files.any(|file| self.texts.read(file).is_none_or(|text| words(&text, |word| naming.contains(word)).next().is_some()))
    }

    /// The macros that `file` defines and whose bodies may name `import`, or include a file that may; `None` where that can't be told.
    fn macros_naming(&self, file: &Path, import: &Import<'_>) -> Option<Vec<String>> {
        let known = self.known(file)?;
        let text = self.texts.read(file)?;
        // What is before the first macro, a field or in a comment is in no macro's body, and no file is parsed for it.
        let first = ["macro_rules", "macro "].iter().filter_map(|word| text.find(word)).min()?;
        let places = [import.name, "include"].map(|name| (name, known.places.get(name)));
        let mut out = Vec::new();
        for (name, places) in places {
            for &at in places.into_iter().flatten().filter(|at| **at > first && !is_plainly_no_use(&text, **at, name)) {
                let code = self.code(file, &known)?;
                if !code.defines_at(at) {
                    continue;
                }
                let Some(spot) = code.spot(at, name).filter(|spot| spot.in_a_macro) else { continue };
                if name == import.name && code.names(&spot, import) == Named::No {
                    continue;
                }
                let of = spot.node.ancestors().filter(|a| is_a_macro(a.kind())).last().and_then(ast::AnyHasName::cast)?;
                out.push(of.name()?.text().trim_start_matches("r#").to_string());
            }
        }
        Some(out)
    }

    /// What `file` has of the names that are asked for.
    fn known(&self, file: &Path) -> Option<Rc<Known>> {
        if let Some(known) = self.files.borrow().get(file) {
            return known.clone();
        }
        let known = self.texts.read(file).map(|text| {
            let mut places: HashMap<String, Vec<usize>> = HashMap::new();
            for (at, word) in words(&text, |word| self.wanted.has(word)) {
                places.entry(word.to_string()).or_default().push(at);
            }
            Rc::new(Known {
                includes: includes(&text),
                places,
                uses: OnceCell::new(),
                covered: OnceCell::new(),
                test: OnceCell::new(),
                off: OnceCell::new(),
                code: OnceCell::new(),
            })
        });
        self.files.borrow_mut().insert(file.to_path_buf(), known.clone());
        known
    }

    fn code<'n>(&self, file: &Path, known: &'n Known) -> Option<&'n Code> {
        let parse = || {
            let text = self.texts.read(file)?;
            Some(Code::new(&text, nesting::tree_in(&text, self.config.edition)?.syntax().clone(), &self.krate.may_be_set))
        };
        known.code.get_or_init(parse).as_ref()
    }

    /// Whether something in `file` may name `import`: yes too where that can't be told. Of a file that `is_for_tests`, which only they have,
    /// whether that is in tests alone isn't asked.
    fn in_file(&self, file: &Path, m: usize, found: &Unused, import: &Import<'_>) -> Named {
        match self.by_text(file, import, false) {
            Told::Named(named) => named,
            Told::Asks(of) => self.by_parse(file, m, found, import, of),
        }
    }

    /// [`Asker::in_file`], as far as its text says.
    fn by_text(&self, file: &Path, import: &Import<'_>, is_for_tests: bool) -> Told {
        let Some(known) = self.known(file).filter(|known| !known.includes) else { return Told::Named(Named::Yes) };
        // Most files have no such word, and none is parsed for that.
        let Some(places) = known.places.get(import.name) else { return Told::Named(Named::No) };
        // Most are in a `use` or after a path, and what those say is in the text: a file is parsed for the others.
        let (mut rest, mut given) = (Vec::new(), Vec::new());
        let Some(text) = self.texts.read(file) else { return Told::Named(Named::Yes) };
        let uses = known.uses(&text);
        // A call in a file of tests is told by its text, as nothing is left to ask of where it is.
        let may_be_called = is_for_tests && import.spaces & VALUES != 0;
        // The word `test` is before what only tests have.
        let end_of_test = || text.find("test").map_or(usize::MAX, |from| from + "test".len());
        let is_after_test = |at: usize| *known.test.get_or_init(end_of_test) <= at;
        // A `cfg` that a build here lacks may be about what is after it.
        let is_told = |at: usize| !known.may_be_off(&text, self.config, at);
        // One that stands alone is what a glob gives, in a file that is one module and has nothing of that name itself.
        let is_of_a_glob = OnceCell::new();
        let is_from_a_glob = || {
            let is_other = |at: usize| may_be_defined(&text, at) || uses.all.iter().any(|(from, to)| (*from..*to).contains(&at));
            uses.has_a_glob && !places.iter().any(|at| is_other(*at)) && words(&text, |word| word == "mod").next().is_none()
        };
        for &at in places {
            let next = uses.all.partition_point(|(from, _)| *from <= at);
            let of = next.checked_sub(1).map(|i| uses.all[i]).filter(|(_, to)| at < *to);
            let how = match of {
                Some((from, _)) => written_in_a_use(&text[from + "use".len()..at]),
                None => written_after(&text[..at]),
            };
            match how {
                Some(Written::Not) => {}
                Some(Written::Root) => {
                    if import.is_root {
                        rest.push(at);
                    }
                }
                Some(Written::Alone) => {
                    let line = text[..at].rsplit('\n').next().unwrap_or_default();
                    let is_called = import.is_a_macro && text[at + import.name.len()..].starts_with('!');
                    if is_called && !line.contains("//") && !is_after_test(at) && is_told(at) {
                        return Told::Named(Named::Yes);
                    }
                    if may_be_called
                        && is_plainly_a_call(&text, at, import.name)
                        && *is_of_a_glob.get_or_init(is_from_a_glob)
                        && is_told(at)
                    {
                        return Told::Named(Named::Yes);
                    }
                    // Without a glob a name that stands alone is the file's own, but for one that a macro has.
                    if import.is_a_macro || of.is_some() || uses.has_a_glob || uses.defines || self.krate.writes_globs {
                        rest.push(at);
                    }
                }
                Some(Written::After(names)) if !uses.defines && !import.is_given_by(&names, false) => {}
                Some(Written::After(names)) if import.is_given_by(&names, false) && !is_after_test(at) && is_told(at) => {
                    return Told::Named(Named::Yes);
                }
                Some(Written::After(names))
                    if may_be_called && import.is_given_by(&names, false) && is_plainly_a_call(&text, at, import.name) && is_told(at) =>
                {
                    return Told::Named(Named::Yes);
                }
                how => {
                    if matches!(how, Some(Written::After(names)) if import.is_given_by(&names, false)) {
                        given.push(at);
                    }
                    rest.push(at);
                }
            }
        }
        // What isn't in tests, although the word is before it. An import takes its name in every space, so that the path is all there is to ask.
        given.retain(|at| is_told(*at));
        if import.spaces == ALL && known.code.get().is_none() && !given.is_empty() {
            let covered = known.covered.get_or_init(|| Covered::new(&text, nesting::edition(self.config.edition)));
            if given.iter().any(|at| !covered.has(*at)) {
                return Told::Named(Named::Yes);
            }
        }
        rest.retain(|at| !is_plainly_no_use(&text, *at, import.name));
        if rest.is_empty() { Told::Named(Named::No) } else { Told::Asks(Asks { places: rest, known: known.clone() }) }
    }

    /// The modules that `file` is, those in braces in it too.
    fn modules_of(&self, file: &Path) -> Option<&Vec<usize>> {
        let read = || {
            let mut all: HashMap<&Path, Vec<usize>> = HashMap::new();
            for (m, module) in self.krate.modules.iter().enumerate() {
                all.entry(module.file).or_default().push(m);
            }
            all
        };
        self.of_files.get_or_init(read).get(file)
    }

    /// Whether a glob of the module that `names` lead to, from the file of the module `m`, may give what `m` has. Yes for one that the crate
    /// doesn't know.
    fn may_be_given_in(&self, m: usize, names: &[String]) -> bool {
        let modules = &self.krate.modules;
        let file = modules[m].file;
        let leads_to = |of: usize| {
            let in_braces = |m: &usize| modules[*m].parent.is_some_and(|above| modules[above].file == file);
            let around = std::iter::successors(Some(of), |m| modules[*m].parent).take_while(in_braces);
            around.map(|m| modules[m].name).eq(names.iter().rev().map(String::as_str))
        };
        let of: Vec<usize> = self.modules_of(file).into_iter().flatten().copied().filter(|of| leads_to(*of)).collect();
        of.is_empty() || self.names().given_from(&of, true).is_none_or(|given| given.contains(&m))
    }

    /// Whether a glob of a module in `file` may give what the module `m` has. Yes for a file that isn't one of the crate's.
    fn may_be_given(&self, file: &Path, m: usize) -> bool {
        if let Some(given) = self.given.borrow().get(file) {
            return given.as_ref().is_none_or(|given| given.contains(&m));
        }
        let given = self.modules_of(file).and_then(|of| self.names().given_from(of, true));
        let may_be = given.as_ref().is_none_or(|given| given.contains(&m));
        self.given.borrow_mut().insert(file.to_path_buf(), given);
        may_be
    }

    /// [`Asker::in_file`], of the places that its text doesn't tell of, for the import `found` of the module `m`.
    fn by_parse(&self, file: &Path, m: usize, found: &Unused, import: &Import<'_>, Asks { known, places }: Asks) -> Named {
        let Some(code) = self.code(file, &known) else { return Named::Yes };
        let mut all = Named::No;
        for spot in places.into_iter().filter_map(|at| code.spot(at, import.name)) {
            let local = code.local(&spot, import);
            if local == Local::Yes || (local == Local::UnlessByAMacro && !self.krate.writes_globs) {
                continue;
            }
            let mut named = code.names(&spot, import);
            if named != Named::No && code.is_by_a_glob(&spot, import) && !self.may_be_given(file, m) {
                named = Named::No;
            }
            if named == Named::No && self.krate.writes_globs && code.may_be_by_a_macro(&spot, import) {
                named = if code.is_for_tests(&spot.node) { Named::Tests } else { Named::Yes };
            }
            if named != Named::No {
                let cfgs = code.cfgs_around(&spot.node);
                named = named.and(named_under(self.krate, self.config, m, found, &[cfgs]));
            }
            all = all.or(named);
            if all == Named::Yes {
                break;
            }
        }
        all
    }
}

/// Whether `module` may have a module that the crate's walk doesn't: by a macro whose own `cfg`s `is_off` doesn't say yes to, or as its file
/// isn't there.
fn loads_more(module: &crate::krate::Module<'_>, is_off: &dyn Fn(&Trail) -> bool) -> bool {
    module.items.iter().enumerate().any(|(i, item)| match item {
        Item::Macro { cfg, .. } => cfg.is_empty() || !is_off(cfg),
        Item::Mod(found) => found.items.is_none() && module.children.get(&i).is_none_or(Vec::is_empty),
        _ => false,
    })
}

#[cfg(test)]
mod tests {
    use super::{Code, Covered, GAP, Rename, Written, is_a_type_of_std, renames, words, written_after, written_in_a_use};
    use crate::crate_lints::tests::{found, found_here, messages_here};
    use crate::{Config, Level, Lint, lint_source};

    /// Where a crate of `files` has the finding.
    fn unused(files: &[(&str, &str)]) -> Vec<String> {
        found(files, Lint::UnusedImports)
    }

    /// The messages of a library that is `text` alone.
    fn messages(text: &str) -> Vec<String> {
        let mut config = Config::default();
        config.set(Lint::UnusedImports, Level::Warn);
        let found = lint_source(text, &config).into_iter().filter(|f| f.lint == Lint::UnusedImports);
        found.map(|f| f.message).collect()
    }

    // What rustc says in each of these is from real clippy 1.100.1 (2026-12-27).

    #[test]
    fn a_message_has_the_names_as_they_are_written() {
        for (text, message) in [
            ("use std::fmt;", "unused import: `std::fmt`"),
            ("use std::collections::{HashSet, HashMap as Of};", "unused imports: `HashMap as Of` and `HashSet`"),
            ("use std::{rc::Rc, fmt::{self}, path :: Path};", "unused imports: `path :: Path`, `rc::Rc`, and `self`"),
            ("use std::fmt::{};", "unused import: `std::fmt::{}`"),
        ] {
            assert_eq!(messages(text), [message], "{text}");
        }
    }

    #[test]
    fn what_may_be_a_trait_is_no_finding() {
        for text in [
            "use std::fmt::Write;",
            "use std::error::Error;",
            "use std::os::unix::ffi::OsStrExt;",
            "use other::Name;",
            "use crate as other;",
            "mod m { pub trait Name {} }\nuse m::Name;",
            "mod m { pub use other::Name; }\nuse m::Name;",
            "mod m { other::items!(); }\nuse m::Name;",
        ] {
            assert_eq!(messages(text), [""; 0], "{text}");
        }
        for text in ["use std::io::Error;", "use other::name;", "use other::MAX_LEN;", "mod m { pub struct Name; }\nuse m::Name;"] {
            assert_eq!(messages(text).len(), 1, "{text}");
        }
    }

    #[test]
    fn a_module_in_another_file_may_name_it() {
        let of = |lib: &str, a: &str| unused(&[("src/lib.rs", lib), ("src/a.rs", a)]).len();
        let private = "mod a;\nuse std::path::Path;\n";
        for a in [
            "use super::*;\npub fn f(_: &Path) {}\n",
            "use super::Path;\npub fn f(_: &Path) {}\n",
            "use super::{Path as P};\npub fn f(_: &P) {}\n",
            "pub fn f(_: &super::Path) {}\n",
            "pub fn f(_: &crate::Path) {}\n",
            "mod b { pub fn f() { use crate::*; let _ = Path::new(\"\"); } }\n",
            "include!(\"b.rs\");\n",
        ] {
            assert_eq!(of(private, a), 0, "{a}");
        }
        for a in [
            "",
            "use std::path::Path;\npub fn f(_: &Path) {}\n",
            "use super::*;\nuse std::path::Path;\npub fn f(_: &Path) {}\n",
            "pub fn f(_: &std::path::Path) {}\n",
            "// Path\npub fn f() { let _ = \"Path\"; }\n",
        ] {
            assert_eq!(of(private, a), 1, "{a}");
        }
        // A glob gives what the module that it leads to has.
        for (a, count) in [
            ("pub use self::b::*;\npub mod b {}\npub fn f(_: &Path) {}\n", 1),
            ("pub use std::cmp::*;\npub fn f(_: &Path) {}\n", 1),
            ("pub enum E { A }\npub use self::E::*;\npub fn f(_: &Path) {}\n", 1),
            ("pub use self::b::*;\npub mod b { pub use super::super::*; }\npub fn f(_: &Path) {}\n", 0),
            ("pub use self::b::*;\npub mod b { pub use self::c::*; mod c { pub use crate::*; } }\npub fn f(_: &Path) {}\n", 0),
            ("pub use self::b::*;\npub mod b { m!(); }\npub fn f(_: &Path) {}\n", 0),
            ("pub use other::*;\npub fn f(_: &Path) {}\n", 0),
            // In another build the path names the root.
            ("#[cfg(windows)]\nmod up {}\n#[cfg(not(windows))]\nuse super as up;\npub use self::up::*;\npub fn f(_: &Path) {}\n", 0),
            ("#[cfg(windows)]\nmod up {}\n#[cfg(not(windows))]\nmod up {}\npub use self::up::*;\npub fn f(_: &Path) {}\n", 1),
            ("pub use self::b::*;\npub mod b {}\npub fn f() { use super::*; let _ = Path::new(\"\"); }\n", 0),
            ("pub use self::b::*;\npub mod b {}\npub fn f() { m!(Path); }\n", 0),
            ("pub use self::b::*;\npub mod b {}\nm! { use super::*; }\npub fn f(_: &Path) {}\n", 0),
        ] {
            let found = unused(&[("src/lib.rs", private), ("src/a.rs", a)]);
            assert_eq!(found.iter().filter(|at| at.contains("lib.rs")).count(), count, "{a}: {found:?}");
        }
        // One that the crate sees may be named from anywhere in it.
        let shared = "mod a;\nmod b { pub(crate) use std::path::Path; }\n";
        assert_eq!(of(shared, "pub fn f(_: &crate::b::Path) {}\n"), 0);
        assert_eq!(of(shared, "use crate::b::*;\npub fn f(_: &Path) {}\n"), 0);
        assert_eq!(of(shared, "use std::path::Path;\npub fn f(_: &Path) {}\n"), 1);
    }

    /// To rustc a primitive type's name is an import's only where that gives a type or a module.
    #[test]
    fn a_primitive_type_is_no_use_of_a_function_called_so() {
        let x = "mod x { pub fn f32() {} pub const i64: i32 = 1; pub mod u8 {} pub struct u16; pub trait u64 {} }\n";
        for (code, count) in [
            ("use self::x::f32; pub fn f(x: f32) -> f32 { x }", 1),
            ("use self::x::f32; pub fn f(x: Vec<f32>) {}", 1),
            ("use self::x::f32; pub fn f() -> bool { f32::MAX > 1.0 }", 1),
            ("use self::x::f32; pub fn f() { assert!(f32::MAX > 1.0); }", 1),
            ("use self::x::f32; pub fn f(x: i32) -> bool { x as f32 > 1.0 }", 1),
            ("use self::x::i64; pub fn f(x: i64) {}", 1),
            ("use self::x::i64 as f32; pub fn f(x: f32) {}", 1),
            ("use self::x::*; pub fn f(x: f32, y: i64) {}", 0),
            ("pub fn f() { use self::x::f32; let _: f32 = 1.0; }", 1),
            ("mod y { use super::x::f32; mod z { use super::*; pub fn f(x: f32) {} } }", 1),
            // A body's glob is one that the crate doesn't know, and the type isn't in the body.
            ("use self::x::f32; mod y { pub enum E { A } fn f(x: f32) { use self::E::*; A; } }", 1),
            // The glob is one too.
            ("use self::x::f32; mod y { pub mod z {} use self::z::*; fn f(x: f32) {} }", 2),
            ("use self::x::f32; pub fn f(x: f32) { f32() }", 0),
            ("use self::x::i64; pub fn f(x: i64) -> [u8; i64] { [0; i64] }", 0),
            ("use self::x::u8; pub fn f(x: u8) {}", 0),
            ("use self::x::u16; pub fn f(x: u16) {}", 0),
            ("use self::x::u64; pub fn f(x: &dyn u64) {}", 0),
            ("use self::x::f32; pub fn f() { m!(f32); }", 0),
            // What can't be told is taken for a use.
            ("use std::f32; pub fn f(x: f32) {}", 0),
            ("use other::f32; pub fn f(x: f32) {}", 0),
            ("use self::y::f32; mod y { pub fn f32() {} m!(); } pub fn f(x: f32) {}", 0),
            ("use self::y::f32; mod y { macro_rules! m { () => { pub mod f32 {} } } m!(); pub fn f32() {} } pub fn f(x: f32) {}", 0),
            ("use self::y::f32; mod y { macro_rules! m { () => { pub fn g() {} } } m!(); pub fn f32() {} } pub fn f(x: f32) {}", 1),
            ("use self::y::f32; mod y { pub fn f32() {} pub use other::*; } pub fn f(x: f32) {}", 0),
            ("use self::y::f32; mod y { pub fn f32() {} #[cfg(windows)] pub mod f32 {} } pub fn f(x: f32) {}", 0),
            // A macro that the glob's module calls may write one.
            ("use self::y::f32; mod y { pub use super::x::*; pub use super::w::*; } mod w { m!(); } pub fn f(x: f32) {}", 0),
            ("use self::y::f32; mod y { pub use super::x::*; pub use super::w::*; } mod w { pub fn g() {} } pub fn f(x: f32) {}", 1),
            // What only tests have is no use in the build without them.
            ("use other::char; #[cfg(test)] mod tests { use super::*; fn t(c: char) -> char { c } }", 1),
            ("use crate::x::u16; #[cfg(test)] fn t(c: u16) {}", 1),
            ("use crate::x::u16; #[cfg(test)] fn t(c: u16) {} pub fn f(c: u16) {}", 0),
            ("use crate::x::u16; pub fn f(c: u16) {} #[cfg(test)] fn t(c: u16) {}", 0),
            ("#[cfg(test)] use crate::x::u16; #[cfg(test)] fn t(c: u16) {}", 0),
            ("use crate::x::u16; #[cfg(windows)] pub fn f(c: u16) {} #[cfg(unix)] pub fn f(c: u16) {}", 0),
        ] {
            let found = unused(&[("src/lib.rs", &format!("{x}{code}\n"))]);
            assert_eq!(found.iter().filter(|at| at.contains("lib.rs:2")).count(), count, "{code}: {found:?}");
        }
        // The same in another file.
        for (of, count) in [("pub fn f32() {}", 1), ("pub mod f32 {}", 0)] {
            let lib = format!("mod a;\nmod x {{ {of} }}\nuse self::x::f32;\n");
            let found = unused(&[("src/lib.rs", &lib), ("src/a.rs", "pub use super::*;\npub fn f(x: f32) {}\n")]);
            assert_eq!(found.iter().filter(|at| at.contains("lib.rs")).count(), count, "{of}: {found:?}");
        }
    }

    #[test]
    fn a_pub_use_that_the_crate_exports_is_no_finding() {
        let of = |text: &str| unused(&[("src/lib.rs", text)]).len();
        let inner = "mod b { pub fn name() {} } pub use self::b::name;";
        assert_eq!(of(&format!("mod a {{ {inner} }}")), 1);
        for exported in [
            inner.to_string(),
            format!("pub mod a {{ {inner} }}"),
            format!("mod a {{ {inner} }} pub use a::*;"),
            format!("mod a {{ {inner} }} mod c {{ pub use crate::a::*; }} pub use c::*;"),
            format!("mod a {{ pub mod d {{ {inner} }} }} pub use a::d as e;"),
            format!("mod a {{ {inner} }} other::export! {{ pub use a::*; }}"),
        ] {
            assert_eq!(of(&exported), 0, "{exported}");
        }
        // A glob in what nothing exports hands nothing on.
        assert_eq!(of(&format!("mod a {{ {inner} }} mod c {{ pub use crate::a::*; }}")), 1);
        // One in a body is the body's.
        assert_eq!(of("pub fn f() { pub use std::fmt; }"), 1);
        // A module in another file, which one of them exports and the other doesn't.
        let a = ("src/a.rs", "pub use std::fmt;\n");
        assert_eq!(unused(&[("src/lib.rs", "mod a;\n"), a]).len(), 1);
        assert_eq!(unused(&[("src/lib.rs", "pub mod a;\n"), a]).len(), 0);
        assert_eq!(
            unused(&[("src/lib.rs", "mod a;\n#[path = \"b.rs\"]\nmod c;\n"), a, ("src/b.rs", "pub use crate::a::fmt as g;\n")]).len(),
            1
        );
    }

    #[test]
    fn a_glob_is_unused_when_all_that_it_gives_is() {
        let of = |text: &str| messages(&format!("mod a {{ {text} }}"));
        let glob = ["unused import: `b::*`"];
        assert_eq!(of("mod b { pub fn one() {} pub struct Two; fn three() {} } use b::*;"), glob);
        assert_eq!(of("mod b { pub fn one() {} pub struct Two; } pub use b::*;"), glob);
        assert_eq!(of("mod b { fn one() {} } use b::*;"), glob);
        assert_eq!(of("pub mod b { pub mod c { pub fn one() {} } } use self::b::c::*;"), ["unused import: `self::b::c::*`"]);
        assert_eq!(of("mod b { pub fn one() {} pub mod c { pub fn two() {} } } use b::{one, c::*};"), ["unused imports: `c::*` and `one`"]);
        for used in [
            "mod b { pub fn one() {} pub fn two() {} } use b::*; pub fn f() { two() }",
            "mod b { pub fn one() {} } pub use b::*; mod c { use super::*; pub fn f() { one() } }",
            // What isn't seen, or may be used without its name.
            "mod b { pub trait Of { fn of(&self) {} } } use b::*;",
            "mod b { other::items!(); } use b::*;",
            "mod b { pub use other::Name; } use b::*;",
            "mod b { #[other::attribute] pub fn one() {} } use b::*;",
            "mod b { #[derive(other::Derive)] pub struct One; } use b::*;",
            "#[other::attribute] mod b { pub fn one() {} } use b::*;",
            "#[cfg(a)] mod b {} #[cfg(not(a))] mod b { pub trait Of {} } use b::*;",
            "mod b { pub fn one() {} } pub fn f() { mod b { pub trait Of {} } use b::*; }",
            "use other::*;",
        ] {
            assert_eq!(of(used).len(), 0, "{used}");
        }
        // No more names than are asked for.
        let many =
            |n: usize| of(&format!("mod b {{ {} }} use b::*;", (0..n).map(|i| format!("pub fn f{i}() {{}}")).collect::<String>())).len();
        assert_eq!((many(super::MOST_OF_A_GLOB), many(super::MOST_OF_A_GLOB + 1)), (1, 0));
        // rustc exports a glob by what it gives.
        assert_eq!(messages("pub mod a { mod b {} pub use self::b::*; }"), ["unused import: `self::b::*`"]);
        assert_eq!(messages("pub mod a { mod b { pub fn one() {} } pub use self::b::*; }").len(), 0);
        // What only tests use.
        assert_eq!(of("mod b { pub fn one() {} pub fn two() {} } use b::*; #[cfg(test)] mod t { fn t() { super::one() } }"), glob);
    }

    const WITH_FEATURES: (&str, &str) =
        ("Cargo.toml", "[package]\nname = \"a\"\nedition = \"2024\"\n[features]\ndefault = [\"on\"]\non = []\noff = []\n");

    /// A place that only tests have is one of theirs under another `cfg` too, with `--check-cfg-off` as without it.
    #[test]
    fn what_only_tests_under_another_cfg_name_is_unused_with_check_cfg_off() {
        let import = "pub mod a { use std::fmt; ATTRS pub fn g(_: fmt::Error) {} }";
        let called = "pub mod a { macro_rules! m { () => {}; } ATTRS pub fn g() { m!(); } }";
        let item = "pub mod a { fn f() {} ATTRS pub fn g() { f() } }";
        for (lint, text) in [(Lint::UnusedImports, import), (Lint::UnusedMacros, called), (Lint::DeadCode, item)] {
            for attrs in ["#[cfg(feature = \"on\")] #[cfg(test)]", "#[cfg(feature = \"on\")] #[test]"] {
                let text = text.replace("ATTRS", attrs);
                let of = |text: &str| [found, found_here].map(|found| found(&[WITH_FEATURES, ("src/lib.rs", text)], lint).len());
                assert_eq!(of(&text), [1, 1], "{text}");
                // What is for tests itself is used by them.
                assert_eq!(of(&format!("#[cfg(test)] {text}")), [0, 0], "{text}");
                let on = text.replace(attrs, "#[cfg(feature = \"on\")]");
                assert_eq!(of(&on), [0, 0], "{on}");
            }
        }
    }

    /// Code of another file that no build here has is no use, unless all code is checked.
    #[test]
    fn what_only_code_of_another_file_that_is_off_names_is_unused() {
        let import = ("use std::fmt;", "pub fn g(_: super::fmt::Error) {}");
        let called = ("macro_rules! m { () => {}; }", "pub fn g() { m!(); }");
        let item = ("fn f() {}", "pub fn g() { super::f() }");
        for (lint, (of, by)) in [(Lint::UnusedImports, import), (Lint::UnusedMacros, called), (Lint::DeadCode, item)] {
            for (on_mod, in_file, counts) in [
                ("", "#[cfg(feature = \"off\")]", [0, 1]),
                ("", "#![cfg(feature = \"off\")]", [0, 1]),
                ("", "#[cfg(/* ) */ feature = \"off\")]", [0, 1]),
                ("#[cfg(feature = \"off\")]", "", [0, 1]),
                ("", "#[cfg(feature = \"on\")]", [0, 0]),
                ("#[cfg(feature = \"on\")]", "", [0, 0]),
                ("", "#[cfg(feature = \"off\")] pub fn z() {}", [0, 0]),
                ("", "#[cfg(other)]", [0, 1]),
                // A `cfg` that is a name, with a `)` right after it, is no attribute, and the one after it still counts.
                ("", "pub fn z(cfg: u8) -> u8 { (cfg) } #[cfg(feature = \"off\")]", [0, 1]),
                ("", "#[cfg(feature = \"off\")] #[cfg(test)]", [1, 1]),
                // One ends with what it is on, or with what that is in.
                ("", "pub fn z() { #[cfg(feature = \"off\")] { let _ = \"}\"; } }", [0, 0]),
                ("", "pub fn z() { #[cfg(feature = \"off\")] return; } #[cfg(feature = \"off\")]", [0, 1]),
                ("", "#[cfg(feature = \"off\")] #[doc = \";\"]", [0, 1]),
                ("", "#[cfg(feature = \"off\")] pub(crate) mod z;", [0, 0]),
                ("", "#[cfg(feature = \"off\")] use std::{mem, ptr};", [0, 0]),
                ("", "#[cfg(feature = \"off\")] mod z; #[cfg(feature = \"off\")]", [0, 1]),
                ("", "#![cfg(feature = \"off\")] mod z;", [0, 1]),
                // What may be a macro may keep what it is on.
                ("", "#[other::attribute] #[cfg(feature = \"off\")]", [0, 0]),
            ] {
                let lib = format!("{of}\n{on_mod}\npub mod b;\n");
                let b = format!("{in_file}\n{by}\n");
                let files = [WITH_FEATURES, ("src/lib.rs", lib.as_str()), ("src/b.rs", b.as_str()), ("src/b/z.rs", "")];
                let found = [found, found_here].map(|found| found(&files, lint).iter().filter(|at| at.contains("lib.rs")).count());
                assert_eq!(found, counts, "{lib}{b}");
            }
        }
    }

    /// However many places in tests are under a `cfg`, one outside of them is still looked at.
    #[test]
    fn places_in_tests_take_no_room_from_the_others() {
        let places = |count: usize, attr: &str| -> String {
            (0..count).map(|i| format!("#[cfg(not(feature = \"x{i}\"))] {attr} pub fn g{i}(_: fmt::Error) {{}} ")).collect()
        };
        let of = |places: &str| found_here(&[WITH_FEATURES, ("src/lib.rs", &format!("use std::fmt; {places}"))], Lint::UnusedImports).len();
        let (off, on) = ("#[cfg(feature = \"off\")] pub fn p(_: fmt::Error) {}", "#[cfg(feature = \"on\")] pub fn p(_: fmt::Error) {}");
        for count in [7, 8, 9, 20] {
            let tests = places(count, "#[cfg(test)]");
            assert_eq!(of(&format!("{tests}{off}")), 1, "{count}");
            assert_eq!(of(&format!("{tests}{on}")), 0, "{count}");
            assert_eq!(of(&format!("{on} {tests}")), 0, "{count}");
        }
        // More places outside of tests than are kept say that it is used.
        assert_eq!(of(&places(9, "#[cfg(feature = \"off\")]")), 0);
        assert_eq!(of(&places(8, "#[cfg(feature = \"off\")]")), 1);
    }

    /// What a `pub` glob of another crate gives is nothing of this one's, so a glob before it isn't exported by it (#319).
    #[test]
    fn a_pub_glob_of_a_dependency_hands_on_no_glob_before_it() {
        let with = |manifest: &str, text: &str| {
            let manifest = format!("[package]\nname = \"a\"\nedition = \"2024\"\n{manifest}");
            unused(&[("Cargo.toml", &manifest), ("src/lib.rs", text)]).len()
        };
        let on = "[dependencies]\nother-crate = \"1\"\n";
        let of = |more: &str| format!("pub mod p {{ use self::a::*; {more} mod a {{ pub fn f() {{}} }} }}");
        let later = of("pub use other_crate::*;");
        assert_eq!(with(on, &later), 1);
        assert_eq!(with("[target.'cfg(unix)'.dependencies]\nother_crate.path = \"../o\"\n", &later), 1);
        for more in [
            "pub use ::other_crate::*;",
            "pub use other_crate::{inner::*, deep::er::*};",
            "#[cfg(a)] pub use other_crate::*;",
            "use other_crate; pub use other_crate::*;",
            "pub use other_crate::*; pub use std::fmt::*;",
        ] {
            assert_eq!(with(on, &of(more)), 1, "{more}");
        }
        assert_eq!(with(on, "extern crate other_crate; use self::a::*; pub use other_crate::*; mod a { pub fn f() {} }"), 1);
        // No dependency is called so.
        assert_eq!(with("", &later), 0);
        assert_eq!(with("[dependencies]\nother = \"1\"\n", &later), 0);
        // It may be a module of the crate, or one beside it may give the same.
        for more in [
            "pub use self::other_crate::*; mod other_crate { pub use super::a::*; }",
            "pub use other_crate::*; mod other_crate { pub use super::a::*; }",
            "pub use other_crate::*; mod b { pub use super::a::*; } use self::b as other_crate;",
            "pub use other_crate::*; other::items!();",
            "pub use other_crate::*; pub use self::a::*;",
            "pub use other_crate::*; pub use unknown::*;",
            // No more than are kept.
            "pub use other_crate::{a::*, b::*}; #[cfg(a)] pub use other_crate::*; #[cfg(b)] pub use other_crate::*; \
             #[cfg(c)] pub use other_crate::*; #[cfg(d)] pub use other_crate::*; #[cfg(e)] pub use other_crate::*; \
             #[cfg(f)] pub use other_crate::*; #[cfg(g)] pub use other_crate::*; #[cfg(h)] pub use other_crate::*;",
        ] {
            assert_eq!(with(on, &of(more)), 0, "{more}");
        }
        assert_eq!(with(on, &format!("extern crate self as other_crate; {}", of("pub use ::other_crate::p::a::*;"))), 0);
        // Edition 2015 has a path start at the root, where the crate is named.
        let old = |root: &str| {
            let manifest = format!("[package]\nname = \"a\"\nedition = \"2015\"\n{on}");
            unused(&[("Cargo.toml", &manifest), ("src/lib.rs", &format!("{root} {later}"))]).iter().filter(|at| at.ends_with(":1")).count()
        };
        assert_eq!(old("extern crate other_crate;"), 1);
        assert_eq!(old("mod other_crate { pub use p::a::*; }"), 0);
    }

    /// In edition 2015 `use b::*;` is of the root's `b`, whatever the module has.
    #[test]
    fn a_glob_of_edition_2015_starts_at_the_root() {
        let of = |edition: &str, path: &str| {
            let manifest = format!("[package]\nname = \"a\"\nedition = \"{edition}\"\n");
            let lib =
                format!("mod b {{ pub fn one() {{}} }}\nmod a {{ mod b {{ pub fn two() {{}} }} use {path}::*; pub fn f() {{ one() }} }}\n");
            unused(&[("Cargo.toml", &manifest), ("src/lib.rs", &lib)]).len()
        };
        assert_eq!((of("2015", "b"), of("2015", "self::b"), of("2021", "b")), (0, 1, 1));
        // One of an empty module has no name to ask for.
        let of_an_empty_one = |edition: &str| {
            let manifest = format!("[package]\nname = \"a\"\nedition = \"{edition}\"\n");
            let lib = "mod b { pub fn one() {} }\nmod a { mod b {} use b::*; pub fn f() { one() } }\n";
            unused(&[("Cargo.toml", &manifest), ("src/lib.rs", lib)]).len()
        };
        assert_eq!((of_an_empty_one("2015"), of_an_empty_one("2021")), (0, 1));
    }

    #[test]
    fn a_module_may_be_called_as_the_one_that_it_imports_from() {
        // In a file of its own, and in braces.
        let of = |name: &str, inner: &str, call: &str| {
            let root = format!("fn main() {{ {call}; }}\n");
            let in_files = unused(&[("src/main.rs", &format!("mod {name};\n{root}")), (&format!("src/{name}.rs"), inner)]).len();
            assert_eq!(unused(&[("src/main.rs", &format!("mod {name} {{ {inner} }}\n{root}"))]).len(), in_files, "{inner} {call}");
            in_files
        };
        let import = "mod fs { pub fn open() {} } pub use fs::open;";
        let glob = "mod fs { pub fn open() {} } pub use fs::*;";
        for (inner, call) in [
            (import, "fs::open()"),
            (import, "self::fs::open()"),
            (import, "crate::fs::open()"),
            (glob, "fs::open()"),
            ("mod fs { pub fn open() {} } pub(crate) use fs::open;", "fs::open()"),
            ("mod fs { pub fn open() {} } pub use self::fs::open;", "self::fs::open()"),
        ] {
            assert_eq!((of("fs", inner, call), of("fs", inner, "other()")), (0, 1), "{inner} {call}");
        }
        // A path from the module itself is the import's own.
        assert_eq!(of("fs", &format!("{import} pub fn f() {{ fs::open() }}"), "fs::f()"), 1);
        // One from the crate's root is the same everywhere.
        let files = [("src/main.rs", "mod a;\nmod fs;\nfn main() { crate::fs::open(); }\n"), ("src/fs.rs", "pub fn open() {}\n")];
        assert_eq!(unused(&[files[0], files[1], ("src/a.rs", "pub mod fs { pub use crate::fs::open; }\n")]).len(), 1);
        // The one that the root imports, as a module of the name hands it on.
        let parser = [("src/parser/mod.rs", "mod parser;\npub use parser::Parser;\n"), ("src/parser/parser.rs", "pub struct Parser;\n")];
        let root = "mod parser;\nuse parser::Parser;\nfn main() { drop(Parser); }\n";
        assert_eq!(unused(&[("src/main.rs", root), parser[0], parser[1]]).len(), 0);
    }

    #[test]
    fn a_module_may_be_reached_by_another_name() {
        // The counts are rustc's, 1.100.1 (2027-01-01).
        let call = "drop(parser::Parser);";
        for (vis, root, count) in [
            ("pub", format!("use a as parser; fn main() {{ {call} }}"), 0),
            ("pub(crate)", format!("use a as parser; fn main() {{ {call} }}"), 0),
            ("pub", format!("use crate::a as parser; fn main() {{ {call} }}"), 0),
            ("pub", format!("use crate::{{a as parser}}; fn main() {{ {call} }}"), 0),
            ("pub", format!("use crate::a::{{self as parser}}; fn main() {{ {call} }}"), 0),
            ("pub", format!("use a as r#parser; fn main() {{ {call} }}"), 0),
            ("pub", format!("use a as b; use b as parser; fn main() {{ {call} }}"), 0),
            // In a body, which the outline of a file leaves out.
            ("pub", format!("fn main() {{ use a as parser; {call} }}"), 0),
            ("pub", format!("mod c {{ pub(crate) use crate::a as parser; }} use c::*; fn main() {{ {call} }}"), 0),
            ("pub", "use a as parser; fn main() { drop(self::parser::Parser); }".to_string(), 0),
            ("pub", "use a as parser; fn main() { parser::other(); }".to_string(), 1),
            // Another module has the name.
            ("pub", format!("mod b {{ pub struct Parser; }} use b as parser; fn main() {{ {call} }}"), 1),
            ("pub", format!("use a as other; mod parser {{ pub struct Parser; }} fn main() {{ {call} }}"), 1),
            ("pub", format!("use std::fmt as parser; fn main() {{ {call} }}"), 1),
        ] {
            let inner = format!("mod parser {{ pub struct Parser; }}\n{vis} use parser::Parser;\n");
            let of = |found: Vec<String>| found.iter().filter(|at| !at.contains("main.rs:1")).count();
            let in_files = of(unused(&[("src/main.rs", &format!("mod a; {root}\n")), ("src/a.rs", &inner)]));
            let in_braces = of(unused(&[("src/main.rs", &format!("{root}\nmod a {{\n{inner}}}\n"))]));
            assert_eq!((in_files, in_braces), (count, count), "{vis} {root}");
        }
    }

    #[test]
    fn a_module_may_be_reached_by_another_name_in_what_a_macro_has() {
        // The counts are rustc's, 1.100.1 (2027-01-02).
        let inner = "mod parser { pub struct Parser; }\npub(crate) use parser::Parser;\npub struct Other;\n";
        let f = "pub fn f() { drop(parser::Parser); }";
        let other = "pub fn f() { drop(parser::Other); }";
        // First in a macro's arguments.
        let same = "macro_rules! same { ($($t:tt)*) => { $($t)* } }";
        for (call, count) in [
            (format!("same!(use crate::a as parser; {f});"), 0),
            (format!("same![use crate::a as parser; {f}];"), 0),
            (format!("same!( use crate::{{a as parser}}; {f});"), 0),
            (format!("same!(use crate::a as parser; {other});"), 1),
            (format!("same!(use crate::b as parser; {f});"), 1),
        ] {
            let root = format!("mod a;\nmod b {{ pub struct Parser; pub struct Other; }}\n{same}\nmod c {{ {call} }}\nfn main() {{}}\n");
            let found = unused(&[("src/main.rs", &root), ("src/a.rs", inner)]);
            assert_eq!(found.iter().filter(|at| at.contains("a.rs")).count(), count, "{call}: {found:?}");
        }
        // #464: rustc has none for these. They are in the gap.
        let named = "macro_rules! named { ($n:ident) => { use crate::a as $n; } }";
        for (call, gap) in [
            (format!("same!(x, use crate::a as parser; {f});"), "`m!(x, use a as b; ..)`"),
            (format!("same!(x => use crate::a as parser; {f});"), "after something else on its line than a bracket, a `;` or `pub`"),
            (format!("dep::rename!(); {f}"), "where a macro of another crate writes it"),
            (format!("{named} named!(parser); {f}"), "`use a as $name`"),
        ] {
            let root = format!("mod a;\n{same}\nmod c {{ {call} }}\nfn main() {{}}\n");
            let found = unused(&[("src/main.rs", &root), ("src/a.rs", inner)]);
            assert_eq!(found.iter().filter(|at| at.contains("a.rs")).count(), 1, "{call}: {found:?}");
            assert!(GAP.contains(gap), "{gap}");
        }
        // These are read: after a `;`, a bracket or `pub`, and on a line of its own.
        for before in ["x; ", "x, #[allow(unused)] ", "x, pub(crate) ", "x,\n"] {
            let call = format!("same!({before}use crate::a as parser; {f});");
            let root = format!("mod a;\n{same}\nmod c {{ {call} }}\nfn main() {{}}\n");
            let found = unused(&[("src/main.rs", &root), ("src/a.rs", inner)]);
            assert_eq!(found.iter().filter(|at| at.contains("a.rs")).count(), 0, "{call}: {found:?}");
        }
        // In a file that only a macro's `mod` loads, and one whose rename another file goes through.
        let load = "macro_rules! load { ($($i:ident)*) => { $(pub mod $i;)* } }";
        for (call, hidden, root, count) in [
            ("load!(h);", format!("use crate::a as parser;\n{f}\n"), "", 0),
            ("load!(h);", "pub fn g() { use crate::a as parser; drop(parser::Parser); }\n".to_string(), "", 0),
            (
                "load!(h);",
                "pub(crate) use crate::a as parser;\n".to_string(),
                "mod c { use crate::h::parser; pub fn f() { drop(parser::Parser); } }",
                0,
            ),
            ("load!(h);", format!("use crate::a as b;\nuse b as parser;\n{f}\n"), "", 0),
            ("load!(h);", format!("use crate::a as parser;\n{other}\n"), "", 1),
            ("load!(h);", format!("use crate::b as parser;\n{f}\n"), "", 1),
        ] {
            let root = format!("mod a;\nmod b {{ pub struct Parser; pub struct Other; }}\n{load}\n{call}\n{root}\nfn main() {{}}\n");
            let found = unused(&[("src/main.rs", &root), ("src/a.rs", inner), ("src/h.rs", &hidden)]);
            assert_eq!(found.iter().filter(|at| at.contains("a.rs")).count(), count, "{call} {hidden} {root}: {found:?}");
        }
        // Under `cfg(test)` only the build with tests has the file, and the other one's finding stays.
        let hidden = format!("use crate::a as parser;\n{f}\n");
        for (cfg, count) in [("", 0), ("#[cfg(test)]", 1)] {
            let root = format!("mod a;\n{load}\n{cfg}\nload!(h);\nfn main() {{}}\n");
            let files = [("src/main.rs", root.as_str()), ("src/a.rs", inner), ("src/h.rs", &hidden)];
            assert_eq!(found_here(&files, Lint::UnusedImports).iter().filter(|at| at.contains("a.rs")).count(), count, "{cfg}");
        }
    }

    #[test]
    fn a_rename_has_the_last_name_of_its_path() {
        let of = |text: &str| renames(text).into_iter().map(|Rename { from, to }| (from, to)).collect::<Vec<_>>();
        let some = |from: &str, to: &str| (Some(from.to_string()), to.to_string());
        assert_eq!(
            of("use a::{b as c, d::{self as e, f}}; fn f() { use g as r#h; 1 as u8; }"),
            [some("b", "c"), some("d", "e"), some("g", "h")]
        );
        let unseen = || (None, "b".to_string());
        assert_eq!(of("use super as b; use crate as b; use self as b; use x::$a as b;"), [unseen(), unseen(), unseen(), unseen()]);
        assert_eq!(of("use a; fn f() { 1 as u8; }"), []);
        // Each once, also one that is first in a macro's arguments and on a line of its own.
        assert_eq!(of("m!(use a as b; use c as d;); m![\n    use e as f;\n];"), [some("c", "d"), some("e", "f"), some("a", "b")]);
    }

    #[test]
    fn a_module_may_be_called_as_a_crate_of_stds() {
        for name in ["alloc", "core", "std"] {
            let of = |inner: &str, call: &str| {
                let root = format!("fn main() {{ {call}; }}\n");
                let in_files = unused(&[("src/main.rs", &format!("mod {name};\n{root}")), (&format!("src/{name}.rs"), inner)]).len();
                assert_eq!(unused(&[("src/main.rs", &format!("mod {name} {{ {inner} }}\n{root}"))]).len(), in_files, "{inner} {call}");
                in_files
            };
            let import = "mod imp { pub fn grab() {} } pub use imp::grab;";
            assert_eq!((of(import, &format!("{name}::grab()")), of(import, "other()")), (0, 1));
            // Another crate of std's isn't it.
            let another = if name == "std" { "core" } else { "std" };
            assert_eq!(of(import, &format!("{another}::grab()")), 1);
            // The module around its own.
            let below = format!("pub mod b {{ {import} }}");
            assert_eq!((of(&below, &format!("{name}::b::grab()")), of(&below, "other()")), (0, 1));
            // Both at once.
            let alike = format!("mod {name} {{ pub fn grab() {{}} }} pub use {name}::grab;");
            assert_eq!((of(&alike, &format!("{name}::grab()")), of(&alike, "other()")), (0, 1));
        }
        // A module of any other name says nothing of std's.
        assert_eq!(
            unused(&[("src/main.rs", "mod a;\nfn main() { std::fmt::format(); }\n"), ("src/a.rs", "pub use std::fmt::format;\n")]).len(),
            1
        );
    }

    #[test]
    fn a_glob_in_a_macros_arguments_may_give_it() {
        let own = |call: &str| messages(&format!("use std::path::Path;\nmod m {{\n    {call}\n}}")).len();
        let below = |call: &str| unused(&[("src/lib.rs", "mod m;\nuse std::path::Path;\n"), ("src/m.rs", call)]).len();
        for call in [
            "other::cfg_if! { if #[cfg(unix)] { use super::*; pub fn f(_: &Path) {} } }",
            "other::same! { use super::{*}; pub fn f(_: &Path) {} }",
            "other::same!(use super::*; pub fn f(_: &Path) {});",
        ] {
            assert_eq!((own(call), below(call)), (0, 0), "{call}");
        }
        let call = "other::same! { use super::other; pub fn f(_: &Path) {} }";
        assert_eq!((own(call), below(call)), (1, 1));
        // A module among them is below the one with the call.
        assert_eq!(messages("use std::path::Path;\nother::same! { mod m { pub fn f(_: &super::Path) {} } }").len(), 0);
        assert_eq!(messages("use std::path::Path;\nother::same! { pub fn f(_: &super::Path) {} }").len(), 1);
    }

    /// A glob reaches what is in its own list: the body or the module that the `use` is in, and the bodies inside.
    #[test]
    fn a_glob_in_a_body_gives_nothing_outside_of_it() {
        for (code, count) in [
            ("pub fn k() { use super::*; E; } pub fn f(name: u8) -> u8 { let name = name; name }", 1),
            ("pub fn f() -> u8 { { use super::*; E; } let name = 1; name }", 1),
            ("pub fn f(a: u8) { match a { 0 => { use super::*; E; } _ => { let name = 1; g(name); } } }", 1),
            ("mod c { use super::super::*; pub fn k() { E; } } pub fn f() -> u8 { let name = 1; name }", 1),
            ("pub struct S; impl S { fn k() { use super::*; E; } fn f() -> u8 { let name = 1; name } }", 1),
            // These reach it.
            ("pub fn k() { use super::*; name(); }", 0),
            ("pub fn k() { use super::*; fn f() { name(); } }", 0),
            ("pub fn k() { use super::*; if true { name(); } }", 0),
            ("pub const K: fn() = { use super::*; name };", 0),
            ("pub fn k() { mod c { use super::super::*; fn f() { name(); } } }", 0),
            ("pub fn k() { { use other::*; E; } } pub use super::*; pub fn f() { name(); }", 0),
            ("pub fn k() { { use other::*; E; } } mod c { pub use super::super::*; } use self::c::*; pub fn f() { name(); }", 0),
            // What a macro is given or writes may go anywhere.
            ("pub fn k() { m! { use super::*; } } pub fn f() { name(); }", 0),
            ("macro_rules! m { () => { use super::*; } } m!(); pub fn f() { name(); }", 0),
        ] {
            let x = "mod x { pub fn name() {} }\nuse self::x::name;\n";
            let own = unused(&[("src/lib.rs", &format!("{x}mod a {{ {code} }}\n"))]);
            let below = unused(&[("src/lib.rs", &format!("{x}mod a;\n")), ("src/a.rs", &format!("{code}\n"))]);
            for found in [own, below] {
                assert_eq!(found.iter().filter(|at| at.contains("lib.rs:2")).count(), count, "{code}: {found:?}");
            }
        }
    }

    #[test]
    fn an_item_hides_what_a_glob_gives_in_its_own_namespace_alone() {
        let of = |import: &str, code: &str| {
            let own = messages(&format!("use {import};\nmod a {{\n    use super::*;\n    {code}\n}}")).len();
            let lib = format!("mod a;\nuse {import};\n");
            assert_eq!(unused(&[("src/lib.rs", &lib), ("src/a.rs", &format!("use super::*;\n{code}\n"))]).len(), own, "{code}");
            own
        };
        for (import, code) in [
            ("std::fmt", "pub fn fmt(_: &fmt::Formatter<'_>) {}"),
            ("std::fmt", "const fmt: u8 = 1; pub fn f(_: &fmt::Formatter<'_>) {}"),
            ("std::fmt", "macro_rules! fmt { () => {} } pub fn f(_: &fmt::Formatter<'_>) {}"),
            ("std::fmt", "use other::fmt; pub fn f(_: &fmt::Formatter<'_>) {}"),
            ("std::mem::swap", "mod swap {} pub fn f() { swap(&mut 1, &mut 2); }"),
            ("other::name", "pub fn name() { name!(); }"),
        ] {
            assert_eq!(of(import, code), 0, "{code}");
        }
        for (import, code) in [
            ("std::fmt", "mod fmt { pub struct A; } pub fn f(_: &fmt::A) {}"),
            ("std::fmt", "use std::fmt; pub fn f(_: &fmt::Formatter<'_>) {}"),
            ("std::path::Path", "pub struct Path { a: u8 } pub fn f(_: &Path) {}"),
            ("std::mem::swap", "pub fn swap() {} pub fn f() { swap(); }"),
        ] {
            assert_eq!(of(import, code), 1, "{code}");
        }
    }

    #[test]
    fn a_module_may_be_called_as_what_it_imports_from() {
        let inline = |module: &str| {
            messages(&format!(
                "mod {module} {{\n    use std::path::Path;\n    mod inner {{\n        use crate::path::Path;\n        pub fn f(_: &Path) {{}}\n    }}\n}}"
            ))
        };
        assert_eq!(inline("path"), [""; 0]);
        assert_eq!(inline("other").len(), 1);
        let of = |module: &str, inner: &str| {
            let lib = format!("mod {module};\n");
            let (file, below) = (format!("src/{module}.rs"), format!("src/{module}/inner.rs"));
            let own = format!("use std::path::Path;\nmod inner {{ {inner} }}\n");
            let apart = [("src/lib.rs", lib.as_str()), (&file, "use std::path::Path;\nmod inner;\n"), (&below, inner)];
            (unused(&[("src/lib.rs", &lib), (&file, &own)]).len(), unused(&apart).len())
        };
        for inner in ["use crate::path::Path;\npub fn f(_: &Path) {}", "pub fn f(_: &crate::path::Path) {}"] {
            assert_eq!(of("path", inner), (0, 0), "{inner}");
            assert_eq!(of("other", inner), (1, 1), "{inner}");
        }
        assert_eq!(of("path", "pub fn f(_: &std::path::Path) {}"), (1, 1));
    }

    #[test]
    fn a_path_of_edition_2015_starts_at_the_root() {
        let of = |edition: &str, root: &str, a: &str| {
            let manifest = format!("[package]\nname = \"a\"\nedition = \"{edition}\"\n");
            let inline = format!("{root}\nmod a {{ {a} }}\n");
            let apart = format!("{root}\nmod a;\n");
            let own = unused(&[("Cargo.toml", &manifest), ("src/lib.rs", &inline)]).len();
            (own, unused(&[("Cargo.toml", &manifest), ("src/lib.rs", &apart), ("src/a.rs", a)]).len())
        };
        for a in [
            "use fmt::Display;\npub fn f(_: &Display) {}",
            "use ::fmt::Display;\npub fn f(_: &Display) {}",
            "use {fmt::Display, other::Name};\npub fn f(_: &Display) {}",
            "pub fn f(_: &::fmt::Display) {}",
            "other::same! { pub fn f(_: &::fmt::Display) {} }",
        ] {
            assert_eq!(of("2015", "use std::fmt;", a), (0, 0), "{a}");
            assert_eq!(of("2018", "use std::fmt;", a), (1, 1), "{a}");
        }
        for a in ["pub fn f(_: &::std::fmt::Display) {}", "use std::fmt;\npub fn f(_: &fmt::Display) {}"] {
            assert_eq!(of("2015", "use std::fmt;", a), (1, 1), "{a}");
        }
        // The import of another module isn't at the root.
        assert_eq!(of("2015", "mod b { use std::fmt; }", "pub fn f(_: &::fmt::Display) {}"), (1, 1));
    }

    #[test]
    fn the_text_says_how_a_name_is_written() {
        let names = |how: Option<Written>| match how {
            None => "?".to_string(),
            Some(Written::Not) => "-".to_string(),
            Some(Written::Root) => "::".to_string(),
            Some(Written::Alone) => String::new(),
            Some(Written::After(names)) => names.join("::"),
        };
        for (text, want) in [
            (" ", ""),
            (" ::", "::"),
            (" a::", "a"),
            (" a :: r#b::", "a::b"),
            (" super::{a, b::{c, d}, ", "super"),
            (" super::{a, b::{c, d as ", "-"),
            (" super::{self as x, b::{c, ", "super::b"),
            (" {a::b, ", ""),
            (" a::{/* { */ ", "?"),
        ] {
            assert_eq!(names(written_in_a_use(text)), want, "{text}");
        }
        for (text, want) in [
            ("let a = ", ""),
            ("let a = b::", "b"),
            ("a: &super:: r#b::", "super::b"),
            ("T::<u8>::", "?"),
            ("<T as A>::", "?"),
            ("b::/* c */", "?"),
        ] {
            assert_eq!(names(written_after(text)), want, "{text}");
        }
    }

    #[test]
    fn a_macro_of_another_file_may_name_it() {
        let lib = "#[macro_use]\nmod a;\nmod b {\n    use std::path::Path;\n    m!();\n}\n";
        let of = |body: &str| unused(&[("src/lib.rs", lib), ("src/a.rs", &format!("macro_rules! m {{ () => {{ {body} }} }}\n"))]).len();
        assert_eq!(of("pub fn f(_: &Path) {}"), 0);
        assert_eq!(of("pub fn f(_: &std::path::Path) {}"), 1);
        // By one that calls it, but not where the module calls neither.
        let inner = "macro_rules! inner { () => { pub fn f(_: &Path) {} } }\n";
        let calls = |lib: &str, body: &str| {
            unused(&[("src/lib.rs", lib), ("src/a.rs", &format!("{inner}macro_rules! m {{ () => {{ {body} }} }}\n"))]).len()
        };
        assert_eq!(calls(lib, "inner!();"), 0);
        assert_eq!(calls(lib, "pub fn f() {}"), 1);
    }

    #[test]
    fn a_module_that_a_macro_loads_may_name_it() {
        let lib = "other::mods! { mod a; }\nuse std::path::Path;\n";
        assert_eq!(unused(&[("src/lib.rs", lib), ("src/a.rs", "use super::*;\npub fn f(_: &Path) {}\n")]).len(), 0);
        assert_eq!(unused(&[("src/lib.rs", lib), ("src/a.rs", "pub fn f() {}\n")]).len(), 1);
        // Its file isn't there.
        assert_eq!(unused(&[("src/lib.rs", "mod a;\nuse std::path::Path;\n")]).len(), 0);
    }

    #[test]
    fn what_only_tests_use_is_unused_in_the_other_build() {
        let lib = "use std::path::Path;\n#[cfg(test)]\nmod a;\n";
        let a = ("src/a.rs", "use super::*;\n#[test]\nfn t() { let _ = Path::new(\"\"); }\n");
        assert_eq!(unused(&[("src/lib.rs", lib), a]), ["src/lib.rs:1"]);
        // An integration test has no other build.
        assert_eq!(unused(&[("src/lib.rs", ""), ("tests/t.rs", lib), ("tests/a.rs", a.1)]), [""; 0]);
        // Each of the two has a warning of its own when they start at other names.
        let two = "use std::{fmt, path::Path};\n#[cfg(test)]\nmod a {\n    use super::*;\n    fn f(_: fmt::Error) {}\n}\n";
        assert_eq!(messages(two), ["unused imports: `fmt` and `path::Path`", "unused import: `path::Path`"]);
    }

    #[test]
    fn what_is_unused_in_the_build_with_tests_alone_is_named() {
        let said = |text: &str| messages_here(&[("src/lib.rs", text)], Lint::UnusedImports);
        // Both start at `fmt`, and only the build with tests has no use of `io`.
        let more = "use std::{fmt, io};\n#[cfg(not(test))]\npub fn g(_: io::Error) {}\n";
        assert_eq!(said(more), ["unused import: `fmt`", "unused imports: `fmt` and `io`"]);
        // Each has a name that the other one lacks.
        let each = "use std::{fmt, io, rc};\n#[cfg(not(test))]\npub fn g(_: io::Error) {}\n#[cfg(test)]\npub fn g(_: rc::Rc<u8>) {}\n";
        assert_eq!(said(each), ["unused imports: `fmt` and `rc`", "unused imports: `fmt` and `io`"]);
        // Those of the build with tests are all in the other's, which starts at the same place: one finding.
        let fewer = "use std::{fmt, io};\n#[cfg(test)]\npub fn g(_: io::Error) {}\n";
        assert_eq!(said(fewer), ["unused imports: `fmt` and `io`"]);
        let same = "use std::{fmt, io};\npub fn g(_: io::Error) {}\n";
        assert_eq!(said(same), ["unused import: `fmt`"]);
    }

    #[test]
    fn an_attribute_or_a_format_may_name_it() {
        for text in [
            "use std::fmt;\n#[serde(with = \"fmt::x\")]\npub struct S;",
            "use a::MAX_LEN;\npub fn f() { println!(\"{MAX_LEN}\"); }",
            "use a::MAX_LEN;\npub fn f() { println!(\"{:>MAX_LEN$}\", 1); }",
            "use a::MAX_LEN;\npub fn f() { println!(\"{:.MAX_LEN$}\", 1.0); }",
            "use a::MAX_LEN;\npub fn f() { println!(\"{:0MAX_LEN$}\", 1); }",
            "use a::MAX_LEN;\npub fn f(x: u8) { println!(\"{x:#0MAX_LEN$x}\"); }",
            "use a::MAX_LEN;\npub fn f() { println!(\"{0:.MAX_LEN$}\", 1.0); }",
            "use a::MAX_LEN;\npub fn f() { println!(\"a\n// {MAX_LEN}\"); }",
            "use a::MAX_LEN;\npub fn f() { println!(\"a\n// {:>MAX_LEN$}\", 1); }",
            "use a::MAX_LEN;\npub fn f() { g(\"a\n// b\", MAX_LEN); }",
            "use a::name;\npub fn f() { /*\n// */ name(); }",
            "use a::name;\n#[name]\npub fn f() {}",
            "#[name]\nmod m { use std::fmt; }",
        ] {
            assert_eq!(messages(text), [""; 0], "{text}");
        }
        for format in ["{:0W$}", "{x:#0W$x}"] {
            let text = format!("const W: usize = 9;\npub fn g(x: u8) -> String {{ format!(\"{format}\", x) }}");
            assert_eq!(said(Lint::DeadCode, &text), [""; 0], "{text}");
        }
        // The `0` there is the argument at an index, and no part of a name.
        assert_eq!(said(Lint::DeadCode, "const W: usize = 9;\npub fn g(x: usize) { println!(\"{:0$}\", x); }").len(), 1);
        for text in ["use std::fmt;\n#[doc = \"fmt\"]\npub struct S;", "use a::name;\n// name() \npub fn f(a: S) { a.name(); }"] {
            assert_eq!(messages(text).len(), 1, "{text}");
        }
    }

    #[test]
    fn the_types_of_std_have_no_trait_among_them() {
        for name in ["Arc", "AtomicU64", "HashMap", "NonZeroI8", "NonZero", "Ordering", "PathBuf"] {
            assert!(is_a_type_of_std(name), "{name}");
        }
        for name in ["AtomicPrimitive", "Debug", "Error", "FromStr", "Hash", "Iterator", "OsStrExt", "Read", "Write"] {
            assert!(!is_a_type_of_std(name), "{name}");
        }
    }

    /// The messages of `lint` in a library that is `text` alone.
    fn said(lint: Lint, text: &str) -> Vec<String> {
        let mut config = Config::default();
        config.set(lint, Level::Warn);
        lint_source(text, &config).into_iter().filter(|f| f.lint == lint).map(|f| f.message).collect()
    }

    // What rustc says in each of these is from real rustc 1.100.1 (2026-12-30).

    #[test]
    fn a_cfg_attr_asks_for_what_it_gives() {
        let of = |attribute: &str, item: &str, lint: Lint| said(lint, &format!("#[{attribute}]\n{item}")).len();
        let (rules, f) = ("macro_rules! m { () => {}; }", "fn f() {}");
        assert_eq!(of("cfg_attr(unix, warn(clippy::todo))", rules, Lint::UnusedMacros), 1);
        assert_eq!(of("cfg_attr(unix, macro_export)", rules, Lint::UnusedMacros), 0);
        assert_eq!(of("cfg_attr(unix, cfg_attr(all(), inline), cold)", f, Lint::DeadCode), 1);
        assert_eq!(of("cfg_attr(all(), derive(Debug, Clone))", "struct S;", Lint::DeadCode), 1);
        for asks in ["unsafe(no_mangle)", "other::entry", "cfg_attr(all(), other::entry)", "inline, other::entry"] {
            assert_eq!(of(&format!("cfg_attr(unix, {asks})"), f, Lint::DeadCode), 0, "{asks}");
        }
        assert_eq!(of("cfg_attr(all(), derive(other::Register))", "struct S;", Lint::DeadCode), 0);
    }

    #[test]
    fn an_item_that_nothing_names_is_dead() {
        for (text, message) in [
            ("fn f() { f() }", "function `f` is never used"),
            ("const C: u8 = 1;", "constant `C` is never used"),
            ("static S: u8 = 1;", "static `S` is never used"),
            ("struct S; impl Default for S { fn default() -> S { S } }", "struct `S` is never constructed"),
            ("enum E { A } impl E { const B: E = E::A; }", "enum `E` is never used"),
            ("union U { a: u8 }", "union `U` is never used"),
            ("trait T {}", "trait `T` is never used"),
            ("type A = u8;", "type alias `A` is never used"),
            ("fn r#type() {}", "function `type` is never used"),
        ] {
            assert_eq!(said(Lint::DeadCode, text), [message], "{text}");
        }
        // What an `allow` says of a field, a variant or a parameter, or of another lint, leaves the item as dead as it is.
        for text in [
            "struct S { #[allow(dead_code)] a: Option<Box<S>> }",
            "enum E { #[allow(dead_code)] A(Box<E>) }",
            "fn f(#[allow(unused)] a: u8) { f(a) }",
            "struct S; impl S { #[allow(unused_variables)] fn new() -> S { S } }",
            "struct S; impl S { #[deny(dead_code)] fn new() -> S { S } }",
            "struct S; impl S { /* allow(dead_code) */ fn new() -> S { S } }",
        ] {
            assert_eq!(said(Lint::DeadCode, text).len(), 1, "{text}");
        }
        // A macro has the name.
        assert_eq!(said(Lint::DeadCode, "fn f() {} pub fn g() { println!(\"{}\", f!()); }").len(), 1);
        assert_eq!(said(Lint::UnusedMacros, "macro_rules! m { () => { m!() }; }"), ["unused macro definition: `m`"]);
    }

    #[test]
    fn an_item_that_something_may_ask_for_is_no_finding() {
        for text in [
            "pub fn f() {}",
            "pub(crate) fn f() {}",
            "fn main() {}",
            "fn _f() {}",
            "#[unsafe(no_mangle)] extern \"C\" fn f() {}",
            "#[test] fn f() {}",
            "#[other::entry] fn f() {}",
            "#[derive(other::Register)] struct S;",
            "struct S; #[other::methods] impl S {}",
            "struct S; impl S { #[unsafe(no_mangle)] extern \"C\" fn f() {} }",
            "#[allow(unused)] fn f() {}",
            "const N: usize = 1; pub struct A<const K: usize>; pub fn f(_: A<N>) {}",
            "#[derive(Default)] pub struct S { #[serde(default = \"port\")] pub a: u8 } fn port() -> u8 { 1 }",
            "fn f<T>() {} pub fn g() { println!(\"{:?}\", f::<u8>()); }",
            "macro_rules! m { () => { f :: <u8>() }; } fn f<T>() {} pub fn g() { m!() }",
            "trait T { fn a(&self) {} } impl T for u8 {} pub fn f() { 1u8.a() }",
            "fn f() {} other::call!(f);",
            "fn f() {} include!(\"a.rs\");",
            "macro_rules! m { () => { f() }; } fn f() {} pub fn g() { m!() }",
            "const N: usize = 2; pub fn f(a: f64) -> String { format!(\"{:.N$}\", a) }",
            "struct S; impl S { #[allow(dead_code)] fn new() -> S { S } }",
            "struct S; impl S { #[allow(unused)] fn new() -> S { S } }",
            "struct S; impl S { #[allow(warnings)] fn new() -> S { S } }",
            "struct S; impl S { #[expect(dead_code)] fn new() -> S { S } }",
            "struct S; impl S { #![allow(dead_code)] fn new() -> S { S } }",
            "struct S; impl S { #[cfg_attr(all(), allow(dead_code))] fn new() -> S { S } }",
            "struct S; #[allow(dead_code)] impl S { fn new() -> S { S } }",
            "struct S; #[allow(dead_code)] impl Default for S { fn default() -> S { S } }",
            "enum E { A } impl E { #[allow(dead_code)] fn n() -> E { E::A } }",
            "trait T { #[allow(dead_code)] fn a(&self); }",
            "fn f() { #[allow(dead_code)] fn g() { f() } }",
            "fn f() { other::same! { #[allow(dead_code)] fn g() { f() } } }",
        ] {
            assert_eq!(said(Lint::DeadCode, text), [""; 0], "{text}");
        }
        for text in [
            "#[macro_export] macro_rules! m { () => {}; }",
            "macro_rules! m { () => {}; } mod a { mod b { m!(); } }",
            "macro_rules! m { () => {}; } other::call!(m!());",
            "#[other::attribute] macro_rules! m { () => {}; }",
        ] {
            assert_eq!(said(Lint::UnusedMacros, text), [""; 0], "{text}");
        }
    }

    #[test]
    fn another_file_may_name_an_item_or_call_a_macro() {
        let of = |lint: Lint, lib: &str, a: &str| found(&[("src/lib.rs", lib), ("src/a.rs", a)], lint).len();
        for a in ["pub fn g() { super::f(); }", "use super::*; pub fn g() { f(); }", "use crate::f; pub fn g() { f(); }"] {
            assert_eq!(of(Lint::DeadCode, "mod a;\nfn f() {}\n", a), 0, "{a}");
        }
        for a in ["", "pub fn f() {}", "use super::*; fn f() {} pub fn g() { f(); }", "// super::f()"] {
            assert_eq!(of(Lint::DeadCode, "mod a;\nfn f() {}\n", a), 1, "{a}");
        }
        let lib = "macro_rules! m { () => {}; }\nmod a;\n";
        for a in ["m!();", "mod b { m! {} }", "pub fn f() { other::call!(m!()) }"] {
            assert_eq!(of(Lint::UnusedMacros, lib, a), 0, "{a}");
        }
        for a in ["", "// m!()", "pub fn m() {}", "pub fn f() { let m = 1; }"] {
            assert_eq!(of(Lint::UnusedMacros, lib, a), 1, "{a}");
        }
        // One that a module has for the crate.
        let lib = "#[macro_use]\nmod a;\npub fn f() { m!(); }\n";
        assert_eq!(of(Lint::UnusedMacros, lib, "macro_rules! m { () => {}; }\nmacro_rules! n { () => {}; }\n"), 1);
        // A macro of another file writes the name where it is called.
        let lib = "#[macro_use]\nmod a;\nfn f() {}\npub fn g() { m!(); }\n";
        assert_eq!(of(Lint::DeadCode, lib, "macro_rules! m { () => { f() }; }\n"), 0);
        assert_eq!(of(Lint::DeadCode, lib, "macro_rules! m { () => { h() }; }\n"), 1);
        let lib = "#[macro_use]\nmod a;\nconst DIGITS: usize = 2;\npub fn g() -> String { m!(1.0) }\n";
        assert_eq!(of(Lint::DeadCode, lib, "macro_rules! m { ($x:expr) => { format!(\"{:.DIGITS$}\", $x) }; }\n"), 0);
        assert_eq!(of(Lint::DeadCode, lib, "macro_rules! m { ($x:expr) => { format!(\"{:0DIGITS$}\", $x) }; }\n"), 0);
    }

    #[test]
    fn what_only_tests_ask_for_is_dead_without_them() {
        let text =
            "fn a() {}\n#[cfg(test)]\nfn b() {}\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn t() { super::a(); super::b(); }\n}\n";
        assert_eq!(said(Lint::DeadCode, text), ["function `a` is never used"]);
    }

    /// Whether the tokens of `text` leave open that its word `x` is in tests alone.
    fn is_covered(text: &str) -> bool {
        let at = words(text, |word| word == "x").next().expect("a place").0;
        Covered::new(text, ra_ap_syntax::Edition::LATEST).has(at)
    }

    #[test]
    fn the_tokens_say_what_no_attribute_with_test_is_on() {
        for open in [
            "#[cfg(test)] mod t; use a::x;",
            "#[cfg(all(test, unix))]\nmod t;\n// test\nfn f() { a::x() }",
            "#[cfg(test)] mod t { fn f() {} } fn f() { a::x() }",
            "#[test] fn t() -> [u8; 2] { [0; 2] } fn f() { a::x() }",
            "fn f() { #[cfg(test)] g(); a::x() }",
            "fn f() { #[cfg(test)] if g() { h(); } a::x() }",
            "struct S { #[cfg(test)] a: u8 } fn f() { a::x() }",
            "mod t { #![cfg(test)] } fn f() { a::x() }",
            "#[derive(Debug)] struct S(a::x);",
        ] {
            assert!(!is_covered(open), "{open}");
        }
        for covered in [
            "#[cfg(test)] use a::x;",
            "#[cfg(test)] #[allow(b)] pub(crate) use a::{b, x};",
            "#[test] fn t(a: [u8; 2]) { a::x() }",
            "#[cfg(test)] mod t { mod u { fn f() {} fn g() { a::x() } } }",
            "#![cfg(test)] fn f() {} fn g() { a::x() }",
            "mod t { #![cfg(test)] fn f() {} fn g() { a::x() } }",
            "fn f() { #[cfg(test)] if g() { h(); } else { a::x() } }",
            "fn f() { match g() { #[cfg(test)] A { a } if a => a::x(), _ => {} } }",
            "#[cfg(test)] impl B<{ 2 }> for C { fn f() { a::x() } }",
            "#[cfg(test)] fn t() where B<{ 2 }>: C { a::x() }",
            "#[cfg_attr(b, cfg(test))] fn t() { a::x() }",
            "// a::x",
            "/* a::x */",
            "fn f() { g(\"a::x\") }",
            "#[b(a::x)] fn f() {}",
            // What isn't read to its end.
            "fn f() { a::x(",
            "} fn f() { a::x() }",
            "#[b fn f() { a::x() }",
            "fn f() { a::x(); \"",
        ] {
            assert!(is_covered(covered), "{covered}");
        }
    }

    /// On the code of nagz itself: what the tokens say is in every build is no test's by the parse either.
    #[test]
    fn the_tokens_never_say_more_than_the_parse() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let (mut open, mut all) = (0, 0);
        for name in ["unused_imports.rs", "outline.rs", "tree.rs", "nesting.rs", "cache.rs", "lints.rs", "modtree.rs"] {
            let text = std::fs::read_to_string(dir.join(name)).expect(name);
            let covered = Covered::new(&text, ra_ap_syntax::Edition::LATEST);
            let tree = crate::nesting::tree_in(&text, 2024).expect(name);
            let code = Code::new(&text, ra_ap_syntax::AstNode::syntax(&tree).clone(), &crate::cfg::MaybeSet::default());
            let tokens = code.tree.descendants_with_tokens().filter_map(ra_ap_syntax::NodeOrToken::into_token);
            for token in tokens.filter(|token| token.kind() == ra_ap_syntax::SyntaxKind::IDENT) {
                all += 1;
                if !covered.has(usize::from(token.text_range().start())) {
                    open += 1;
                    assert!(!code.is_for_tests(&token.parent().expect("a node")), "{name}: {:?}", token.text_range());
                }
            }
        }
        assert!(open * 3 > all, "{open} of {all}");
    }

    /// The order in which the files are asked, and what their texts say before a parse, change no answer.
    #[test]
    fn a_name_after_the_word_test_counts_in_the_builds_that_have_it() {
        let of = |b: &str| {
            let lib = "mod a;\nmod b;\nmod c { pub fn name() {} }\n";
            found(&[("src/lib.rs", lib), ("src/a.rs", "pub use crate::c::name;\n"), ("src/b.rs", b)], Lint::UnusedImports).len()
        };
        for used in [
            "#[cfg(test)]\nmod t {}\npub fn f() { crate::a::name() }",
            "// A test.\nuse crate::a::name;\npub fn f() { name() }",
            "pub fn f() { #[cfg(test)] { g() } crate::a::name() }",
        ] {
            assert_eq!(of(used), 0, "{used}");
        }
        for unused in [
            "",
            "#[cfg(test)]\nmod t { fn f() { crate::a::name() } }",
            "#[cfg(test)]\nuse crate::a::name;\n#[test]\nfn t() { name() }",
            "// The test of `crate::a::name`.\n",
            "#[cfg(test)]\nmod t {}\n/* crate::a::name */\npub fn f() { g(\"crate::a::name\") }",
        ] {
            assert_eq!(of(unused), 1, "{unused}");
        }
    }

    #[test]
    fn a_file_of_tests_uses_what_it_calls() {
        let lib = "#[cfg(test)]\nmod a;\n#[cfg(test)]\nfn f() {}\n";
        let dead = |a: &str| found(&[("src/lib.rs", lib), ("src/a.rs", a)], Lint::DeadCode).len();
        for a in [
            "#[test]\nfn t() { super::f(); }",
            "#[test]\nfn t() { assert_eq!(super::f(), ()); }",
            "use super::*;\n#[test]\nfn t() { f(); }",
            "use super::*;\n#[test]\nfn t() { assert_eq!(f(), ()); }",
            "mod b { use super::super::*;\n#[test]\nfn t() { f(); } }",
        ] {
            assert_eq!(dead(a), 0, "{a}");
        }
        // It has its own, or a method, a field, a word or a module of that name.
        for a in [
            "use super::*;\nfn f() {}\n#[test]\nfn t() { f(); }",
            "use super::*;\n#[test]\nfn t() { b.f(); }",
            "use super::*;\n#[test]\nfn t() { b\n    .f(); }",
            "use super::*;\n#[test]\nfn t() { b(); } // f()",
            "use super::*;\n#[test]\nfn t() { b(\"f()\"); }",
            "use super::*;\n/* as\n * f() */\n#[test]\nfn t() {}",
            "#[test]\nfn t() { b(); } // super::f()",
            "#[test]\nfn t() { b(\"super::f()\"); }",
            "#[test]\nfn t() { std::f(); }",
            "#[test]\nfn t() { super::f::g(); }",
            "#[test]\nfn t() { f(); }",
        ] {
            assert_eq!(dead(a), 1, "{a}");
        }
    }

    #[test]
    fn words_are_whole() {
        let found: Vec<_> = words("fmt a_fmt fmt1 (fmt) éfmt fmté", |word| word == "fmt").collect();
        assert_eq!(found, [(0, "fmt"), (16, "fmt")]);
    }
}
