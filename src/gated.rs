//! The lints whose finding depends on what the crate exports: `enum_variant_names`, `upper_case_acronyms`,
//! `manual_non_exhaustive` and `module_inception`, and the lints of `signatures` that clippy spares in an exported item
//! (`avoid-breaking-exported-api`), and `unused_async` on a function that another file may name as a value.
//!
//! Whether an item is exported is for [`crate::names`] to say, from every file of the crate. So a file's candidates,
//! the findings it would have if the item were not exported, are made as the file is read and kept in its outline
//! ([`Pending`], by the hash of the file's bytes). An item that no crate can export (it is not `pub`, or is in a body)
//! reports its candidates at once, like any lint of one file; a `pub` one waits for the crate's pass ([`check`]).

use crate::hidden::{Hidden, Tree};
use crate::krate::Crate;
use crate::macros::Macros;
use crate::names::{Names, Reach};
use crate::outline::{At, Attrs, Item};
use crate::syntax::uses::mentions::Scan;
use crate::texts::{Texts, Wanted};
use crate::{Config, Finding, Lint};
use ra_ap_syntax::ast::{self, HasVisibility, VisibilityKind};
use ra_ap_syntax::{AstNode, SyntaxKind, SyntaxNode, TextSize};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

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
}

impl When {
    pub(crate) fn holds(self, config: &Config) -> bool {
        match self {
            When::Always => true,
            When::Aggressive => config.items.upper_case_acronyms_aggressive,
            When::Variants(n) => u64::try_from(n).is_ok_and(|n| n >= config.items.enum_variant_name_threshold),
            When::NonExhaustive => !config.items.no_non_exhaustive,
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
    /// A function, by its name, that is a finding of its file's: it is none when a macro that the file calls may name it as a value.
    ByMacro(String),
}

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
    /// One that only its file can name, or a macro that it calls.
    ByMacro(String),
}

/// A finding that waits for the exports.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Pending {
    pub lint: Lint,
    pub at: At,
    pub message: String,
    /// The attributes from the module to the node that sets the level.
    pub attrs: Attrs,
    pub when: When,
    pub gate: Gate,
    /// Traits of the crate (by path, from the module of the item) that, when one isn't exported, keep it from being a finding.
    pub traits: Vec<Vec<String>>,
    /// Parameters that the finding leaves out because a trait that bounds them isn't exported, each with its traits: for each,
    /// one of them has to be one of the crate's that isn't exported.
    pub hides: Vec<Vec<Vec<String>>>,
    /// An enum and one of its variants, which no code of the crate builds, if the finding is to be one.
    pub unbuilt: Option<(String, String)>,
    /// Reported when the item isn't exported (or `avoid-breaking-exported-api` is off); else when it is.
    pub spare: bool,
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
    /// An enum and one of its variants, which no code of the crate builds, if the finding is to be one.
    pub unbuilt: Option<(String, String)>,
    pub spare: bool,
}

/// The candidates of an item, by lint.
pub(crate) fn candidates(item: &SyntaxNode) -> Vec<Candidate> {
    let mut out = Vec::new();
    crate::item_names::candidates(item, &mut out);
    crate::signatures::candidates(item, &mut out);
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

/// The kinds of node that [`direct`] is for.
pub(crate) fn wants(kind: SyntaxKind) -> bool {
    kind == SyntaxKind::MODULE || is_exported_kind(kind)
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
pub(crate) fn direct(item: &SyntaxNode, config: &Config, sink: &mut dyn FnMut(Lint, &SyntaxNode, TextSize, String)) {
    crate::item_names::inception_in_a_body(item, config, sink);
    if !is_exported_kind(item.kind()) {
        return;
    }
    let exportable = may_export(item);
    for c in candidates(item) {
        // A method is exported through its `impl`'s type, which only the crate knows, when it is `pub`.
        let waits = match &c.via {
            Via::Item => exportable,
            Via::Method(_) => exportable_method(&c.node),
            Via::Unnamed(_) | Via::ByMacro(_) => true,
            Via::Never | Via::Entry(_) => false,
        };
        if !waits && c.traits.is_empty() && c.hides.is_empty() && c.spare && !matches!(c.via, Via::Entry(_)) && c.when.holds(config) {
            sink(c.lint, &c.node, c.start, c.message);
        }
    }
}

/// Is a method `pub`, in an `impl` that is in modules alone?
pub(crate) fn exportable_method(method: &SyntaxNode) -> bool {
    method.parent().and_then(|list| list.parent()).is_some_and(|imp| imp.kind() == SyntaxKind::IMPL && in_modules(&imp))
        && may_export_member(method)
}

fn may_export_member(method: &SyntaxNode) -> bool {
    ast::AnyHasVisibility::cast(method.clone()).is_some_and(|v| matches!(v.visibility().map(|v| v.kind()), Some(VisibilityKind::Pub)))
}

/// The findings that files have by themselves and that a macro may take back, by their file, line and column: whether every crate
/// that asked says so.
pub(crate) type ByMacro = std::collections::BTreeMap<(PathBuf, u32, u32), bool>;

/// What the macros that `krate` may call say of `wanted`; `tests` says whether code that only tests have counts.
fn macros_of(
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

/// Every finding of the crate that waits for its exports, with its file.
///
/// `tree` gives the files that its macros may load, and `wanted` the names that the files of its package are searched for
/// ([`unnamed`]). They are asked only when a candidate depends on them.
pub(crate) fn check<'w>(
    krate: &Crate<'_>,
    config: &Config,
    texts: &Texts<'_>,
    tree: &Tree<'_>,
    wanted: &dyn Fn() -> &'w Wanted,
    out: &mut Vec<(PathBuf, Finding)>,
    by_macro: &mut ByMacro,
) {
    let read = &|path: &Path| texts.read(path).map(Cow::into_owned);
    let names = std::cell::OnceCell::new();
    let names = || names.get_or_init(|| Names::new(krate));
    let without_tests = std::cell::OnceCell::new();
    let without_tests = || without_tests.get_or_init(|| tree.hidden(krate, false, false)).as_ref();
    let values = std::cell::OnceCell::new();
    let values = || {
        values.get_or_init(|| crate::syntax::uses::unused_async::named_as_values(krate, tree.hidden(krate, true, false), texts, wanted()))
    };
    let macros = std::cell::OnceCell::new();
    let macros = || macros.get_or_init(|| macros_of(krate, texts, tree, true, wanted(), &|path| texts.scan(path, wanted())));
    // For the variants of the crate that nothing may build, all at once.
    let of_variants = std::cell::OnceCell::new();
    // With the files beside the crate's too, as a macro of another package may load them.
    let more_values = std::cell::OnceCell::new();
    let more_values = || {
        more_values
            .get_or_init(|| crate::syntax::uses::unused_async::named_as_values(krate, tree.hidden(krate, true, true), texts, wanted()))
    };
    for (m, module) in krate.modules.iter().enumerate() {
        for (i, item) in module.items.iter().enumerate() {
            let Item::Gated(p) = item else { continue };
            if !p.when.holds(config) {
                continue;
            }
            let levels = levels_of(krate, config, p.lint, &module.attrs, &p.attrs);
            if levels.is_empty() {
                continue;
            }
            if let Gate::ByMacro(name) = &p.gate {
                let place = (module.file.to_path_buf(), p.at.line, p.at.column);
                let taken = macros().may_use_in(module.file, name, texts)
                    || (macros().load_beside(texts) && more_values().as_ref().is_none_or(|v| v.contains(name)));
                *by_macro.entry(place).or_insert(true) &= taken;
                continue;
            }
            if let Gate::Entry(path) = &p.gate
                && !crate::main_recursion::is_the_entry(krate, names(), m, path, read)
            {
                continue;
            }
            // A name that some file may use as a value, or a crate whose files can't all be read, keeps it from being a finding.
            if let Gate::Unnamed(name) = &p.gate
                && (values().as_ref().is_none_or(|v| v.contains(name))
                    || macros().may_use(name, texts)
                    || (macros().load_beside(texts) && more_values().as_ref().is_none_or(|v| v.contains(name))))
            {
                continue;
            }
            let reach = match &p.gate {
                Gate::Item { back } => names().reach(m, i - back),
                Gate::Type(of) => names().reach_of(&names().types(m, of)),
                Gate::Never | Gate::Entry(_) | Gate::Unnamed(_) | Gate::ByMacro(_) => Reach::Private,
            };
            if let Some((enumeration, variant)) = &p.unbuilt
                && crate::item_names::is_built(krate, enumeration, variant, without_tests(), texts)
            {
                continue;
            }
            // A bound by a trait of the crate that it doesn't export keeps clippy from calling the parameter unused; one that
            // may be, or not, can't be told.
            let reach_of = |t: &Vec<String>| {
                let places = names().types(m, t);
                if places.is_empty() { Reach::Exported } else { names().reach_of(&places) }
            };
            if p.traits.iter().any(|t| reach_of(t) != Reach::Exported) {
                continue;
            }
            if !p.hides.iter().all(|traits| traits.iter().any(|t| reach_of(t) == Reach::Private)) {
                continue;
            }
            let skip = match (&p.gate, reach) {
                (Gate::Entry(_), _) => false,
                (_, Reach::Unknown) => true,
                (_, Reach::Exported) => p.spare && config.items.avoid_breaking_exported_api,
                (_, Reach::Private) => !p.spare,
            };
            if skip {
                continue;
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
            let At { line, column } = p.at;
            out.extend(
                levels
                    .into_iter()
                    .map(|level| (module.file.to_path_buf(), Finding { lint: p.lint, level, line, column, message: p.message.clone() })),
            );
        }
    }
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
            Gate::Unnamed(name) | Gate::ByMacro(name) if !levels_of(krate, config, p.lint, &m.attrs, &p.attrs).is_empty() => {
                Some(name.clone())
            }
            _ => None,
        },
        _ => None,
    });
    names.collect()
}

/// The levels a lint is reported at for a node with the attributes `own` in a module with `module`'s, in the builds of the crate
/// that have it.
pub(crate) fn levels_of(krate: &Crate<'_>, config: &Config, lint: Lint, module: &Attrs, own: &Attrs) -> BTreeSet<crate::Level> {
    let only_tests = module.test || own.test;
    let cfgs = module.cfg.iter().chain(&own.cfg).map(String::as_str);
    let having = crate::builds::Having::of(krate.builds, only_tests, cfgs, &config.features);
    let levels: Vec<&str> = module.levels.iter().chain(&own.levels).map(String::as_str).collect();
    config.levels_at(lint, having.count(having.any()), &levels)
}
