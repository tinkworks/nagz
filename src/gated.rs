//! The lints whose finding depends on what the crate exports: `enum_variant_names`, `upper_case_acronyms`,
//! `manual_non_exhaustive` and `module_inception`, and the lints of `signatures` that clippy spares in an exported item
//! (`avoid-breaking-exported-api`), `unused_async` on a function that another file may name as a value, and `unused_self`. A finding of
//! `single_element_loop` waits for what the macros in the loop write.
//!
//! Whether an item is exported is for [`crate::names`] to say, from every file of the crate. So a file's candidates,
//! the findings it would have if the item were not exported, are made as the file is read and kept in its outline
//! ([`Pending`], by the hash of the file's bytes). An item that no crate can export (it is not `pub`, or is in a body)
//! reports its candidates at once, like any lint of one file; a `pub` one waits for the crate's pass ([`check`]).

use crate::hidden::{Hidden, Tree};
use crate::krate::{Crate, Module};
use crate::macros::Macros;
use crate::names::{Names, Place, Reach};
use crate::outline::{At, Attrs, Item, Use};
use crate::private_items::{self, Placed};
use crate::syntax::arguments::OwnMacros;
use crate::syntax::exported_docs;
use crate::syntax::impls::{Renamed, Told, Types, Written, names_of, raw};
use crate::syntax::may_panic;
use crate::syntax::scan::wanted as is_wanted;
use crate::syntax::uses::mentions::Scan;
use crate::syntax::uses::unused_async::Values;
use crate::texts::{Texts, Wanted};
use crate::trail::Trail;
use crate::{Config, Finding, Lint, Suggestion};
use ra_ap_syntax::ast::{self, HasVisibility, VisibilityKind};
use ra_ap_syntax::{AstNode, SyntaxKind, SyntaxNode, TextSize};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

/// What besides the exports decides whether a finding is there: an option of `clippy.toml`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum When {
    Always,
    /// Only with `upper-case-acronyms-aggressive`.
    Aggressive,
    /// Only when `enum-variant-name-threshold` is at most this many variants.
    Variants(usize),
    /// Unless `msrv` is before the Rust that has what the lint suggests.
    NonExhaustive,
    /// Unless the type it is in scores more than `type-complexity-threshold`: clippy reports that and goes no further.
    ScoreAtMost(u64),
    /// Unless `msrv` is before the Rust in which `impl From<Local> for Foreign` is allowed.
    FromForForeign,
    /// Only with `avoid-breaking-exported-api`: without it the file reports it by itself.
    AvoidsBreaking,
}

impl When {
    pub(crate) fn holds(self, config: &Config) -> bool {
        match self {
            When::Always => true,
            When::Aggressive => config.items.upper_case_acronyms_aggressive,
            When::Variants(n) => u64::try_from(n).is_ok_and(|n| n >= config.items.enum_variant_name_threshold),
            When::NonExhaustive => !config.items.no_non_exhaustive,
            When::FromForForeign => !config.msrv_before(41),
            When::AvoidsBreaking => config.items.avoid_breaking_exported_api,
            When::ScoreAtMost(score) => score <= config.type_complexity_threshold,
        }
    }
}

/// Which item's exports decide.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Gate {
    /// The item that the candidates follow, `back` items earlier in the list that they are in.
    Item { back: usize },
    /// A method of an inherent `impl`: its type, by its path.
    Type(Vec<String>),
    /// Nothing exports it: it waits for the traits alone.
    Never,
    /// A call, by the path it names (from the module it is in): it waits for the crate's entry point.
    Entry(Vec<String>),
    /// A function, by its name: no code of the crate may name it as a value ([`crate::syntax::uses::unused_async`]).
    Unnamed(String),
    /// A type, by its name: no code of the crate implements the trait for it ([`crate::syntax::impls`]).
    Lacks(Implemented),
    /// A type of the module, by its name: some code of the crate implements the trait for it.
    Has(Implemented),
    /// A type that the file's own items don't give, by its path: whether the crate has a `Display` for it ([`crate::syntax::impls`]).
    Elsewhere(Elsewhere),
    /// A function, by its name, that is a finding of its file's: it is none when a macro that the file calls may name it as a value.
    ByMacro(String),
    /// A loop that calls these macros, a finding of its file's: it is none when one of them may jump ([`crate::syntax::flow`]).
    Jumps(Vec<Call>),
    /// A macro, by its name, and whether other crates may call it: what a call of the crate's writes decides ([`crate::metavars`]).
    Expands { name: String, public: bool },
    /// The item that is `back` items earlier, by where it is among the crate's modules ([`crate::private_items`]).
    Placed { back: usize, placed: Placed },
    /// A module, by its name, that a macro's call gives: a finding in a module of that name.
    InOneNamed(String),
}

/// A macro that is called.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(crate) struct Call {
    pub name: String,
    /// By its name alone, in a file that defines one of that name.
    pub own: bool,
}

/// A trait and a type of the crate that may have an `impl` of it, each by its last name. `From` is an `impl<T> From<T>`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(crate) struct Implemented {
    pub of: String,
    pub ty: String,
}

/// A type of another module, and what is asked of it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Elsewhere {
    /// From the module of the `impl`.
    pub path: Vec<String>,
    /// Whether it is a finding where the crate has a `Display` for the type, or where it has none.
    pub has: bool,
}

/// Stands in the message of a finding on a type that is [`Elsewhere`] for its path in the crate.
pub(crate) const TYPE: &str = "\u{2}";

/// How a candidate is exported.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Via {
    /// By the item that it is made from.
    Item,
    /// A method of an inherent `impl` is exported when its type is: the path of the type.
    Method(Vec<String>),
    /// By nothing: a private field, a constant of an `impl`.
    Never,
    /// A call of the crate's entry point, by its path.
    Entry(Vec<String>),
    /// A function that another file may name as a value, by its name: a finding when no file of the crate does.
    Unnamed(String),
    /// A type that another file may implement the trait for: a finding when no file of the crate does.
    Lacks(Implemented),
    /// A type that another module may implement the trait for: a finding when one does.
    Has(Implemented),
    /// A type that the file's own items don't give: a finding as its `Display` says.
    Elsewhere(Elsewhere),
    /// One that only its file can name, or a macro that it calls.
    ByMacro(String),
    /// A loop, by the macros that it calls.
    Jumps(Vec<Call>),
    /// A macro, as in [`Gate`].
    Expands { name: String, public: bool },
    /// As in [`Gate`].
    Placed(Placed),
    /// As in [`Gate`].
    InOneNamed(String),
}

/// What a type, by its path from the module of the item, is to be if a finding is to be one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Asks {
    /// None of the crate's own, but std's `Result` or an alias of it.
    Result(Vec<String>),
    /// One of the crate's own that has no lifetime among its parameters.
    NoLifetime(Vec<String>),
    /// What the prelude has by this name: nothing in the module, and no glob there, gives another.
    Prelude(String),
}

impl Asks {
    /// Is it so of the type, from the module `m`?
    fn hold(&self, names: &Names<'_, '_>, m: usize) -> bool {
        match self {
            Asks::Result(path) => names.may_be_a_result(m, path),
            Asks::NoLifetime(path) => names.lack_a_lifetime(m, path),
            Asks::Prelude(name) => names.leave_to_the_prelude(m, name),
        }
    }
}

/// Is `p`, the item `i` of the module `m`, about the function that the program starts at? Nothing calls it, so its docs need no `# Errors`:
/// but in the test build, which starts at the harness's own, it is a function like any other.
fn is_the_start(krate: &Crate<'_>, p: &Pending, (m, i): (usize, usize)) -> bool {
    // Clippy's own lint on docs leaves out a `main` of any crate's root, in each build.
    let of_docs = p.lint == Lint::MissingDocsInPrivateItems;
    let is_main = |back: usize| matches!(&krate.modules[m].items[i - back], Item::Fn { name, .. } if name == "main");
    (of_docs || (matches!(p.lint, Lint::MissingErrorsDoc | Lint::MissingPanicsDoc) && krate.entry))
        && m == 0
        && matches!(p.gate, Gate::Item { back } if is_main(back))
}

/// May `p`, the item `i` of the module `m`, be a finding in the build with `cfg(test)`, or in the one without, as `test` says?
///
/// One that no build here has (`check-cfg-off`) is under a predicate that doesn't hold, so what a `cfg_attr` gives there can't be asked of this
/// build: it counts as given.
pub(crate) fn is_for_build(krate: &Crate<'_>, p: &Pending, place: (usize, usize), config: &Config, test: bool) -> bool {
    // To clippy a proc macro exports its functions in its test build alone.
    let of_tests = krate.proc_macro && p.lint == Lint::MissingInlineInPublicItems;
    let holds = |when: &String| crate::cfg::holds_here(when, test, &config.features, config.build_target.as_deref());
    let is_here = || krate.modules[place.0].attrs.cfg.iter().chain(&p.attrs.cfg).all(|when| holds(when) != Some(false));
    (test || !of_tests)
        && ((test && krate.harness) || !is_the_start(krate, p, place))
        // Nor does it look for docs in a build of tests. A program without cargo's harness is none.
        && !(test && (krate.harness || !krate.entry) && p.lint == Lint::MissingDocsInPrivateItems)
        && (p.unless.is_empty() || (is_here() && p.unless.iter().all(|when| holds(when) == Some(false))))
}

/// A finding that waits for the exports.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Pending {
    pub lint: Lint,
    /// The file that `at` is in, where that isn't the module's: the definition of a macro that wrote it is there. The cache keeps none.
    #[serde(skip)]
    pub file: Option<Arc<Path>>,
    pub at: At,
    pub message: String,
    /// What clippy would write instead, which the text says that is gone when the exports are asked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggestion: Option<Suggestion>,
    /// The attributes from the module to the node that sets the level.
    pub attrs: Attrs,
    pub when: When,
    pub gate: Gate,
    /// Traits of the crate (by path, from the module of the item) that, when one isn't exported, keep it from being a finding.
    pub traits: Vec<Vec<String>>,
    /// Parameters that the finding leaves out because a trait that bounds them isn't exported, each with its traits: for each,
    /// one of them has to be one of the crate's that isn't exported.
    pub hides: Vec<Vec<Vec<String>>>,
    /// What a type that it names has to be, if the finding is to be one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asks: Option<Box<Asks>>,
    /// An enum and one of its variants, which no code of the crate builds, if the finding is to be one.
    pub unbuilt: Option<(String, String)>,
    /// Reported when the item isn't exported (or `avoid-breaking-exported-api` is off); else when it is.
    pub spare: bool,
    /// The predicates of the `cfg_attr`s that give what the finding says is missing: there is one only in a build where none of them holds.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unless: Vec<String>,
}

/// Is `lint` for what a crate exports, and for the rest too with `check-private-items`?
fn is_for_all(lint: Lint, config: &Config) -> bool {
    config.check_private_items && (lint == Lint::MissingPanicsDoc || exported_docs::LINTS.contains(&lint))
}

/// A finding that an item may have, before the exports are asked.
pub(crate) struct Candidate {
    pub lint: Lint,
    /// The node whose attributes, and those around it, set the level.
    pub node: SyntaxNode,
    pub start: TextSize,
    pub message: String,
    pub when: When,
    pub via: Via,
    /// Traits that may be the crate's, by path, whose exports it waits for. A candidate that has some is never reported by
    /// the file alone.
    pub traits: Vec<Vec<String>>,
    /// As in [`Pending`].
    pub hides: Vec<Vec<Vec<String>>>,
    /// As in [`Pending`].
    pub asks: Option<Box<Asks>>,
    /// An enum and one of its variants, which no code of the crate builds, if the finding is to be one.
    pub unbuilt: Option<(String, String)>,
    pub spare: bool,
}

/// The candidates of an item, by lint, but for those of its docs ([`exported_docs::candidates`]).
pub(crate) fn candidates(item: &SyntaxNode) -> Vec<Candidate> {
    let mut out = Vec::new();
    crate::item_names::candidates(item, &mut out);
    crate::signatures::candidates(item, &mut out);
    crate::syntax::impls::candidates(item, &mut out);
    crate::syntax::uses::unused_self::candidates(item, &mut out);
    out
}

/// Can some crate export the item `node`? It is `pub`, and nothing but modules is around it.
pub(crate) fn may_export(node: &SyntaxNode) -> bool {
    let public =
        ast::AnyHasVisibility::cast(node.clone()).is_some_and(|v| matches!(v.visibility().map(|v| v.kind()), Some(VisibilityKind::Pub)));
    public && in_modules(node)
}

/// Is `node` in a module, or a file, and no body or `impl` or trait?
pub(crate) fn in_modules(node: &SyntaxNode) -> bool {
    node.ancestors().skip(1).all(|a| matches!(a.kind(), SyntaxKind::SOURCE_FILE | SyntaxKind::ITEM_LIST | SyntaxKind::MODULE))
}

/// The lints that [`direct`] may find, and `impls::to_string` beside it.
pub(crate) const OF_ONE_FILE: &[Lint] = &[
    Lint::BoxCollection,
    Lint::EnumVariantNames,
    Lint::ExtraUnusedTypeParameters,
    Lint::FromOverInto,
    Lint::InherentToString,
    Lint::InherentToStringShadowDisplay,
    Lint::ManualNonExhaustive,
    Lint::MissingErrorsDoc,
    Lint::MissingPanicsDoc,
    Lint::ModuleInception,
    Lint::RcBuffer,
    Lint::RcMutex,
    Lint::TooLongFirstDocParagraph,
    Lint::UnnecessarySafetyDoc,
    Lint::UnusedSelf,
    Lint::UpperCaseAcronyms,
];

/// The kinds of node that [`direct`] is for.
pub(crate) fn wants(kind: SyntaxKind) -> bool {
    matches!(kind, SyntaxKind::MACRO_RULES | SyntaxKind::MODULE) || is_exported_kind(kind)
}

/// The kinds of item that a crate may export and a lint here is for.
fn is_exported_kind(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::ENUM
            | SyntaxKind::STRUCT
            | SyntaxKind::UNION
            | SyntaxKind::TRAIT
            | SyntaxKind::TYPE_ALIAS
            | SyntaxKind::FN
            | SyntaxKind::CONST
            | SyntaxKind::STATIC
            | SyntaxKind::IMPL
    )
}

/// Report what `item`, which is read by itself, has already, when it can't be exported: the lint of one file.
pub(crate) fn direct(item: &SyntaxNode, config: &Config, own: &OwnMacros<'_>, sink: &mut dyn FnMut(Lint, &SyntaxNode, TextSize, String)) {
    crate::item_names::inception_in_a_body(item, config, sink);
    let exportable = may_export(item);
    let mut found = if is_exported_kind(item.kind()) { candidates(item) } else { Vec::new() };
    if exported_docs::LINTS.iter().any(|&lint| is_wanted(lint)) {
        exported_docs::candidates(item, true, true, &mut found);
    }
    // What the crate exports is for its own pass, which reads the bodies again only where the lint is on.
    if config.check_private_items && is_wanted(Lint::MissingPanicsDoc) {
        may_panic::candidates(item, true, config, own, &mut found);
    }
    for c in found {
        // A method is exported through its `impl`'s type, which only the crate knows, when it is `pub`.
        let waits = match &c.via {
            Via::Item => exportable,
            Via::Method(_) => exportable_method(&c.node),
            Via::Unnamed(_)
            | Via::Lacks(_)
            | Via::Has(_)
            | Via::Elsewhere(_)
            | Via::ByMacro(_)
            | Via::Jumps(_)
            | Via::Expands { .. }
            | Via::InOneNamed(_)
            | Via::Placed(_) => true,
            Via::Never | Via::Entry(_) => false,
        };
        if crate::syntax::impls::has(c.lint) && !crate::syntax::impls::is_built(&c.node, config) {
            continue;
        }
        if !waits
            && c.traits.is_empty()
            && c.hides.is_empty()
            && (c.spare || is_for_all(c.lint, config))
            && !matches!(c.via, Via::Entry(_))
            && c.when.holds(config)
        {
            sink(c.lint, &c.node, c.start, c.message);
        }
    }
}

/// Is a method `pub`, in an `impl` that is in modules alone?
pub(crate) fn exportable_method(method: &SyntaxNode) -> bool {
    method.parent().and_then(|list| list.parent()).is_some_and(|imp| imp.kind() == SyntaxKind::IMPL && in_modules(&imp))
        && may_export_member(method)
}

pub(crate) fn may_export_member(method: &SyntaxNode) -> bool {
    ast::AnyHasVisibility::cast(method.clone()).is_some_and(|v| matches!(v.visibility().map(|v| v.kind()), Some(VisibilityKind::Pub)))
}

/// The findings that files have by themselves and that a macro may take back, by their file, line and column: whether every crate
/// that asked says so.
pub(crate) type ByMacro = BTreeMap<(PathBuf, u32, u32), bool>;

/// What the macros that `krate` may call say of `wanted`; `tests` says whether code that only tests have counts.
pub(crate) fn macros_of(
    krate: &Crate<'_>,
    texts: &Texts<'_>,
    tree: &Tree<'_>,
    tests: bool,
    wanted: &Wanted,
    scan: &dyn Fn(&Path) -> Option<Scan>,
) -> Macros {
    let hidden = tree.hidden(krate, tests, false).unwrap_or_default();
    let own: BTreeSet<&Path> = krate.modules.iter().filter(|m| tests || !m.attrs.test).map(|m| m.file).chain(hidden.files()).collect();
    let outside = tree.outside(krate);
    Macros::read(own, outside.get().map_or(&[], Vec::as_slice), wanted, texts, scan)
}

/// Whether the exports keep something from being a finding.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Spared {
    No,
    Yes,
    /// It isn't one because of an item that a macro, or a name under a `cfg`, leaves open.
    Open,
}

/// Whether the exports keep `p`, the item `i` of the module `m`, from being a finding: as far as every build says the same, or in the
/// one here that `build` says, by whether it has `cfg(test)`.
pub(crate) fn spared<'n, 'c: 'n, 'a: 'c>(
    p: &Pending,
    (m, i): (usize, usize),
    names: &impl Fn() -> &'n Names<'c, 'a>,
    config: &Config,
    build: Option<bool>,
) -> Spared {
    let open = Cell::new(false);
    let known = |when: &str, test| crate::cfg::surely_here(when, test, &config.features, config.build_target.as_deref());
    let reach = |m: usize, i: usize| {
        let reach = match build {
            None => names().reach(m, i),
            Some(test) => names().reach_in(m, i, test, &|when| known(when, test)),
        };
        open.set(open.get() || reach == Reach::Unknown);
        reach
    };
    let yes = || if open.get() { Spared::Open } else { Spared::Yes };
    // A bound by a trait of the crate that it doesn't export keeps clippy from calling the parameter unused; one that
    // may be, or not, can't be told.
    let reach_of = |t: &Vec<String>| {
        let places = names().types(m, t);
        if places.is_empty() { Reach::Exported } else { Names::reach_of(&places, reach) }
    };
    if p.traits.iter().any(|t| reach_of(t) != Reach::Exported)
        || !p.hides.iter().all(|traits| traits.iter().any(|t| reach_of(t) == Reach::Private))
    {
        return yes();
    }
    if is_for_all(p.lint, config) {
        return Spared::No;
    }
    // Clippy reports exported items too with this option off, so there is nothing to know.
    if matches!(p.gate, Gate::Entry(_)) || (p.spare && !config.items.avoid_breaking_exported_api && !private_items::LINTS.contains(&p.lint))
    {
        return Spared::No;
    }
    let reach = match &p.gate {
        Gate::Item { back } => reach(m, i - back),
        Gate::Type(of) if p.spare => {
            let in_build = build.map(|test| move |when: &str| known(when, test));
            let reach = names().reach_of_type(m, of, in_build.as_ref().map(|k| k as _), reach);
            // Another build may have another type by the name.
            open.set(open.get() || reach == Reach::Unknown);
            reach
        }
        Gate::Type(of) => Names::reach_of(&names().types(m, of), reach),
        // Nothing exports it.
        _ => Reach::Private,
    };
    match reach {
        Reach::Exported if !p.spare => Spared::No,
        Reach::Private if p.spare => Spared::No,
        _ => yes(),
    }
}

/// Every finding of the crate that waits for its exports, with its file.
///
/// `tree` gives the files that its macros may load, and `wanted` the names that the files of its package are searched for
/// ([`unnamed`]). They are asked only when a candidate depends on them. With `only`, the findings are those of its lints alone.
#[expect(clippy::too_many_arguments, reason = "what a crate's findings wait for")]
pub(crate) fn check<'w>(
    krate: &Crate<'_>,
    config: &Config,
    texts: &Texts<'_>,
    tree: &Tree<'_>,
    wanted: &dyn Fn() -> &'w Wanted,
    only: Option<&[Lint]>,
    out: &mut Vec<(PathBuf, Finding)>,
    by_macro: &mut ByMacro,
) {
    let read = &|path: &Path| texts.read(path).map(Cow::into_owned);
    let names = std::cell::OnceCell::new();
    let names = || names.get_or_init(|| Names::new(krate));
    let without_tests = std::cell::OnceCell::new();
    let without_tests = || without_tests.get_or_init(|| tree.hidden(krate, false, false)).as_ref();
    let named = |beside| crate::syntax::uses::unused_async::named_as_values(krate, tree.hidden(krate, true, beside), texts, wanted());
    let values = std::cell::OnceCell::new();
    let values = || values.get_or_init(|| named(false));
    let macros = std::cell::OnceCell::new();
    let macros = || macros.get_or_init(|| macros_of(krate, texts, tree, true, wanted(), &|path| texts.scan(path, wanted())));
    // For the variants of the crate that nothing may build, all at once.
    let of_variants = std::cell::OnceCell::new();
    // With the files beside the crate's too, as a macro of another package may load them.
    let more_values = std::cell::OnceCell::new();
    let more_values = || more_values.get_or_init(|| named(true));
    let implemented = std::cell::OnceCell::new();
    let implemented = || implemented.get_or_init(|| Implementations::of(krate, tree, texts, config.edition)).as_ref();
    let displays = std::cell::OnceCell::new();
    let displays = || displays.get_or_init(|| Displays::of_crate(krate, names, config));
    let types = Elsewheres { texts, edition: config.edition, read: RefCell::default() };
    for (m, module) in krate.modules.iter().enumerate() {
        for (i, item) in module.items.iter().enumerate() {
            let Item::Gated(p) = item else { continue };
            // Those of a macro are for `metavars::check`.
            if !p.when.holds(config) || matches!(p.gate, Gate::Expands { .. }) || only.is_some_and(|lints| !lints.contains(&p.lint)) {
                continue;
            }
            let counts = |test: bool| is_for_build(krate, p, (m, i), config, test);
            let mut levels = levels_in(krate, config, p.lint, module, &p.attrs, &counts);
            if levels.is_empty() || is_on_docs_not_shown(p, module, config) {
                continue;
            }
            if let Some(taken) = taken_back(p, module.file, texts, &macros, &more_values) {
                let place = (p.file.as_deref().unwrap_or(module.file).to_path_buf(), p.at.line, p.at.column);
                *by_macro.entry(place).or_insert(true) &= taken;
                continue;
            }
            if is_by_another_name(krate, config, (p, m), &|path| crate::main_recursion::is_the_entry(krate, names(), m, path, read)) {
                continue;
            }
            // A name that some file may use as a value, or a crate whose files can't all be read, keeps it from being a finding, in each
            // build that may have the use.
            if let Gate::Unnamed(name) = &p.gate {
                let Some(values) = values() else { continue };
                if values.has(name) {
                    levels = levels_in(krate, config, p.lint, module, &p.attrs, &|test| !values.has_in(name, test, config));
                }
                let beside = || macros().load_beside(texts) && more_values().as_ref().is_none_or(|v| v.has(name));
                if levels.is_empty() || macros().may_use(name, texts) || beside() {
                    continue;
                }
            }
            if let Gate::Lacks(what) | Gate::Has(what) = &p.gate {
                let built = [false, true].map(|test| is_built_in(&module.attrs, &p.attrs, config, test));
                let has = matches!(p.gate, Gate::Has(_));
                let asked = || if has { Some(displays().of(names, m, &what.ty, config)) } else { implemented()?.are_lacking(what, config) };
                let Some(so) = built.contains(&true).then(asked).flatten() else { continue };
                let is_one = |test| counts(test) && built[usize::from(test)] && so[usize::from(test)];
                levels = levels_in(krate, config, p.lint, module, &p.attrs, &is_one);
                if levels.is_empty() || (!has && macros().may_use(&what.of, texts)) {
                    continue;
                }
            }
            if let Gate::Elsewhere(of) = &p.gate {
                let lacks = |what: &Implemented| implemented()?.are_lacking(what, config).filter(|_| !macros().may_use(&what.of, texts));
                for (path, tests) in types_elsewhere(krate, config, &types, names(), (p, of), (m, &counts), &displays, &lacks) {
                    let levels = levels_in(krate, config, p.lint, module, &p.attrs, &|test| tests.contains(&test));
                    report(p, module, levels, &p.message.replace(TYPE, &path), out);
                }
                continue;
            }
            if let Some((enumeration, variant)) = &p.unbuilt
                && crate::item_names::is_built(krate, enumeration, variant, without_tests(), texts)
            {
                continue;
            }
            if !p.asks.as_ref().is_none_or(|asks| asks.hold(names(), m)) {
                continue;
            }
            match spared(p, (m, i), &names, config, None) {
                Spared::No => {}
                // A run that checks what no build here has, too, is for no build.
                Spared::Open if config.only_built => {
                    let is_one = |test| counts(test) && spared(p, (m, i), &names, config, Some(test)) == Spared::No;
                    levels = levels_in(krate, config, p.lint, module, &p.attrs, &is_one);
                    if levels.is_empty() {
                        continue;
                    }
                }
                Spared::Open | Spared::Yes => continue,
            }
            if let Some((enumeration, variant)) = &p.unbuilt {
                let macros = of_variants.get_or_init(|| {
                    let all = Wanted::new(unbuilt(krate));
                    macros_of(krate, texts, tree, false, &all, &|path| texts.scan_once(path, &all))
                });
                let built = |hidden: Option<&Hidden>| crate::item_names::is_built(krate, enumeration, variant, hidden, texts);
                if macros.may_use(variant, texts) || (macros.load_beside(texts) && built(tree.hidden(krate, false, true).as_ref())) {
                    continue;
                }
            }
            report(p, module, levels, &p.message, out);
        }
    }
}

/// Is `p`, of the module `m`, of a name that makes it no finding: a call of what isn't the crate's entry, or a module in one of another name?
fn is_by_another_name(krate: &Crate<'_>, config: &Config, (p, m): (&Pending, usize), is_the_entry: &dyn Fn(&[String]) -> bool) -> bool {
    match &p.gate {
        Gate::Entry(path) => !is_the_entry(path),
        Gate::InOneNamed(name) => !crate::item_names::is_a_finding_in(krate, m, name, config),
        _ => false,
    }
}

/// Is `p` about a section of docs that aren't shown? Those need none, and none is one too many.
fn is_on_docs_not_shown(p: &Pending, module: &Module<'_>, config: &Config) -> bool {
    matches!(p.lint, Lint::MissingErrorsDoc | Lint::MissingPanicsDoc | Lint::UnnecessarySafetyDoc)
        && !config.check_private_items
        && (module.attrs.hidden || p.attrs.hidden)
}

/// Whether a macro takes the finding `p`, which the file `path` has by itself, back; `None` for one that no macro does. `values` are
/// the names that some file may use as a value, those beside the crate's too.
fn taken_back<'m>(
    p: &Pending,
    path: &Path,
    texts: &Texts<'_>,
    macros: &dyn Fn() -> &'m Macros,
    values: &dyn Fn() -> &'m Option<Values>,
) -> Option<bool> {
    match &p.gate {
        Gate::ByMacro(name) => {
            let macros = macros();
            let beside = || macros.load_beside(texts) && values().as_ref().is_none_or(|v| v.has(name));
            Some(macros.may_use_in(path, name, texts) || beside())
        }
        Gate::Jumps(calls) => Some(macros().may_jump(path, calls)),
        _ => None,
    }
}

/// Put the finding `p`, of the module `module`, in `out` at each of `levels`.
fn report(p: &Pending, module: &Module<'_>, levels: BTreeSet<crate::Level>, message: &str, out: &mut Vec<(PathBuf, Finding)>) {
    let At { line, column } = p.at;
    crate::work::found(p.lint);
    out.extend(levels.into_iter().map(|level| {
        let finding = Finding { lint: p.lint, level, line, column, message: message.to_string(), suggestion: p.suggestion.clone() };
        (p.file.as_deref().unwrap_or(module.file).to_path_buf(), finding)
    }));
}

/// The builds that have the finding `p`, which is on a type that is `of`, by the path of the type that each has. `lacks` says which builds
/// have no `Display` for a type of a name.
#[expect(clippy::too_many_arguments, reason = "what a crate's findings wait for")]
fn types_elsewhere<'a, 'd>(
    krate: &Crate<'a>,
    config: &Config,
    types: &Elsewheres<'_, '_, 'a>,
    names: &Names<'_, '_>,
    (p, of): (&Pending, &Elsewhere),
    (m, counts): (usize, &dyn Fn(bool) -> bool),
    displays: &dyn Fn() -> &'d Displays,
    lacks: &dyn Fn(&Implemented) -> Option<[bool; 2]>,
) -> BTreeMap<String, Vec<bool>> {
    let module = &krate.modules[m];
    let mut said: BTreeMap<String, Vec<bool>> = BTreeMap::new();
    if !p.asks.as_ref().is_none_or(|asks| asks.hold(names, m)) {
        return said;
    }
    let has_one = |place: Place, told: &Told, test: bool| {
        // One beside the type, in the module of an `impl` that names it by itself, is a finding of the file, unless that leaves
        // what the method gives to the crate.
        let is_of_the_file = p.asks.is_none() && place.0 == m && of.path.len() == 1;
        let beside = || told.has_a_display && is_built_in(&krate.modules[place.0].attrs, &Attrs::default(), config, test);
        displays().has(place, test) || (!is_of_the_file && beside())
    };
    let lacks_one = |place: Place, told: &Told, test: bool| {
        let what = || Some(Implemented { of: "Display".to_string(), ty: name_of(krate, place)?.to_string() });
        !told.may_be_given_impls && what().and_then(|what| lacks(&what)).is_some_and(|lacks| lacks[usize::from(test)])
    };
    for test in [false, true].into_iter().filter(|&test| counts(test) && is_built_in(&module.attrs, &p.attrs, config, test)) {
        let Some(place) = names.only_type_in(m, &of.path, &|when| config.surely_here(when, test)) else { continue };
        let Some(told) = types.told(krate, place, config, test) else { continue };
        let is_one = if of.has { has_one(place, &told, test) } else { lacks_one(place, &told, test) };
        if let Some(path) = path_of(krate, place).filter(|_| is_one) {
            said.entry(path).or_default().push(test);
        }
    }
    said
}

/// The types of the crate's files, each file read when one of its types is asked about.
struct Elsewheres<'k, 't, 'f> {
    texts: &'k Texts<'t>,
    edition: u16,
    read: RefCell<HashMap<&'f Path, Option<Rc<Types>>>>,
}

impl<'f> Elsewheres<'_, '_, 'f> {
    /// What the file of the type at `place` says of it in the build that `test` says.
    fn told(&self, krate: &Crate<'f>, place: Place, config: &Config, test: bool) -> Option<Told> {
        let file = krate.modules[place.0].file;
        let read = || Some(Rc::new(Types::of(crate::nesting::tree_in(&self.texts.read(file)?, self.edition)?.syntax())));
        let types = self.read.borrow_mut().entry(file).or_insert_with(read).clone()?;
        types.told(name_of(krate, place)?, config, test)
    }
}

/// The name of the type at `place`.
fn name_of<'a>(krate: &Crate<'a>, (m, i): Place) -> Option<&'a str> {
    if let Item::Type { name, .. } = &krate.modules[m].items[i] { Some(name) } else { None }
}

/// The path in the crate of the type at `place`, as rustc writes it: `None` for one in a body.
fn path_of(krate: &Crate<'_>, place: Place) -> Option<String> {
    let mut names = vec![raw(name_of(krate, place)?)];
    let mut at = place.0;
    while let Some(above) = krate.modules[at].parent {
        if krate.modules[at].block {
            return None;
        }
        names.push(raw(krate.modules[at].name));
        at = above;
    }
    names.reverse();
    Some(names.join("::"))
}

/// Whether the build here with `cfg(test)`, or without it, as `test` says, is known to have a node with the attributes `own` in a module
/// with `module`'s.
pub(crate) fn is_built_in(module: &Attrs, own: &Attrs, config: &Config, test: bool) -> bool {
    module.cfg.iter().chain(&own.cfg).all(|when| config.built_here(when, test) == Some(true))
}

/// The types of the crate that an `impl` in a module is surely of std's `Display` for ([`Gate::Has`]), each by the module and the item that it is,
/// for the build here without `cfg(test)` and for the one with it, where they are known to have one.
struct Displays([BTreeSet<(usize, usize)>; 2]);

impl Displays {
    fn of_crate<'n, 'c: 'n, 'a: 'c>(krate: &Crate<'_>, names: impl Fn() -> &'n Names<'c, 'a>, config: &Config) -> Displays {
        let mut out = [BTreeSet::new(), BTreeSet::new()];
        for (m, module) in krate.modules.iter().enumerate() {
            for item in module.items {
                let Item::Implements { cfg, displayed, .. } = item else { continue };
                if displayed.is_empty() {
                    continue;
                }
                for (test, types) in [false, true].into_iter().zip(&mut out) {
                    if module.attrs.cfg.iter().chain(cfg).all(|when| config.built_here(when, test) == Some(true)) {
                        types.extend(names().only_type_in(m, displayed, &|when| config.surely_here(when, test)));
                    }
                }
            }
        }
        Displays(out)
    }

    /// Whether the build that `test` says is known to have one for the type at `place`.
    fn has(&self, place: Place, test: bool) -> bool {
        self.0[usize::from(test)].contains(&place)
    }

    /// Whether each build is known to have one for the type `ty` of the module `m`. Most crates have none apart from its type, and then no name
    /// is asked.
    fn of<'n, 'c: 'n, 'a: 'c>(&self, names: impl Fn() -> &'n Names<'c, 'a>, m: usize, ty: &String, config: &Config) -> [bool; 2] {
        [false, true].map(|test| {
            let types = &self.0[usize::from(test)];
            let ty = || names().only_type_in(m, std::slice::from_ref(ty), &|when| config.surely_here(when, test));
            !types.is_empty() && ty().is_some_and(|ty| types.contains(&ty))
        })
    }
}

/// The `impl`s of the traits that [`Gate::Lacks`] asks about, as far as a crate's files say.
struct Implementations<'k, 't, 'a> {
    /// Those in modules, and what the `macro_rules!` there write, each with the predicates that it is under.
    written: BTreeSet<(&'a Implemented, Vec<&'k str>)>,
    renamed: Renamed,
    /// The words of each macro call in the place of an item, in order, each of which may be a type that the macro implements it for, and the
    /// predicates that the call is under.
    words: Vec<(&'a [String], Vec<&'k str>)>,
    /// The texts of the files that a macro may load.
    beside: Vec<String>,
    /// The crate's files, each with the predicates of the modules that have it, and what each that was asked has in bodies too: `None` for
    /// one that can't be read.
    own: BTreeMap<&'a Path, BTreeSet<Vec<&'k str>>>,
    read: RefCell<HashMap<&'a Path, Option<Rc<Written>>>>,
    texts: &'k Texts<'t>,
    edition: u16,
}

impl<'k, 't, 'a> Implementations<'k, 't, 'a> {
    /// `None` when a file of the crate, which may have one, can't be read or may be anywhere.
    fn of(krate: &'k Crate<'a>, tree: &Tree<'_>, texts: &'k Texts<'t>, edition: u16) -> Option<Implementations<'k, 't, 'a>> {
        if krate.lacks_a_file(true) {
            return None;
        }
        let mut own: BTreeMap<&Path, BTreeSet<Vec<&str>>> = BTreeMap::new();
        for module in &krate.modules {
            own.entry(module.file).or_default().insert(texts_of(&module.attrs.cfg).collect());
        }
        let hidden = tree.hidden(krate, true, false)?;
        let beside: Option<Vec<_>> = hidden.files().filter(|f| !own.contains_key(f)).map(|f| texts.read(f).map(Cow::into_owned)).collect();
        let (mut written, mut words, mut renamed) = (BTreeSet::new(), Vec::new(), Renamed::new());
        // What is in a body, which an outline has only for a file that may need safety docs, is read with the files ([`Written`]): that knows
        // which of it is in a `#[test]` function.
        let is_in_a_body = |m: &Module<'_>| {
            let around = std::iter::successors(Some(m), |m| m.parent.map(|parent| &krate.modules[parent]));
            around.take_while(|a| a.file == m.file).any(|a| a.block)
        };
        for (module, item) in krate.modules.iter().flat_map(|m| m.items.iter().map(move |item| (m, item))) {
            match item {
                Item::Implements { .. } | Item::Macro { .. } if is_in_a_body(module) => {}
                Item::Implements { what, cfg, .. } => {
                    written.insert((what, texts_of(&module.attrs.cfg).chain(texts_of(cfg)).collect()));
                }
                Item::Type { name, .. } | Item::Use(Use { name: Some(name), .. }) => {
                    let last = match item {
                        Item::Type { alias, .. } => alias.last(),
                        Item::Use(u) => u.path.last(),
                        _ => None,
                    };
                    if let Some(of) = last.filter(|of| *of != name) {
                        renamed.entry(of.clone()).or_default().push(name.clone());
                    }
                }
                Item::Macro { words: more, cfg, .. } if !more.is_empty() => {
                    words.push((more.as_slice(), texts_of(&module.attrs.cfg).chain(texts_of(cfg)).collect()));
                }
                _ => {}
            }
        }
        Some(Implementations { written, renamed, words, beside: beside?, own, read: RefCell::default(), texts, edition })
    }

    /// Whether the build here without `cfg(test)`, and the one with it, are known to have no `impl` that is `what`; `None` where neither is.
    fn are_lacking(&self, what: &Implemented, config: &Config) -> Option<[bool; 2]> {
        let under = self.under(what);
        let lacks = |test| !under.iter().any(|cfgs| crate::syntax::impls::may_be_there(cfgs, test, config));
        Some([false, true].map(lacks)).filter(|lacks| lacks.contains(&true))
    }

    /// The predicates that each `impl` which may be `what` is under: a build has it only where none of them is known to be off. An empty
    /// list is one that every build may have, and then the others aren't looked for.
    fn under(&self, what: &Implemented) -> Vec<Vec<String>> {
        let names = names_of(&what.ty, &[&self.renamed]);
        let has_one = |text: &str| names.iter().any(|name| text.contains(name));
        let always = || vec![Vec::new()];
        if self.beside.iter().any(|t| has_one(t)) {
            return always();
        }
        let is_it = |w: &Implemented| w.of == what.of && names.contains(&w.ty);
        let in_modules = self.written.iter().filter(|(w, _)| is_it(w));
        let by_macros =
            self.words.iter().filter(|(words, _)| names.iter().any(|name| words.binary_search(name).is_ok())).map(|(_, cfgs)| cfgs);
        let all = in_modules.map(|(_, cfgs)| cfgs).chain(by_macros);
        let mut out: Vec<Vec<String>> = all.map(|cfgs| cfgs.iter().map(ToString::to_string).collect()).collect();
        for (file, modules) in &self.own {
            if out.iter().any(Vec::is_empty) {
                return always();
            }
            let Some(text) = self.texts.read(file) else { return always() };
            // The outlines don't have what is in bodies: a file that names the type is read for them.
            if !has_one(&text) {
                continue;
            }
            let Some(written) = self.in_file(file, &text) else { return always() };
            for cfgs in written.under(&what.of, &what.ty, &self.renamed) {
                out.extend(modules.iter().map(|module| module.iter().map(ToString::to_string).chain(cfgs.iter().cloned()).collect()));
            }
        }
        out
    }

    fn in_file(&self, file: &'a Path, text: &str) -> Option<Rc<Written>> {
        let read = || crate::nesting::tree_in(text, self.edition).map(|file| Rc::new(Written::of(file.syntax())));
        self.read.borrow_mut().entry(file).or_insert_with(read).clone()
    }
}

fn texts_of(cfgs: &Trail) -> impl Iterator<Item = &str> {
    cfgs.iter().map(String::as_str)
}

/// The variants that the candidates of `krate` ask for.
fn unbuilt(krate: &Crate<'_>) -> BTreeSet<String> {
    let items = krate.modules.iter().flat_map(|m| m.items.iter());
    let gated = items.filter_map(|item| if let Item::Gated(p) = item { p.unbuilt.as_ref() } else { None });
    gated.map(|(_, variant)| variant.clone()).collect()
}

/// The names of the functions of `krate` that are a finding when no code names them as a value. Every file of the package is
/// asked for them, so only those that some level reports are among them.
pub(crate) fn unnamed(krate: &Crate<'_>, config: &Config) -> BTreeSet<String> {
    let items = krate.modules.iter().flat_map(|m| m.items.iter().map(move |item| (m, item)));
    let names = items.filter_map(|(m, item)| match item {
        Item::Gated(p) => match &p.gate {
            Gate::Unnamed(name) | Gate::ByMacro(name) if !levels_of(krate, config, p.lint, m, &p.attrs).is_empty() => Some(name.clone()),
            // A macro of another package that names the trait may write the `impl`.
            Gate::Lacks(what) if !levels_of(krate, config, p.lint, m, &p.attrs).is_empty() => Some(what.of.clone()),
            Gate::Elsewhere(of) if !of.has && !levels_of(krate, config, p.lint, m, &p.attrs).is_empty() => Some("Display".to_string()),
            _ => None,
        },
        _ => None,
    });
    names.collect()
}

/// The levels a lint is reported at for a node with the attributes `own` in `module`, in the builds of the crate
/// that have it.
pub(crate) fn levels_of(krate: &Crate<'_>, config: &Config, lint: Lint, module: &Module<'_>, own: &Attrs) -> BTreeSet<crate::Level> {
    levels_in(krate, config, lint, module, own, &|_| true)
}

/// [`levels_of`] in the builds that `counts` says yes to, by whether they have `cfg(test)`.
pub(crate) fn levels_in(
    krate: &Crate<'_>,
    config: &Config,
    lint: Lint,
    module: &Module<'_>,
    own: &Attrs,
    counts: &dyn Fn(bool) -> bool,
) -> BTreeSet<crate::Level> {
    let mut builds = builds_of(krate, config, module, own);
    builds.retain(|&test| counts(test));
    let module = &module.attrs;
    let cfgs: Vec<&str> = module.cfg.iter().chain(&own.cfg).map(String::as_str).collect();
    let levels: Vec<&str> = module.levels.iter().chain(&own.levels).map(String::as_str).collect();
    config.levels_at(lint, &builds, &cfgs, &levels)
}

/// Whether one of `lints` is reported in `module`, by [`levels_of`]. Its builds are the same for each lint, and are worked out once.
pub(crate) fn reports_one(krate: &Crate<'_>, config: &Config, lints: &[Lint], module: &Module<'_>) -> bool {
    let builds = builds_of(krate, config, module, &Attrs::default());
    let cfgs: Vec<&str> = module.attrs.cfg.iter().map(String::as_str).collect();
    let levels: Vec<&str> = module.attrs.levels.iter().map(String::as_str).collect();
    lints.iter().any(|&lint| !config.levels_at(lint, &builds, &cfgs, &levels).is_empty())
}

/// What the answers of [`builds_of`] and [`levels_of`] for a module go by, where nothing is added to what is above it: the same for all the
/// modules with the same lists above them, and for no other ones of this crate.
pub(crate) fn above(krate: &Crate<'_>, module: &Module<'_>) -> (usize, usize, bool, Option<usize>) {
    let is_elsewhere = krate.elsewhere.contains(module.file);
    let attrs = &module.attrs;
    (attrs.cfg.address(), attrs.levels.address(), attrs.test, is_elsewhere.then_some(module.above))
}

/// The builds of the crate that have a node with the attributes `own` in `module`, each by whether it has `cfg(test)`.
pub(crate) fn builds_of(krate: &Crate<'_>, config: &Config, module: &Module<'_>, own: &Attrs) -> Vec<bool> {
    let (builds, above) = krate.may_have(module);
    let module = &module.attrs;
    let only_tests = module.test || own.test;
    let cfgs: Vec<&str> = module.cfg.iter().chain(&own.cfg).map(String::as_str).collect();
    let having = crate::builds::Having::of(krate.builds, only_tests, cfgs.iter().copied(), &config.features);
    config.not_left_out(builds, having.count(having.any()), &cfgs[above..])
}
