//! One file: parse it, run every lint that isn't allowed, drop what an attribute allows.

use crate::builds::{Having, surely_has};
#[cfg(feature = "types")]
use crate::config::DisallowedPath;
use crate::config::{Aside, Set, sets_a_level};
use crate::lints::Within;
use crate::modtree::plain::Inherited;
use crate::modtree::{View, attr_text};
use crate::preview::LintSet;
use crate::syntax::arguments::{OwnMacros, StdNames};
use crate::syntax::{test_module, walk};
use crate::targets::Builds;
use crate::trail::{NOTHING, Trail};
#[cfg(feature = "types")]
use crate::types::bodies::{Site, Verdict, named};
#[cfg(feature = "types")]
use crate::types::disallowed::last as last_of;
#[cfg(feature = "types")]
use crate::types::made::{self, Made};
#[cfg(feature = "types")]
use crate::types::spans::At;
use crate::work::metered;
use crate::{Config, Level, Lint, Suggestion, cfg, nesting, tokens, work};
#[cfg(feature = "types")]
use ra_ap_syntax::SyntaxElement;
use ra_ap_syntax::ast::{self, HasArgList, HasGenericArgs, HasName};
use ra_ap_syntax::{AstNode, Direction, NodeOrToken, SourceFile, SyntaxKind, SyntaxNode, SyntaxToken, TextSize};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::cell::{Cell, LazyCell, RefCell};
#[cfg(feature = "types")]
use std::collections::HashSet;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;
use std::sync::{LazyLock, OnceLock};

/// One thing a lint found.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    pub lint: Lint,
    pub level: Level,
    /// 1-based.
    pub line: u32,
    /// 1-based, in characters.
    pub column: u32,
    pub message: String,
    /// What clippy would write instead, for the lints of [`Lint::suggests`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggestion: Option<Suggestion>,
}

/// Lint `text`, the contents of a Rust file in `edition` 2024. Findings are in source order.
///
/// # Panics
/// As [`lint_source_with`] does.
#[must_use]
pub fn lint_source(text: &str, config: &Config) -> Vec<Finding> {
    lint_source_in(text, config, false)
}

/// [`lint_source`], where `in_test_file` says the whole file is compiled only for tests.
///
/// # Panics
/// As [`lint_source_with`] does.
#[must_use]
pub fn lint_source_in(text: &str, config: &Config, in_test_file: bool) -> Vec<Finding> {
    lint_source_with(text, config, &Inherited { test: in_test_file, test_code: in_test_file, ..Inherited::default() })
}

/// [`lint_source`] for a file that inherits `above` from the modules that declare it: their
/// `allow`s apply, and a `#[cfg(test)]` among them makes the whole file test code. The lints that need the file's
/// crate see a crate with this one file.
///
/// # Panics
/// When the code nests too deep to be checked ([`Report::too_deep`](crate::Report::too_deep)), or has modules in more ways than are followed
/// ([`Report::cut`](crate::Report::cut)): no findings would look like a clean file.
#[must_use]
pub fn lint_source_with(text: &str, config: &Config, above: &Inherited) -> Vec<Finding> {
    let above = &crate::modtree::Inherited::from(above);
    // A library's file, as far as anything says.
    let view = View {
        above: above.clone(),
        builds: Builds::Both,
        of_mod: None,
        of_crate: 0,
        private: true,
        open: true,
        hidden: false,
        mod_rs: true,
        host: false,
        unsure: false,
        elsewhere: false,
        below: BTreeMap::new(),
    };
    let crates = [Crates::new(config, vec![view], true)];
    let (found, too_deep) = nesting::watch(|| {
        let file = nesting::tree_in(text, config.edition)?;
        Some((lint_syntax(text, &file, &crates, &StdNames::default(), &[]), crate::crate_lints::lint_alone(text, &file, config, above)?))
    });
    let Some((mut out, crate_wide)) = found.filter(|_| !too_deep) else {
        panic!("the code nests too deep, or has its modules in too many ways, to be checked")
    };
    if !crate_wide.is_empty() {
        out.extend(crate_wide);
        out.sort_by_key(|f| (f.line, f.column));
    }
    crate::module_paths::settle_in_root(&mut out);
    out
}

/// The crates that have a file and have one configuration, which is their package's and not the file's.
pub(crate) struct Crates<'a> {
    pub(crate) config: &'a Config,
    /// How they have it, each way once.
    pub(crate) views: Vec<View>,
    /// Whether a crate is seen to have the file, so that `views` says which builds do. A macro may load any other.
    pub(crate) seen: bool,
    /// See [`Crates::lacks`].
    lacking: OnceLock<Vec<[bool; 2]>>,
}

impl<'a> Crates<'a> {
    pub(crate) fn new(config: &'a Config, views: Vec<View>, seen: bool) -> Crates<'a> {
        Crates { config, views, seen, lacking: OnceLock::new() }
    }

    /// The configuration for the lints on the file by itself.
    fn config_here(&self) -> Cow<'a, Config> {
        self.config.under(self.views.iter().map(|view| view.above.attrs.iter()))
    }

    /// Whether what is above the file counts: it is known how a crate has it, as `view` says, and that nothing else loads it.
    fn knows(&self, view: &View) -> bool {
        self.config.only_built && self.seen && !view.unsure && !view.elsewhere
    }

    /// For each of the views, whether what is above the file leaves it out of the build without `cfg(test)` and of the one with it. Worked out once for all findings: a file that a
    /// `cfg_if!` with many branches loads is under a long predicate.
    fn lacks(&self) -> &[[bool; 2]] {
        self.lacking.get_or_init(|| {
            let of = |view: &View| {
                let known = self.knows(view);
                [false, true].map(|test| known && self.config.leaves_out(test, view.above.attrs.iter().map(String::as_str)))
            };
            self.views.iter().map(of).collect()
        })
    }

    /// Whether no build here has the file, for a file that isn't a crate's root: nothing in it is reported.
    pub(crate) fn is_left_out(&self) -> bool {
        let is_out =
            |(view, lacks): (&View, &[bool; 2])| view.of_mod.is_some() && view.builds.all().iter().all(|&test| lacks[usize::from(test)]);
        !self.views.is_empty() && self.views.iter().zip(self.lacks()).all(is_out)
    }

    /// Whether one is seen to have the file, and to load it by a `mod`.
    fn seen_as(&self) -> (bool, bool) {
        (self.seen, self.seen && self.views.iter().any(|v| v.of_mod.is_some()))
    }
}

/// The lints that read one file and nothing else: [`lint_source_with`] without those that need its crate. `file` is
/// `text`, parsed. `macros` are the names of std's macros that the package gives to its own, and `handed` those that
/// the file's `mod`s give to macros of others. A finding is there once for
/// each level that it has in one of the `crates`, as clippy prints it.
pub(crate) fn lint_syntax(
    text: &str,
    file: &SourceFile,
    crates: &[Crates<'_>],
    macros: &StdNames,
    handed: &[crate::expansion::HandedOn],
) -> Vec<Finding> {
    let lines = LineIndex::new(text);
    let attrs = AttrsAbove::default();
    // The one that `file` was parsed in: the first crate's.
    let year = crates.first().map_or(2024, |c| c.config.edition);
    let own = OwnMacros::new(text, file.syntax(), macros, year);
    let written = LazyCell::new(|| metered("expansions", || crate::expansion::of_file(text, file.syntax(), &own, handed)));
    let mut out: Vec<Finding> = Vec::new();
    for at in 0..crates.len() {
        out.extend(lint_for(text, file, crates, at, (&lines, &attrs, &own)));
        if asks_for_expansions(crates[at].config) {
            let mut known: BTreeSet<_> = out.iter().map(|f| (f.lint, f.level, f.line, f.column)).collect();
            lint_expansions(file, crates, at, (&attrs, &own), &written, &[], &mut |lint, level, (_, start), message| {
                let (line, column) = lines.position(text, start);
                if known.insert((lint, level, line, column)) {
                    out.push(Finding { lint, level, line, column, message: message.to_string(), suggestion: None });
                }
            });
        }
    }
    // One node can have a finding after those of the nodes in it.
    out.sort_by_key(|f| (f.line, f.column));
    if crates.len() < 2 {
        return out;
    }
    // The crates of two packages may find the same.
    let mut once: Vec<Finding> = Vec::new();
    for f in out {
        let mut there = once.iter().rev().take_while(|o| (o.line, o.column) == (f.line, f.column));
        if !there.any(|o| *o == f) {
            once.push(f);
        }
    }
    once
}

/// A finding that a file has by a macro of another file of its crate ([`crate::shared_macros`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ByShared {
    /// Where it is: 0 for the file itself, or from 1 on the place of the macro among those that were given.
    pub(crate) of: usize,
    /// Its place in the macro, in bytes. The line and the column of `finding` are those in the file, when it is there.
    pub(crate) at: u32,
    pub(crate) finding: Finding,
}

/// What a file has by the macros of others.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct AllByShared {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) found: Vec<ByShared>,
    /// [`crate::outline::writes_findings_by`]: whether the lints that ask the crate may have more.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) writes: bool,
}

/// What [`lint_syntax`] finds for a file, beside `found`, in what the macros `given` write: those that other files define and that it calls. And in
/// what those of `libraries` write, by itself or in what the file's own and the `given` ones write.
pub(crate) fn lint_shared(
    text: &str,
    file: &SourceFile,
    crates: &[Crates<'_>],
    macros: &StdNames,
    (given, handed, libraries): (&[crate::expansion::Given<'_>], &[crate::expansion::HandedOn], &[crate::expansion::Given<'_>]),
    found: &[Finding],
) -> Vec<ByShared> {
    let attrs = AttrsAbove::default();
    let own = OwnMacros::new(text, file.syntax(), macros, crates.first().map_or(2024, |c| c.config.edition));
    let mut out = Vec::new();
    if !crates.iter().any(|c| asks_for_expansions(c.config)) {
        return out;
    }
    let mut written = metered("expansions", || crate::expansion::of_given(text, file.syntax(), &own, given));
    if !libraries.is_empty() {
        let all = [given, libraries].concat();
        // Some lints may be about any call, whatever it is given.
        let above = |c: &Crates<'_>| c.views.iter().flat_map(|v| v.above.attrs.iter().chain(v.below.values().flatten())).cloned().collect();
        let may = |c: &Crates<'_>| -> bool {
            let above: Vec<String> = above(c);
            OF_ANY_CALL.iter().any(|lint| c.config.may_report(*lint, above.iter()))
        };
        let wants_values = text.contains("restriction") || names_any(text, OF_ANY_CALL) || crates.iter().any(may);
        let names: Vec<&str> = crates.iter().flat_map(|c| &c.config.items.disallowed_names).map(String::as_str).collect();
        let wanted = crate::expansion::Wanted { values: wants_values, names: &names, only: None };
        let of_libraries = || crate::expansion::of_libraries(text, file.syntax(), &own, (&all, handed), wanted);
        written.extend(metered("expansions", of_libraries));
    }
    if written.is_empty() {
        return out;
    }
    let lines = LineIndex::new(text);
    let there: BTreeSet<_> = found.iter().map(|f| (f.lint, f.level, f.line, f.column)).collect();
    let mut known = BTreeSet::new();
    for at in 0..crates.len() {
        lint_expansions(file, crates, at, (&attrs, &own), &written, given, &mut |lint, level, (of, start), message| {
            let (line, column) = if of == 0 { lines.position(text, start) } else { (0, 0) };
            if (of != 0 || !there.contains(&(lint, level, line, column))) && known.insert((of, start, lint, level)) {
                let finding = Finding { lint, level, line, column, message: message.to_string(), suggestion: None };
                out.push(ByShared { of, at: start.into(), finding });
            }
        });
    }
    out
}

/// What the types say of the calls, comparisons and remainders at `sites` in one file, at the levels that the crates which have it
/// give there, and which of them for `lints` in its text have no site.
#[cfg(feature = "types")]
pub(crate) fn lint_typed(text: &str, file: &SourceFile, crates: &[Crates<'_>], lints: &[Lint], sites: &Sites<'_>) -> Typed {
    let Sites { asked, made, looked_at } = *sites;
    let lines = LineIndex::new(text);
    let attrs = AttrsAbove::default();
    let macros = LazyCell::new(|| macros_making_tests(file.syntax()));
    let mut out = Typed::default();
    let at_levels = |lint: Lint, node: &SyntaxNode, scope: &tokens::Scope, msrv: (u32, Option<u32>)| {
        let asked = crates.iter().enumerate().filter(|(_, of)| looks_at(of.config, lint, node, scope.constant, msrv));
        asked.flat_map(|(at, _)| levels(lint, node, &attrs.of(node), scope, (crates, at), &macros)).collect::<BTreeSet<Level>>()
    };
    // What each crate says of an item that `is_named` finds in its list, at its levels there.
    let of_lists = |lint: Lint, node: &SyntaxNode, scope: &tokens::Scope, is_named: &dyn Fn(&str) -> bool| {
        let said = entries_of(crates, lint, is_named).into_iter().flat_map(|(at, kind, entry)| {
            let found = levels(lint, node, &attrs.of(node), scope, (crates, at), &macros);
            found.into_iter().map(move |level| (level, crate::syntax::say_disallowed(kind, entry)))
        });
        said.collect::<BTreeSet<(Level, String)>>()
    };
    let is_listed = |lint: Lint| matches!(lint, Lint::DisallowedMacros | Lint::DisallowedMethods | Lint::DisallowedTypes);
    let mut told = BTreeSet::new();
    for site in asked {
        let Some(node) = node_at(file, site.range) else { continue };
        // What is in a macro's arguments has no node of its own: it is where the call is.
        let call = around_macros(&node);
        let in_macro = call.is_some();
        let exact = in_macro
            || site.within.is_some()
            || is_listed(site.lint)
            || matches!(site.lint, Lint::ReversedEmptyRanges | Lint::UnneededStructPattern);
        let start = if exact { site.range.start() } else { tokens::expr_start(&node) };
        let (line, column) = lines.position(text, start);
        let Some(node) = site.within.map_or(call.or(Some(node)), |within| call_or_node_at(file, within)) else { continue };
        let attrs = Rc::new(site.attrs.clone());
        let scope =
            tokens::Scope { attrs, constant: site.constant, allowing: site.allowing, of_crate: site.of_crate, ..tokens::Scope::default() };
        if is_listed(site.lint) {
            let found = of_lists(site.lint, &node, &scope, &|path| site.paths.iter().any(|p| **p == *path));
            match site.verdict {
                Verdict::Unknown if !found.is_empty() => out.unknown.push((site.lint, line)),
                Verdict::Quiet | Verdict::Unknown => {}
                Verdict::Fires(_) => {
                    // A derive may have a copy of a field's type: rustc says the same of one place once.
                    let found =
                        found.into_iter().filter(|said| told.insert((site.lint, site.range.start(), site.range.end(), said.clone())));
                    let finding = |(level, message)| Finding { lint: site.lint, level, line, column, message, suggestion: None };
                    out.findings.extend(found.map(finding));
                }
            }
            continue;
        }
        let found = at_levels(site.lint, &node, &scope, (site.since, site.until));
        match site.verdict {
            Verdict::Quiet => {}
            Verdict::Unknown if found.is_empty() => {}
            Verdict::Unknown => out.unknown.push((site.lint, line)),
            Verdict::Fires(message) => {
                let suggestion = if in_macro { None } else { typed_suggestion(site.lint, text, (&node, start), message, crates) };
                let finding =
                    |level| Finding { lint: site.lint, level, line, column, message: message.into(), suggestion: suggestion.clone() };
                out.findings.extend(found.into_iter().map(finding));
            }
        }
    }
    // What a macro makes is at the levels of its call, or of its arguments when they have all of it.
    for made in made {
        let Some(node) = call_or_node_at(file, made.call) else { continue };
        let attrs_there = Rc::new(made.attrs.clone());
        let scope = tokens::Scope { attrs: attrs_there, constant: made.constant, of_crate: made.of_crate, ..tokens::Scope::default() };
        if is_listed(made.lint) {
            let found = of_lists(made.lint, &node, &scope, &|path| made.paths.iter().any(|p| **p == *path));
            match (&made.message, made.at) {
                (Some(_), Some(at)) => out.made.extend(found.into_iter().map(|(level, message)| (at, made.lint, level, message.into()))),
                _ if found.is_empty() => {}
                _ => out.unknown.push((made.lint, lines.position(text, made.call.start()).0)),
            }
            continue;
        }
        let found = at_levels(made.lint, &node, &scope, (made.since, None));
        match (&made.message, made.at) {
            (Some(message), Some(at)) => out.made.extend(found.into_iter().map(|level| (at, made.lint, level, message.clone()))),
            _ if found.is_empty() => {}
            _ => out.unknown.push((made.lint, lines.position(text, made.call.start()).0)),
        }
    }
    let seen: BTreeSet<(Lint, TextSize)> = asked.iter().map(|s| (s.lint, s.key)).collect();
    let shapes = crate::types::shapes::shapes(file.syntax(), lints);
    for (lint, name, key) in candidates(file).filter(|(lint, ..)| lints.contains(lint)).chain(shapes) {
        if seen.contains(&(lint, key)) || looked_at.is_some_and(|l| l.contains(&key)) {
            continue;
        }
        let Some(within) = name.parent() else { continue };
        let call = around_macros(&within);
        let node = call.unwrap_or(within);
        let scope = tokens::Scope { constant: tokens::in_const_context(&node), ..tokens::Scope::default() };
        if !at_levels(lint, &node, &scope, (since(lint, &name), None)).is_empty() {
            out.unseen.push((lint, lines.position(text, name.text_range().start()).0, name));
        }
    }
    for (lint, node, name, of) in listed_names(file, crates, lints, &seen) {
        if !of_lists(lint, &node, &tokens::Scope::default(), &|path| of.iter().any(|of| last_of(path) == of)).is_empty() {
            out.unseen.push((lint, lines.position(text, name.text_range().start()).0, name));
        }
    }
    out
}

/// Whether `lint` looks at `node` in a crate with `config`: its `msrv` has to allow `since`, and not `until` if there is one, as a [`Site`] has
/// them.
#[cfg(feature = "types")]
fn looks_at(config: &Config, lint: Lint, node: &SyntaxNode, constant: bool, (since, until): (u32, Option<u32>)) -> bool {
    let has = |version: u32| crate::syntax::msrv_has(node, config, version);
    !(constant && is_allowed_in_consts(lint, config)) && has(since) && until.is_none_or(|until| !has(until))
}

/// What clippy suggests for a finding of the types that is at `node` and starts at `start`: for the one lint whose findings take the place of
/// some that the syntax tier has with a suggestion.
#[cfg(feature = "types")]
fn typed_suggestion(
    lint: Lint,
    text: &str,
    (node, start): (&SyntaxNode, TextSize),
    message: &str,
    crates: &[Crates<'_>],
) -> Option<Suggestion> {
    let config = crates.first().filter(|_| lint == Lint::MapUnwrapOr)?.config;
    let call = node.descendants().find(|n| n.kind() == SyntaxKind::METHOD_CALL_EXPR)?;
    crate::suggest::of(lint, text, (&call, start), message, config, &crate::suggest::Docs::default())
}

/// The minor version of Rust 1 without which `lint` has nothing to say of the call of `name`, or 0.
#[cfg(feature = "types")]
fn since(lint: Lint, name: &SyntaxToken) -> u32 {
    let is_default = lint == Lint::MapUnwrapOr && name.text() == "unwrap_or_default";
    if is_default { crate::types::map_unwrap_or::MAP_OR_DEFAULT } else { 0 }
}

/// The smallest node of `file` that has all of `range`.
#[cfg(feature = "types")]
fn node_at(file: &SourceFile, range: ra_ap_syntax::TextRange) -> Option<SyntaxNode> {
    match file.syntax().covering_element(range) {
        NodeOrToken::Node(node) => Some(node),
        NodeOrToken::Token(token) => token.parent(),
    }
}

/// [`node_at`], or the outermost macro call that it is in.
#[cfg(feature = "types")]
fn call_or_node_at(file: &SourceFile, range: ra_ap_syntax::TextRange) -> Option<SyntaxNode> {
    node_at(file, range).map(|node| around_macros(&node).unwrap_or(node))
}

/// What the types say of one file.
#[cfg(feature = "types")]
#[derive(Clone, Copy)]
pub(crate) struct Sites<'a> {
    pub(crate) asked: &'a [Site],
    pub(crate) made: &'a [Made],
    pub(crate) looked_at: Option<&'a HashSet<TextSize>>,
}

/// The outermost macro call that has `node` in its arguments.
#[cfg(feature = "types")]
fn around_macros(node: &SyntaxNode) -> Option<SyntaxNode> {
    node.ancestors().filter(|n| n.kind() == SyntaxKind::TOKEN_TREE).last().and_then(|tree| tree.parent())
}

/// What in `file` may be a site of a lint of the types: its lint, a token of it and its [`Site::key`]. In a macro's arguments it is
/// what looks like one; what a macro's definition or an attribute has is none.
#[cfg(feature = "types")]
fn candidates(file: &SourceFile) -> impl Iterator<Item = (Lint, SyntaxToken, TextSize)> {
    let tokens = file.syntax().descendants_with_tokens().filter_map(NodeOrToken::into_token);
    tokens.flat_map(|token| {
        let start = token.text_range().start();
        // The syntax tier has what is outside of a macro's arguments, and in std's.
        let made = if token.parent().is_some_and(|tree| is_in_others_arguments(&tree)) { made::lints_of(&token) } else { Vec::new() };
        if !made.is_empty() {
            return made.into_iter().map(|lint| (lint, token.clone(), start)).collect();
        }
        Vec::from_iter(asked_of(token, start))
    })
}

/// What clippy.toml lists for `lint`, one of the three that compare with such a list with types, and what clippy calls an entry.
#[cfg(feature = "types")]
pub(crate) fn list_of(config: &Config, lint: Lint) -> Option<(&'static str, &[DisallowedPath])> {
    match lint {
        Lint::DisallowedMacros => Some(("macro", &config.disallowed_macros)),
        Lint::DisallowedMethods => Some(("method", &config.disallowed_methods)),
        Lint::DisallowedTypes => Some(("type", &config.disallowed_types)),
        _ => None,
    }
}

/// The entry of each of `crates`, by where that is among them, for the item that `is_named` finds in its list for `lint`, and what clippy calls it.
#[cfg(feature = "types")]
fn entries_of<'a>(crates: &[Crates<'a>], lint: Lint, is_named: &dyn Fn(&str) -> bool) -> Vec<(usize, &'static str, &'a DisallowedPath)> {
    let entry = |(at, of): (usize, &Crates<'a>)| {
        let (kind, list) = list_of(of.config, lint)?;
        // Of several entries for one item, clippy keeps the last.
        Some((at, kind, list.iter().rev().find(|d| is_named(&d.path))?))
    };
    crates.iter().enumerate().filter_map(entry).collect()
}

/// The names in `file` that may be of something that one of `crates` lists for one of `lints`, each with the node that has its levels and the last names of the
/// paths that it may be of, but those `seen`.
#[cfg(feature = "types")]
fn listed_names(
    file: &SourceFile,
    crates: &[Crates<'_>],
    lints: &[Lint],
    seen: &BTreeSet<(Lint, TextSize)>,
) -> Vec<(Lint, SyntaxNode, SyntaxToken, Vec<String>)> {
    let mut out = Vec::new();
    if lints.contains(&Lint::DisallowedMethods) {
        out.extend(listed_calls(file, crates).into_iter().map(|(node, name)| {
            let of = vec![bare(&name).to_owned()];
            (Lint::DisallowedMethods, node, name, of)
        }));
    }
    if lints.contains(&Lint::DisallowedTypes) {
        out.extend(listed_types(file, crates).into_iter().map(|(node, name, of)| (Lint::DisallowedTypes, node, name, of)));
    }
    if lints.contains(&Lint::DisallowedMacros) {
        out.extend(listed_macros(file, crates).into_iter().map(|(node, name, of)| (Lint::DisallowedMacros, node, name, of)));
    }
    out.retain(|(lint, _, name, _)| !seen.contains(&(*lint, name.text_range().start())));
    out
}

/// A name without its `r#`.
#[cfg(feature = "types")]
fn bare(name: &SyntaxToken) -> &str {
    name.text().trim_start_matches("r#")
}

/// The names that a `use .. as` of `file` gives to something with one of `names`, or to another of these, each with those of `names` that it may be of. In
/// whatever scope: what a name is of where it is used, only types say.
#[cfg(feature = "types")]
pub(crate) fn renamed(file: &SourceFile, names: &HashSet<&str>) -> BTreeMap<String, BTreeSet<String>> {
    let given = |tree: ast::UseTree| {
        let to = tree.rename()?.name()?.text().trim_start_matches("r#").to_owned();
        let segment = tree.path()?.segment()?;
        // The `self` of a `{ .. }` is what is before that.
        let segment = if segment.self_token().is_some() {
            tree.syntax().ancestors().skip(1).find_map(ast::UseTree::cast)?.path()?.segment()?
        } else {
            segment
        };
        Some((segment.name_ref()?.text().trim_start_matches("r#").to_owned(), to))
    };
    let all: Vec<(String, String)> = file.syntax().descendants().filter_map(ast::UseTree::cast).filter_map(given).collect();
    let mut out: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    loop {
        let mut is_new = false;
        for (from, to) in &all {
            let mut of = out.get(from).cloned().unwrap_or_default();
            of.extend(names.contains(from.as_str()).then(|| from.clone()));
            for name in of {
                is_new |= out.entry(to.clone()).or_default().insert(name);
            }
        }
        if !is_new {
            out.retain(|_, of| !of.is_empty());
            return out;
        }
    }
}

/// The names in `file` that may be of what the `disallowed-types` of one of `crates` lists, by the last name of its path or what a `use .. as` makes of that, which
/// each has beside it: of a type or a bound, of
/// what is before the last name of a path, and of a `use` of one item. None in a macro's arguments: which are types there, only the macro knows.
#[cfg(feature = "types")]
fn listed_types(file: &SourceFile, crates: &[Crates<'_>]) -> Vec<(SyntaxNode, SyntaxToken, Vec<String>)> {
    let names: HashSet<&str> = crates.iter().flat_map(|of| &of.config.disallowed_types).map(|d| last_of(&d.path)).collect();
    let is_type = |name: &SyntaxToken| {
        let path = name.parent()?.parent().and_then(ast::PathSegment::cast)?.syntax().parent().and_then(ast::Path::cast)?;
        let whole = std::iter::successors(Some(path.clone()), ast::Path::parent_path).last()?;
        let around = whole.syntax().parent()?;
        let is_whole = whole.syntax() == path.syntax();
        Some(match around.kind() {
            SyntaxKind::PATH_TYPE => !crate::syntax::is_trait_of(&around),
            SyntaxKind::USE_TREE => is_whole && crate::types::one_item(&ast::Use::cast(around.parent()?)?).is_some(),
            SyntaxKind::PATH_EXPR
            | SyntaxKind::PATH_PAT
            | SyntaxKind::RECORD_EXPR
            | SyntaxKind::RECORD_PAT
            | SyntaxKind::TUPLE_STRUCT_PAT => !is_whole,
            _ => false,
        })
    };
    let tokens = file.syntax().descendants_with_tokens().filter_map(NodeOrToken::into_token);
    let renamed = renamed(file, &names);
    let listed = tokens.filter(|t| t.kind() == SyntaxKind::IDENT).filter_map(|name| {
        let given = renamed.get(bare(&name)).into_iter().flatten().cloned();
        let of: Vec<String> = names.get(bare(&name)).map(|name| (*name).to_owned()).into_iter().chain(given).collect();
        (!of.is_empty()).then_some((name, of))
    });
    listed.filter(|(name, _)| is_type(name).unwrap_or(false)).filter_map(|(name, of)| Some((name.parent()?, name, of))).collect()
}

/// The names in `file` of the macros that it calls that may be what the `disallowed-macros` of one of `crates` lists, as [`listed_types`] has those of types. A
/// `derive` and an attribute aren't looked for, nor is a call in an attribute, of which nothing is left.
#[cfg(feature = "types")]
fn listed_macros(file: &SourceFile, crates: &[Crates<'_>]) -> Vec<(SyntaxNode, SyntaxToken, Vec<String>)> {
    let names: HashSet<&str> = crates.iter().flat_map(|of| &of.config.disallowed_macros).map(|d| last_of(&d.path)).collect();
    let renamed = renamed(file, &names);
    let called = |call: ast::MacroCall| {
        let name = call.path()?.segment()?.name_ref()?.syntax().first_token()?;
        let given = renamed.get(bare(&name)).into_iter().flatten().cloned();
        let of: Vec<String> = names.get(bare(&name)).map(|name| (*name).to_owned()).into_iter().chain(given).collect();
        let in_attribute = || call.syntax().ancestors().any(|n| n.kind() == SyntaxKind::ATTR);
        (!of.is_empty() && !in_attribute()).then(|| (call.syntax().clone(), name, of))
    };
    file.syntax().descendants().filter_map(ast::MacroCall::cast).filter_map(called).collect()
}

/// The names in `file` that may be of a call of what the `disallowed-methods` of one of `crates` lists, by the last name of its path: of a method,
/// or the last of a path; and the node that has the levels. In a macro's arguments, only with a `.` or a `::` before it and a `(` after it. One that a pattern binds is none.
#[cfg(feature = "types")]
fn listed_calls(file: &SourceFile, crates: &[Crates<'_>]) -> Vec<(SyntaxNode, SyntaxToken)> {
    use SyntaxKind as K;
    let names: HashSet<&str> = crates.iter().flat_map(|of| &of.config.disallowed_methods).map(|d| last_of(&d.path)).collect();
    let is_listed = |token: &SyntaxToken| token.kind() == K::IDENT && names.contains(token.text().trim_start_matches("r#"));
    let is_called = |name: &SyntaxToken| {
        let parent = name.parent()?;
        if parent.kind() == K::TOKEN_TREE {
            let before = past_trivia(name.prev_sibling_or_token(), SyntaxElement::prev_sibling_or_token)?;
            let after = past_trivia(name.next_sibling_or_token(), SyntaxElement::next_sibling_or_token)?;
            let is_one = matches!(before.kind(), K::DOT | K::COLON | K::COLON2) && after.as_node().is_some_and(is_parenthesized);
            return Some(is_one && is_in_arguments(&parent));
        }
        let of = parent.parent()?;
        if ast::MethodCallExpr::can_cast(of.kind()) {
            return Some(true);
        }
        let path = ast::PathSegment::cast(of)?.syntax().parent().and_then(ast::Path::cast)?;
        let expr = path.syntax().parent().and_then(ast::PathExpr::cast)?;
        // What a value is given to is a variable.
        let is_target = expr.syntax().parent().and_then(ast::BinExpr::cast).is_some_and(|e| {
            matches!(e.op_kind(), Some(ast::BinaryOp::Assignment { .. })) && e.lhs().is_some_and(|left| left.syntax() == expr.syntax())
        });
        Some(!is_target && !is_bound(&path))
    };
    let tokens = file.syntax().descendants_with_tokens().filter_map(NodeOrToken::into_token);
    let called = tokens.filter(is_listed).filter(|name| is_called(name).unwrap_or(false));
    called.filter_map(|name| name.parent().map(|node| (around_macros(&node).unwrap_or(node), name))).collect()
}

/// What the lints that types answer look at from `token`, which is at `start`.
#[cfg(feature = "types")]
fn asked_of(token: SyntaxToken, start: TextSize) -> Option<(Lint, SyntaxToken, TextSize)> {
    match token.kind() {
        SyntaxKind::PERCENT => is_remainder(&token).then_some((Lint::ModuloOne, token, start)),
        SyntaxKind::IDENT if token.text() == "chars" => Some((compared_chars(&token)?, token, start)),
        SyntaxKind::IDENT if token.text().starts_with("unwrap_or") => Some((Lint::MapUnwrapOr, token.clone(), unwrapped_map(&token)?)),
        SyntaxKind::IDENT => {
            let (lint, end) = named_call(&token)?;
            Some((lint, token, end))
        }
        _ => None,
    }
}

/// Whether the tree of tokens `tree` is of a macro's arguments.
#[cfg(feature = "types")]
fn is_in_arguments(tree: &SyntaxNode) -> bool {
    use SyntaxKind as K;
    let above = || tree.ancestors().map(|n| n.kind());
    above().any(|k| k == K::MACRO_CALL) && !above().any(|k| matches!(k, K::MACRO_RULES | K::MACRO_DEF | K::ATTR))
}

/// Whether the tree of tokens `tree` is of the arguments of a macro that isn't one of std's.
#[cfg(feature = "types")]
fn is_in_others_arguments(tree: &SyntaxNode) -> bool {
    tree.kind() == SyntaxKind::TOKEN_TREE
        && is_in_arguments(tree)
        && tree.ancestors().filter_map(ast::MacroCall::cast).any(|call| {
            let name = call.path().and_then(|p| p.segment()).and_then(|s| s.name_ref());
            name.is_none_or(|n| !crate::printing::keeps_arguments(n.text()))
        })
}

/// The first of `e` and those after it, by `next`, that isn't a space or a comment.
#[cfg(feature = "types")]
fn past_trivia(mut e: Option<SyntaxElement>, next: fn(&SyntaxElement) -> Option<SyntaxElement>) -> Option<SyntaxElement> {
    while e.as_ref().is_some_and(|e| e.kind().is_trivia()) {
        e = e.as_ref().and_then(next);
    }
    e
}

/// The lint and the end of the call that `name` is of, if it may be of a method of [`named`], by a method or by a path.
#[cfg(feature = "types")]
fn named_call(name: &SyntaxToken) -> Option<(Lint, TextSize)> {
    use SyntaxKind as K;
    let (lint, _) = named(name.text().trim_start_matches("r#"))?;
    let parent = name.parent()?;
    let takes_one = |args: &ast::ArgList| args.args().next().is_some();
    if parent.kind() == K::TOKEN_TREE {
        if !is_in_arguments(&parent) {
            return None;
        }
        let before = past_trivia(name.prev_sibling_or_token(), SyntaxElement::prev_sibling_or_token)?;
        let after = past_trivia(name.next_sibling_or_token(), SyntaxElement::next_sibling_or_token)?;
        // `::` is two tokens there.
        if !matches!(before.kind(), K::DOT | K::COLON | K::COLON2) {
            return None;
        }
        let args = after.into_node().filter(is_parenthesized)?;
        return Some((lint, args.text_range().end()));
    }
    let of = parent.parent()?;
    if let Some(call) = ast::MethodCallExpr::cast(of.clone()) {
        let args = call.arg_list()?;
        return (args.args().count() == usize::from(name.text().contains("expect"))).then(|| (lint, call.syntax().text_range().end()));
    }
    // The last name of the path that is called.
    let path = ast::PathSegment::cast(of)?.syntax().parent()?;
    let callee = path.parent().and_then(ast::PathExpr::cast)?;
    let call = callee.syntax().ancestors().skip(1).find(|n| n.kind() != K::PAREN_EXPR).and_then(ast::CallExpr::cast)?;
    let is_callee = call.expr().is_some_and(|e| e.syntax().text_range().contains_range(callee.syntax().text_range()));
    (is_callee && call.arg_list().as_ref().is_some_and(takes_one)).then(|| (lint, call.syntax().text_range().end()))
}

/// The end of the call that `name` is of, if it is `.map(..).unwrap_or(..)` or has one of the other ends that `map_unwrap_or` looks at.
#[cfg(feature = "types")]
fn unwrapped_map(name: &SyntaxToken) -> Option<TextSize> {
    use SyntaxKind as K;
    let takes = match name.text() {
        "unwrap_or" | "unwrap_or_else" => 1,
        "unwrap_or_default" => 0,
        _ => return None,
    };
    let parent = name.parent()?;
    if parent.kind() == K::TOKEN_TREE {
        let args = past_trivia(name.next_sibling_or_token(), SyntaxElement::next_sibling_or_token)?.into_node().filter(is_parenthesized)?;
        // `. map ( .. ) .`, from its end.
        let mut last = Some(NodeOrToken::Token(name.clone()));
        let mut step = || {
            last = past_trivia(last.as_ref()?.prev_sibling_or_token(), SyntaxElement::prev_sibling_or_token);
            last.clone()
        };
        step().filter(|e| e.kind() == K::DOT)?;
        step()?.into_node().filter(is_parenthesized)?;
        step()?.into_token().filter(|t| t.text() == "map")?;
        step().filter(|e| e.kind() == K::DOT)?;
        return is_in_arguments(&parent).then(|| args.text_range().end());
    }
    let has = |call: &ast::MethodCallExpr, takes: usize| call.arg_list().is_some_and(|args| args.args().count() == takes);
    let call = ast::MethodCallExpr::cast(parent.parent()?).filter(|call| has(call, takes))?;
    let mut map = call.receiver()?;
    while let ast::Expr::ParenExpr(inner) = map {
        map = inner.expr()?;
    }
    let ast::Expr::MethodCallExpr(map) = map else { return None };
    let is_map = map.name_ref().is_some_and(|name| name.text() == "map") && has(&map, 1);
    is_map.then(|| call.syntax().text_range().end())
}

/// Whether `tree` is tokens in `( )`.
#[cfg(feature = "types")]
fn is_parenthesized(tree: &SyntaxNode) -> bool {
    tree.kind() == SyntaxKind::TOKEN_TREE && tree.first_token().is_some_and(|t| t.kind() == SyntaxKind::L_PAREN)
}

/// Whether `percent` may be the remainder of a division by 1 or -1.
#[cfg(feature = "types")]
fn is_remainder(percent: &SyntaxToken) -> bool {
    use SyntaxKind as K;
    let Some(parent) = percent.parent() else { return false };
    if parent.kind() != K::TOKEN_TREE {
        return ast::BinExpr::cast(parent).and_then(|b| b.rhs()).is_some_and(|right| may_be_one(&right));
    }
    let before = past_trivia(percent.prev_sibling_or_token(), SyntaxElement::prev_sibling_or_token);
    let after = past_trivia(percent.next_sibling_or_token(), SyntaxElement::next_sibling_or_token);
    // Not a format's `%x`, and not `%=`.
    let ends = |k: K| matches!(k, K::IDENT | K::INT_NUMBER | K::SELF_KW | K::TOKEN_TREE | K::QUESTION);
    let starts = |e: &SyntaxElement| match e {
        NodeOrToken::Node(_) => true,
        NodeOrToken::Token(t) if t.kind() == K::INT_NUMBER => is_one(t.text()),
        NodeOrToken::Token(t) => !matches!(t.kind(), K::EQ | K::FLOAT_NUMBER | K::R_PAREN | K::R_BRACK | K::R_CURLY | K::COMMA),
    };
    before.is_some_and(|e| ends(e.kind())) && after.as_ref().is_some_and(starts) && is_in_arguments(&parent)
}

#[cfg(feature = "types")]
fn is_one(digits: &str) -> bool {
    crate::syntax::int_value(digits) == Some(1)
}

/// Whether `divisor` may be a constant that is 1 or -1, by its syntax: what clippy has no value for isn't.
#[cfg(feature = "types")]
fn may_be_one(divisor: &ast::Expr) -> bool {
    match divisor {
        ast::Expr::Literal(l) => is_one(l.token().text()),
        ast::Expr::PrefixExpr(p) if p.op_kind() == Some(ast::UnaryOp::Neg) => p.expr().is_some_and(|e| may_be_one(&e)),
        ast::Expr::ParenExpr(p) => p.expr().is_some_and(|e| may_be_one(&e)),
        other => may_have_value(other),
    }
}

/// Whether clippy may have a value for `expr`, by its syntax. A name that its function binds is no constant's.
#[cfg(feature = "types")]
fn may_have_value(expr: &ast::Expr) -> bool {
    let all = |of: [Option<ast::Expr>; 2]| of.iter().all(|e| e.as_ref().is_some_and(may_have_value));
    match expr {
        ast::Expr::Literal(_) | ast::Expr::MacroExpr(_) | ast::Expr::IfExpr(_) => true,
        ast::Expr::PathExpr(p) => !p.path().is_some_and(|path| is_bound(&path)),
        ast::Expr::PrefixExpr(p) => p.expr().is_some_and(|e| may_have_value(&e)),
        ast::Expr::ParenExpr(p) => p.expr().is_some_and(|e| may_have_value(&e)),
        ast::Expr::RefExpr(r) => r.expr().is_some_and(|e| may_have_value(&e)),
        ast::Expr::FieldExpr(f) => f.expr().is_some_and(|e| may_have_value(&e)),
        ast::Expr::BinExpr(b) => all([b.lhs(), b.rhs()]),
        ast::Expr::BlockExpr(b) => b.stmt_list().is_some_and(|l| l.statements().next().is_none() && l.tail_expr().is_some()),
        ast::Expr::CallExpr(c) => {
            let is_max =
                |e: ast::Expr| matches!(e, ast::Expr::PathExpr(p) if p.syntax().last_token().is_some_and(|t| t.text() == "max_value"));
            c.expr().is_some_and(is_max)
        }
        _ => false,
    }
}

/// Whether `path` is `self`, or one name that a pattern in the function around it binds. A pattern that is a constant's name looks
/// the same, so a name without a small letter counts as none that is bound.
#[cfg(feature = "types")]
fn is_bound(path: &ast::Path) -> bool {
    let text = path.syntax().text().to_string();
    if path.qualifier().is_some() || !text.contains(char::is_lowercase) {
        return false;
    }
    let Some(function) = path.syntax().ancestors().filter_map(ast::Fn::cast).last() else { return false };
    let mut names = function.syntax().descendants().filter_map(ast::IdentPat::cast).filter_map(|p| p.name());
    text == "self" || names.any(|name| name.text() == text)
}

/// The lint of the comparison that a call of `chars` is in: `s.chars().next() == ..` or one with `last` or `next_back`, with an
/// `unwrap` after it or not.
#[cfg(feature = "types")]
fn compared_chars(name: &SyntaxToken) -> Option<Lint> {
    use SyntaxKind as K;
    let of = |method: &str| match method {
        "next" => Some(Lint::CharsNextCmp),
        "last" | "next_back" => Some(Lint::CharsLastCmp),
        _ => None,
    };
    let parent = name.parent()?;
    if parent.kind() == K::TOKEN_TREE {
        // `( ) . next ( )`, somewhere beside a `==` or a `!=`, which are two tokens there.
        let mut next = Some(NodeOrToken::Token(name.clone()));
        let mut step = || {
            next = past_trivia(next.as_ref()?.next_sibling_or_token(), SyntaxElement::next_sibling_or_token);
            next.clone()
        };
        step()?.into_node().filter(is_parenthesized)?;
        step().filter(|e| e.kind() == K::DOT)?;
        let lint = of(step()?.into_token()?.text())?;
        step()?.into_node().filter(is_parenthesized)?;
        let compares = |e: SyntaxElement| {
            matches!(e.kind(), K::EQ2 | K::NEQ)
                || (matches!(e.kind(), K::EQ | K::BANG) && e.next_sibling_or_token().is_some_and(|e| e.kind() == K::EQ))
        };
        return (parent.children_with_tokens().any(compares) && is_in_arguments(&parent)).then_some(lint);
    }
    // The expression around `e`, and `e` with its parentheses.
    let around = |e: &SyntaxNode| {
        let whole = e.ancestors().take_while(|n| *n == *e || n.kind() == K::PAREN_EXPR).last()?;
        Some((whole.parent()?, whole))
    };
    let method = |(call, receiver): (SyntaxNode, SyntaxNode)| {
        let call = ast::MethodCallExpr::cast(call)?;
        (call.receiver()?.syntax() == &receiver).then_some(call)
    };
    let end = method(around(ast::MethodCallExpr::cast(parent.parent()?)?.syntax())?)?;
    let lint = of(end.name_ref()?.text())?;
    let unwrapped = around(end.syntax()).and_then(method).filter(|call| call.name_ref().is_some_and(|n| n.text() == "unwrap"));
    let (compared, side) = around(unwrapped.as_ref().unwrap_or(&end).syntax())?;
    let compared = ast::BinExpr::cast(compared)?;
    if !matches!(compared.op_kind(), Some(ast::BinaryOp::CmpOp(ast::CmpOp::Eq { .. }))) {
        return None;
    }
    let mut other = [compared.lhs()?, compared.rhs()?].into_iter().find(|e| *e.syntax() != side)?;
    while let ast::Expr::ParenExpr(p) = &other {
        other = p.expr()?;
    }
    let may = match other {
        ast::Expr::MacroExpr(_) => true,
        ast::Expr::Literal(l) => unwrapped.is_some() && l.token().kind() == K::CHAR,
        ast::Expr::CallExpr(c) => unwrapped.is_none() && c.arg_list().is_some_and(|args| args.args().count() == 1),
        _ => false,
    };
    may.then_some(lint)
}

/// What [`lint_typed`] gives.
#[cfg(feature = "types")]
#[derive(Default)]
pub(crate) struct Typed {
    pub(crate) findings: Vec<Finding>,
    /// Those in what macros make, each with its place, which may be in another file.
    pub(crate) made: Vec<(At, Lint, Level, Cow<'static, str>)>,
    /// The sites whose receiver has no type, or whose divisor has no value, and that aren't allowed, by lint and line.
    pub(crate) unknown: Vec<(Lint, u32)>,
    /// The calls, comparisons and remainders that no site is for and that aren't allowed, by lint, line and token.
    pub(crate) unseen: Vec<(Lint, u32, SyntaxToken)>,
}

/// The kinds of node that the lints called in [`lint_for`] itself are for: the walk gives it no other.
fn wants(kind: SyntaxKind) -> bool {
    use SyntaxKind as K;
    let of_unsafe_code = matches!(kind, K::ATTR | K::BLOCK_EXPR | K::EXTERN_BLOCK | K::IMPL | K::MACRO_CALL | K::TRAIT);
    let of_types = matches!(kind, K::CLOSURE_EXPR | K::CONST | K::FN | K::LET_STMT | K::RECORD_FIELD | K::STATIC | K::TUPLE_FIELD);
    let of_unwrap_and_bytes = matches!(kind, K::ARRAY_EXPR | K::CALL_EXPR | K::METHOD_CALL_EXPR | K::REF_EXPR);
    of_unsafe_code || of_types || of_unwrap_and_bytes || matches!(kind, K::FOR_EXPR | K::IF_EXPR | K::RECORD_EXPR_FIELD | K::STMT_LIST)
}

/// What [`lint_syntax`] finds for the crates at `at` in `crates`.
fn lint_for(
    text: &str,
    file: &SourceFile,
    crates: &[Crates<'_>],
    at: usize,
    (lines, attrs, own): (&LineIndex, &AttrsAbove, &OwnMacros<'_>),
) -> Vec<Finding> {
    let config = &*crates[at].config_here();
    let mut out = Vec::new();
    let macros = LazyCell::new(|| macros_making_tests(file.syntax()));
    let (mut shadow, docs) = (crate::syntax::shadows::Shadow::default(), crate::suggest::Docs::default());
    let mut report = |lint: Lint, node: &SyntaxNode, start: TextSize, message: String, inner: &tokens::Scope| {
        crate::work::found(lint);
        if inner.constant && is_allowed_in_consts(lint, config) {
            return;
        }
        let (shadow, head) = (shadow.over(lint, node, start), attrs_above(node, start));
        let more = (shadow.is_some() || head.is_some()).then(|| tokens::Scope { shadow, head, ..inner.clone() });
        let levels = levels(lint, node, &attrs.of(node), more.as_ref().unwrap_or(inner), (crates, at), &macros);
        if levels.is_empty() {
            return;
        }
        let (line, column) = lines.position(text, start);
        let (mut suggestion, message) =
            metered("suggestions", || crate::suggest::beside(lint, text, (node, start), message, config, &docs));
        if lint == Lint::UnwrapUsed {
            // As for a lint that is looked for only where another is allowed.
            let allowed = tokens::Scope { shadow: Some(Lint::ExpectUsed), ..more.unwrap_or_else(|| inner.clone()) };
            if !self::levels(lint, node, &attrs.of(node), &allowed, (crates, at), &macros).is_empty() {
                suggestion = crate::suggest::expect_instead(&message);
            }
        }
        let finding = |level| Finding { lint, level, line, column, message: message.clone(), suggestion: suggestion.clone() };
        let found = levels.into_iter().map(finding);
        if inner.given {
            // Each build may have it by code of its own, such as two `impl`s for one type: clippy prints it once.
            let new: Vec<Finding> = found.filter(|f| !out.contains(f)).collect();
            out.extend(new);
        } else {
            out.extend(found);
        }
    };
    crate::work::metered("names_scan", || {
        // What is on a `mod` has the levels that its file sets too.
        let above = || crates[at].views.iter().flat_map(|v| v.above.attrs.iter().chain(v.below.values().flatten()));
        crate::syntax::scan::enter(file.syntax(), crates[at].seen_as(), |lint| config.may_report(lint, above()));
    });
    lint_nodes(file.syntax(), config, own, &mut report);
    if config.restriction_on_command_line {
        out.extend(restriction_group(file.syntax(), (crates, at), attrs, &macros));
    }
    out
}

/// The lints that may be about a plain name or value that a library's macro is given (`v[0]`, `a / b`), or about the value of its call. All of
/// them are off by default. Where one is on, no call is skipped by what it is given ([`crate::expansion::Wanted::values`]).
const OF_ANY_CALL: &[Lint] = &[
    Lint::AbsolutePaths,
    Lint::AllocInsteadOfCore,
    Lint::AsConversions,
    Lint::AsPtrCastMut,
    Lint::AsUnderscore,
    Lint::BigEndianBytes,
    Lint::CloneOnRefPtr,
    Lint::CollectionIsNeverRead,
    Lint::CreateDir,
    Lint::DebugAssertWithMutCall,
    Lint::DerefBySlicing,
    Lint::FiletypeIsFile,
    Lint::FloatArithmetic,
    Lint::FnToNumericCastAny,
    Lint::HostEndianBytes,
    Lint::ImplicitReturn,
    Lint::ImpreciseFlops,
    Lint::IndexingSlicing,
    Lint::IntegerDivision,
    Lint::IntegerDivisionRemainderUsed,
    Lint::IterOnEmptyCollections,
    Lint::IterOnSingleItems,
    Lint::IterOverHashType,
    Lint::IterWithDrain,
    Lint::LittleEndianBytes,
    Lint::MapWithUnusedArgumentOverRanges,
    Lint::MemForget,
    Lint::MinIdentChars,
    Lint::MissingAssertMessage,
    Lint::ModuloArithmetic,
    Lint::NonZeroSuggestions,
    Lint::QuestionMarkUsed,
    Lint::RcBuffer,
    Lint::RcMutex,
    Lint::StdInsteadOfAlloc,
    Lint::StdInsteadOfCore,
    Lint::StrToString,
    Lint::StringLitAsBytes,
    Lint::StringSlice,
    Lint::SuboptimalFlops,
    Lint::SuspiciousXorUsedAsPow,
    Lint::TryErr,
    Lint::UnusedResultOk,
    Lint::VerboseFileReads,
];

/// Whether `text` names one of `lints` as an attribute does, by its path: `fs::create_dir_all` doesn't name `clippy::create_dir`.
fn names_any(text: &str, lints: &[Lint]) -> bool {
    let in_word = |c: char| c == '_' || c.is_alphanumeric();
    let after_clippy = text.match_indices("clippy").filter(|(at, _)| !text[..*at].ends_with(in_word));
    let mut paths = after_clippy.filter_map(|(at, word)| text[at + word.len()..].trim_start().strip_prefix("::"));
    paths.any(|path| {
        let path = path.trim_start();
        let name = &path[..path.find(|c| !in_word(c)).unwrap_or(path.len())];
        lints.iter().any(|lint| lint.name().strip_prefix("clippy::") == Some(name))
    })
}

/// What takes a finding with what is around it in a macro's arguments.
type Report<'a> = dyn FnMut(Lint, &SyntaxNode, TextSize, String, &tokens::Scope) + 'a;

/// The lints that have findings in what a macro of the file writes.
static IN_EXPANSIONS: LazyLock<LintSet> = LazyLock::new(|| {
    let lints: Vec<Lint> = Lint::ALL.iter().copied().filter(|l| l.within() != Within::Nothing).collect();
    LintSet::of(&lints)
});

/// Is a lint on that has findings in what a macro writes, or by that?
fn asks_for_expansions(config: &Config) -> bool {
    config.on.meets(&IN_EXPANSIONS) || config.on.has(Lint::ArbitrarySourceItemOrdering)
}

/// What takes a finding with the text that has it and its place there.
type Placed<'a> = dyn FnMut(Lint, Level, (crate::expansion::Source, TextSize), &str) + 'a;

/// The inline modules that `node` is in, as far as its tree goes.
fn modules_around(node: &SyntaxNode) -> impl Iterator<Item = SyntaxNode> + use<> {
    node.ancestors().skip(1).filter(|n| n.kind() == SyntaxKind::MODULE)
}

/// What comes after `node` in its list.
fn after(node: &SyntaxNode) -> impl Iterator<Item = SyntaxNode> + use<> {
    crate::work::counted(node.siblings(Direction::Next).skip(1))
}

/// Which of `written`, what the calls of the file write, has `call`.
fn what_has<'a>(call: &SyntaxNode, written: &'a [crate::expansion::Expanded]) -> Option<&'a crate::expansion::Expanded> {
    let root = call.ancestors().last();
    written.iter().find(|outer| root.as_ref() == Some(&outer.root))
}

/// The calls that `made` is in and another call writes, outermost first.
fn written_calls(made: &crate::expansion::Expanded) -> &[SyntaxNode] {
    made.calls.get(1..).unwrap_or_default()
}

/// Has a definition a part in one of the nodes that `beside` has for one of `calls`, which other calls write? `written` is what the calls of
/// the file write. One that isn't among them may be a definition's.
fn a_definition_has<'a, I: Iterator<Item = SyntaxNode>>(
    mut calls: impl Iterator<Item = &'a SyntaxNode>,
    written: &[crate::expansion::Expanded],
    beside: impl Fn(&SyntaxNode) -> I,
) -> bool {
    calls.any(|call| {
        let outer = LazyCell::new(|| what_has(call, written));
        beside(call).any(|node| outer.is_none_or(|outer| !outer.has(&node, Within::Given)))
    })
}

/// Where clippy has its finding on the test module `node` of `made`, which the file has at `start`: at the first in the file of that and the items after
/// it. A definition may put them in another order than the call gives them.
fn first_of_its_items(
    node: &SyntaxNode,
    start: TextSize,
    made: &crate::expansion::Expanded,
    written: &[crate::expansion::Expanded],
    config: &Config,
) -> TextSize {
    // rustc has an import at what it names.
    let named = |item: &SyntaxNode| ast::Use::cast(item.clone())?.use_tree();
    let starts = |item: &SyntaxNode| named(item).map_or_else(|| head_start(item), |tree| tree.syntax().text_range().start());
    let here = test_module::items_after(node, config).filter_map(|item| made.in_file(starts(&item)));
    let around = test_module::calls_in_its_module(node, written_calls(made)).filter_map(|call| Some((call, what_has(call, written)?)));
    let around = around.flat_map(|(call, outer)| after(call).filter_map(|item| outer.in_file(starts(&item))));
    here.chain(around).fold(start, TextSize::min)
}

/// Does what a definition writes around `node`, in `made` or in what the calls around that write, take the finding of `lint` away?
fn is_beside_a_definition_s(
    lint: Lint,
    node: &SyntaxNode,
    made: &crate::expansion::Expanded,
    written: &[crate::expansion::Expanded],
) -> bool {
    let is_given = |node: SyntaxNode| made.has(&node, Within::Given);
    match lint {
        // Clippy doesn't look in a module of the definition's for it.
        Lint::SingleComponentPathImports => {
            !modules_around(node).all(is_given) || a_definition_has(written_calls(made).iter(), written, modules_around)
        }
        // An item of the definition's after the test module makes clippy say nothing.
        Lint::ItemsAfterTestModule => {
            !after(node).all(is_given) || a_definition_has(test_module::calls_in_its_module(node, written_calls(made)), written, after)
        }
        Lint::InfiniteLoop => made.ends_in_a_block_put_there(node),
        _ => false,
    }
}

/// Which lints that are off by default the crates `here` may report in `file`, as [`lint_for`] asks: what its macros write has the levels of their calls.
fn demand_of(file: &SourceFile, here: &Crates<'_>, config: &Config) -> crate::syntax::scan::Demand {
    let above = || here.views.iter().flat_map(|v| v.above.attrs.iter().chain(v.below.values().flatten()));
    crate::syntax::scan::Demand::in_file(file.syntax(), |lint| config.may_report(lint, above()))
}

/// Has the file `root` a function of this name?
fn has_a_function(root: &SyntaxNode, name: &str) -> bool {
    let mut functions = walk::nodes(root, |kind| kind == SyntaxKind::FN).filter_map(ast::Fn::cast);
    functions.any(|f| f.name().is_some_and(|n| n.text() == name))
}

/// Is what the function `node` returns named by a path of more than one name (`std::io::Result<()>`)? What the file calls `Result` says nothing of it.
fn returns_a_path_with_a_qualifier(node: &SyntaxNode) -> bool {
    let mut ty = ast::Fn::cast(node.clone()).and_then(|f| f.ret_type()).and_then(|r| r.ty());
    while let Some(ast::Type::ParenType(inner)) = ty {
        ty = inner.ty();
    }
    matches!(ty, Some(ast::Type::PathType(of)) if of.path().is_some_and(|p| p.qualifier().is_some()))
}

/// Give `found` what the lints find in `written`, the code that macros write in `file`, for the crates at `at` in `crates`: each with its
/// place in the text that has it. One that two calls give is there twice.
fn lint_expansions(
    file: &SourceFile,
    crates: &[Crates<'_>],
    at: usize,
    (attrs, own): (&AttrsAbove, &OwnMacros<'_>),
    written: &[crate::expansion::Expanded],
    given: &[crate::expansion::Given<'_>],
    found: &mut Placed<'_>,
) {
    if written.is_empty() {
        return;
    }
    let config = &crates[at].config_here().only(&IN_EXPANSIONS);
    let macros = LazyCell::new(|| macros_making_tests(file.syntax()));
    // What a macro writes doesn't show that a type of the file has a method of this name.
    let has_expect = LazyCell::new(|| has_a_function(file.syntax(), "expect"));
    // Kept here, as `single_option_map` asks for the names of the expansion each time.
    let declares = LazyCell::new(|| crate::syntax::declared_in(file.syntax()));
    let has_another_result = LazyCell::new(|| crate::syntax::has_another_result(file.syntax()));
    let has_a_glob = LazyCell::new(|| crate::syntax::provided_methods::has_a_glob_import(file.syntax()));
    // The definitions of other files that have an `unsafe`, as trees. What a macro writes doesn't have the comments of its text.
    let definitions: RefCell<BTreeMap<usize, Option<SyntaxNode>>> = RefCell::default();
    let is_explained = |(of, at): (crate::expansion::Source, TextSize)| {
        let Some(of) = of.checked_sub(1) else { return crate::syntax::blocks::may_be_explained(file.syntax(), at) };
        let read = || Some(nesting::parse(given.get(of)?.text?, nesting::edition(config.edition))?.tree().syntax().clone());
        definitions
            .borrow_mut()
            .entry(of)
            .or_insert_with(read)
            .as_ref()
            .is_none_or(|root| crate::syntax::blocks::may_be_explained(root, at))
    };
    let (of_the_file, mut bodies) = (demand_of(file, &crates[at], config), crate::syntax::tails::Bodies::default());
    for made in written {
        let given = |node: &SyntaxNode| made.has(node, Within::Given);
        let own = own.within(&made.text, &made.root, &given);
        let there = if made.attrs.is_empty() { of_the_file } else { of_the_file.and(|lint| config.may_report(lint, made.attrs.iter())) };
        crate::syntax::scan::enter_with(&made.root, crates[at].seen_as(), there);
        let mut shadow = crate::syntax::shadows::Shadow::default();
        lint_nodes(&made.root, config, &own, &mut |lint, node, start, message, inner| {
            crate::work::found(lint);
            // It is asked of each finding, those that aren't kept too.
            let shadow = shadow.over(lint, node, start);
            let constant = made.constant || inner.constant || tokens::in_const_context(node);
            // Clippy says nothing of these in a constant and in a `const fn`, or something else, and the expansion doesn't show what the call is in,
            // nor what a call around that one is in.
            let is_not_for_consts = matches!(lint, Lint::CheckedConversions | Lint::EquatableIfLet | Lint::IfThenSomeElseNone);
            let is_the_file_s = || {
                // A constant that a pattern names is no variable, and what a function returns may have no name.
                let asks_what_a_name_is =
                    lint == Lint::LetUnderscoreUntyped || lint == Lint::NonSnakeCase && node.kind() == SyntaxKind::IDENT_PAT;
                lint.names_of_std().iter().any(|name| declares(name))
                    || asks_what_a_name_is
                        && crate::syntax::any_token(node, |kind, text| kind == SyntaxKind::IDENT as u16 && declares(text))
            };
            let hidden = || {
                constant && is_allowed_in_consts(lint, config)
                    || is_not_for_consts && made.calls.iter().any(crate::syntax::is_in_const)
                    || lint == Lint::ExpectUsed && *has_expect
                    || lint == Lint::MissingErrorsDoc && *has_another_result && !returns_a_path_with_a_qualifier(node)
                    || lint == Lint::ManualCStrLiterals && made.calls.iter().any(is_for_from_ptr)
                    || is_the_file_s()
                    // Of `f(($e))` the parentheses around what the call gives are nobody's in the expansion.
                    || lint == Lint::DoubleParens && !made.gives(node)
                    || lint == Lint::UnusedParens && !made.gives_parentheses(start)
                    || lint == Lint::NeedlessElse && has_comment_before_else(file, made, node)
                    // All of it is of one of them: clippy has nothing for a definition's `a + $b == ONE` and `(a[0], a[$b])`.
                    || matches!(lint, Lint::FloatCmpConst | Lint::TupleArrayConversions) && !made.has(node, Within::OneOf)
                    || lint == Lint::MissingTraitMethods
                        && crate::syntax::provided_methods::may_be_of_another_trait(node, &made.calls, &|name| declares(name), &|| *has_a_glob)
                    || is_beside_a_definition_s(lint, node, made, written)
                    // Among the tokens that a definition gives a macro of std's, the `+` may be the call's: clippy has nothing there.
                    || lint == Lint::StringAdd && node.kind() == SyntaxKind::MACRO_CALL && !given(node)
                    || crate::syntax::around_calls::hides(lint, node, start, &made.calls, config)
            };
            let whole = compared_whole(lint, node, start);
            if !made.has(whole.as_ref().unwrap_or(node), lint.within()) || hidden() {
                return;
            }
            let inside = start;
            let Some(start) = place_in(file, (made, written), node, (start, inner.end), lint, config) else { return };
            if lint == Lint::UndocumentedUnsafeBlocks && is_explained(start) {
                return;
            }
            let (within, is_in_tests) = attrs_within(node);
            let in_tests = made.in_tests || is_in_tests && !is_for_tests_by_its_own(lint, node) || is_made_a_test_by(inner, lint);
            let around = made.attrs.iter().cloned().chain(within).chain(inner.attrs.iter().cloned());
            // A build may have another file's definition without this call: only one that is sure to be in a build counts for it.
            let sure = inner.sure || start.0 != 0;
            // Which macro prints is asked of the call that does, not of the one that writes it.
            let by = (lint == Lint::UseDebug).then(|| node.clone());
            let unexpanded = unexpanded(made, node, inside);
            let (attrs_there, in_tests) = (Rc::new(around.collect()), Some(in_tests));
            let scope = tokens::Scope { attrs: attrs_there, in_tests, unexpanded, constant, sure, shadow, by, ..inner.clone() };
            let levels = levels(lint, &made.call, &attrs.of(&made.call), &scope, (crates, at), &macros);
            // There is no suggestion: the node's places are the expansion's, and an edit of a definition is one of all its calls.
            for level in levels {
                found(lint, level, start, &message);
            }
        });
        // What it gives may be the value of a body of the file.
        metered("implicit_return", || {
            crate::syntax::tails::in_a_call(made, written, config, &own, &mut bodies, &mut |node, start| {
                let lint = Lint::ImplicitReturn;
                crate::work::found(lint);
                let around = made.attrs.iter().cloned().chain(attrs_within(node).0);
                let scope = tokens::Scope { attrs: Rc::new(around.collect()), constant: made.constant, ..tokens::Scope::default() };
                for level in levels(lint, &made.call, &attrs.of(&made.call), &scope, (crates, at), &macros) {
                    found(lint, level, (0, start), crate::syntax::tails::MESSAGE);
                }
            });
        });
    }
    // What is after a call is compared with what that writes.
    metered("ordering", || {
        crate::syntax::ordering::after_calls(written, &crates[at].config_here(), own, &mut |lint, node, start, message, build| {
            crate::work::found(lint);
            let scope = crate::syntax::in_build(build);
            for level in levels(lint, node, &attrs.of(node), &scope, (crates, at), &macros) {
                found(lint, level, (0, start), &message);
            }
        });
    });
}

/// The code around `node` that a finding of `lint` at `start` is about, where that is more than `node`: what has to be of the part that [`Lint::within`] says.
pub(crate) fn compared_whole(lint: Lint, node: &SyntaxNode, start: TextSize) -> Option<SyntaxNode> {
    let around = |kind| node.ancestors().find(|n| n.kind() == kind);
    match lint {
        // The finding on a `write!(..).unwrap()` comes with the `write!` alone.
        Lint::ExplicitWrite => around(SyntaxKind::METHOD_CALL_EXPR),
        // By rustc's hygiene a definition's `x` isn't the call's: what reads one and what sets it are both of one of them.
        Lint::MixedReadWriteInExpression => crate::syntax::mixed_reads::statement(node, start),
        // Clippy has nothing on the names in a type where the call gives its name alone, or one of them, and rustc has a `$e;` in the definition.
        Lint::EnumVariantNames => around(SyntaxKind::ENUM),
        Lint::PathStatements => around(SyntaxKind::EXPR_STMT),
        Lint::StructFieldNames => around(SyntaxKind::STRUCT),
        _ => None,
    }
}

/// May the file have a comment between the block of the `if` at `node`, which a call gives, and the end of its `else`? A call that gives its tokens one by one
/// leaves the comments out of what is written.
fn has_comment_before_else(file: &SourceFile, made: &crate::expansion::Expanded, node: &SyntaxNode) -> bool {
    let between = || {
        let then = ast::IfExpr::cast(node.clone())?.then_branch()?;
        // The last byte of each, as what is after it may be of something else.
        let last = |node: &SyntaxNode| made.in_file(node.text_range().end().checked_sub(TextSize::from(1))?);
        let (from, to) = (last(then.syntax())?, last(node)?);
        (from <= to).then(|| file.syntax().text().slice(from..to))
    };
    between().is_none_or(|text| text.contains_char('/'))
}

/// [`Expanded::place`](crate::expansion::Expanded::place) in `file`, for `unused_unit` too: that starts with the space before the arrow, which an
/// expansion has in its own way, and for `useless_attribute`, which clippy has at the attribute's line. For `items_after_test_module` it is that of
/// [`first_of_its_items`], which `written`, what the file's calls write, has.
fn place_in(
    file: &SourceFile,
    (made, written): (&crate::expansion::Expanded, &[crate::expansion::Expanded]),
    node: &SyntaxNode,
    (start, end): (TextSize, Option<TextSize>),
    lint: Lint,
    config: &Config,
) -> Option<(crate::expansion::Source, TextSize)> {
    if lint == Lint::UselessAttribute {
        // Clippy stops at the first attribute that is another crate's.
        let is_known = !made.has_a_library_s() || made.has(node, Within::Given);
        return Some((0, crate::syntax::attributes::place_of_a_useless_one(file.syntax(), made, start).filter(|_| is_known)?));
    }
    let text = &made.text[usize::from(start)..];
    let space = if lint == Lint::UnusedUnit { text.len() - text.trim_start().len() } else { 0 };
    let (of, at) = made.place(node, start + TextSize::try_from(space).ok()?, end, lint)?;
    if lint == Lint::ItemsAfterTestModule && of == 0 {
        return Some((of, first_of_its_items(node, at, made, written, config)));
    }
    if space == 0 || of != 0 {
        return Some((of, at));
    }
    let before = file.syntax().token_at_offset(at).right_biased().and_then(|arrow| arrow.prev_token());
    Some((of, before.filter(|t| t.kind() == SyntaxKind::WHITESPACE).map_or(at, |t| t.text_range().start())))
}

/// Is the macro call `call` what a `CStr::from_ptr` is given? Clippy has its finding on a literal in there at that alone.
fn is_for_from_ptr(call: &SyntaxNode) -> bool {
    use SyntaxKind as K;
    let is_a_part = |n: &SyntaxNode| matches!(n.kind(), K::ARG_LIST | K::CAST_EXPR | K::MACRO_EXPR | K::METHOD_CALL_EXPR | K::PAREN_EXPR);
    let around = call.ancestors().skip(1).find(|n| !is_a_part(n)).and_then(ast::CallExpr::cast);
    let callee = around.and_then(|call| if let ast::Expr::PathExpr(callee) = call.expr()? { callee.path() } else { None });
    callee.and_then(|path| path.segment()?.name_ref()).is_some_and(|name| name.text() == "from_ptr")
}

/// The attributes on `node` and on what is around it in what a macro writes, outermost first, and whether they make it test code.
pub(crate) fn attrs_within(node: &SyntaxNode) -> (Vec<String>, bool) {
    let above = AttrsAbove::default().of(node);
    (above.attrs.clone(), above.test_code)
}

/// Run every lint of one node on those of `root`: a file, or what a macro writes.
fn lint_nodes(root: &SyntaxNode, config: &Config, own: &OwnMacros<'_>, report: &mut Report<'_>) {
    let outside = tokens::Scope::default();
    let names = tokens::Names::new(own.year);
    let of_syntax = |kind| if own.is_within() { crate::syntax::wants_in_expansions(kind, &config.on) } else { crate::syntax::wants(kind) };
    for node in walk::nodes(root, |kind| wants(kind) || of_syntax(kind)) {
        let mut at = |lint: Lint, node: &SyntaxNode, message: String| report(lint, node, head_start(node), message, &outside);
        crate::returns::in_expression(&node, &mut at);
        match node.kind() {
            SyntaxKind::MACRO_CALL => {
                if let Some(call) = ast::MacroCall::cast(node.clone()) {
                    on_macro_call(&call, own, &names, report);
                }
            }
            SyntaxKind::METHOD_CALL_EXPR | SyntaxKind::CALL_EXPR | SyntaxKind::REF_EXPR | SyntaxKind::ARRAY_EXPR => {
                metered("unwrap_and_bytes", || {
                    if let Some((lint, message)) = ast::Expr::cast(node.clone()).and_then(|e| expression(&e, None, &names)) {
                        let on_panics = matches!(lint, Lint::ExpectUsed | Lint::UnwrapUsed);
                        let scope = if on_panics { &tokens::Scope::outside(&node) } else { &outside };
                        report(lint, &node, tokens::expr_start(&node), message.into(), scope);
                    }
                });
            }
            SyntaxKind::CLOSURE_EXPR => {
                if let Some(c) = ast::ClosureExpr::cast(node.clone()) {
                    metered("type_complexity", || signature_types(c.param_list(), c.ret_type(), config, &mut at));
                }
            }
            SyntaxKind::FN => {
                if let Some(f) = ast::Fn::cast(node.clone()) {
                    metered("functions", || fn_lints(&f, config, &mut at));
                }
            }
            SyntaxKind::IF_EXPR => {
                if let Some(i) = ast::IfExpr::cast(node.clone()) {
                    metered("needless_bool", || crate::needless::needless_bool_if(&i, &mut at));
                }
            }
            SyntaxKind::STMT_LIST => {
                if let Some(list) = ast::StmtList::cast(node.clone()) {
                    metered("needless_bool", || crate::needless::needless_bool_guard(&list, &mut at));
                }
            }
            SyntaxKind::FOR_EXPR => {
                if let Some(f) = ast::ForExpr::cast(node.clone()) {
                    metered("needless_range_loop", || crate::needless::needless_range_loop(&f, own, &mut at));
                }
            }
            SyntaxKind::RECORD_EXPR_FIELD => {
                if let Some(f) = ast::RecordExprField::cast(node.clone()) {
                    metered("redundant_field_names", || redundant_field(&f, &node, &mut at));
                }
            }
            SyntaxKind::RECORD_FIELD | SyntaxKind::TUPLE_FIELD | SyntaxKind::STATIC | SyntaxKind::CONST | SyntaxKind::LET_STMT => {
                if let Some(ty) = node.children().find_map(ast::Type::cast).filter(|_| !in_trait_impl(&node) && !in_extern_block(&node)) {
                    metered("type_complexity", || complexity(&ty, false, config, &mut at));
                }
            }
            _ => {}
        }
        metered("unsafe_code", || {
            if let Some((start, message)) = unsafe_code(&node, own) {
                report(Lint::UnsafeCode, &node, start, message, &outside);
            }
        });
        metered("std_macro_arguments", || crate::syntax::lint(&node, config, own, report));
    }
}

/// `restriction` on the command line is a finding of each crate, which clippy gives no place but the first of its root.
fn restriction_group(
    root: &SyntaxNode,
    (crates, at): (&[Crates<'_>], usize),
    attrs: &AttrsAbove,
    macros: &LazyCell<HashMap<String, bool>, impl FnOnce() -> HashMap<String, bool>>,
) -> Vec<Finding> {
    let roots: Vec<Crates<'_>> =
        crates.iter().map(|c| Crates::new(c.config, c.views.iter().filter(|v| v.of_mod.is_none()).cloned().collect(), c.seen)).collect();
    let first = tokens::Scope { head: attrs_above(root, TextSize::from(0)), ..tokens::Scope::default() };
    let lint = Lint::BlanketClippyRestrictionLints;
    let suggestion = crate::suggest::always_of(lint);
    let message = "`clippy::restriction` is not meant to be enabled as a group";
    let finding = |level| Finding { lint, level, line: 1, column: 1, message: message.into(), suggestion: suggestion.clone() };
    levels(lint, root, &attrs.of(root), &first, (&roots, at), macros).into_iter().map(finding).collect()
}

/// What the lints on a call of one of std's macros say of `call`, and those that read the tokens of its arguments.
fn on_macro_call(
    call: &ast::MacroCall,
    own: &OwnMacros<'_>,
    names: &tokens::Names,
    report: &mut dyn FnMut(Lint, &SyntaxNode, TextSize, String, &tokens::Scope),
) {
    metered("std_macros", || {
        let std = std_call(call, own, names);
        let std = std.or_else(|| metered("renamed_std_macros", || own.alias(call).and_then(std_named)));
        if let Some((lint, message)) = std {
            let scope = if lint == Lint::Panic { &tokens::Scope::outside(call.syntax()) } else { &tokens::Scope::default() };
            report(lint, call.syntax(), head_start(call.syntax()), message.into(), scope);
        }
    });
    metered("macro_arguments", || {
        let found = tokens::macro_arguments(call, names).into_iter();
        for found in found.filter(|f| !is_own_macro(f, own)) {
            report(found.lint, call.syntax(), found.start, found.message.into(), &found.scope);
        }
    });
}

/// What `unwrap_used`, `expect_used` or `byte_char_slices` says of `e` itself. `call` is the macro call that `e` is an argument of,
/// when it is in a tree of its own; `names` are the file's.
pub(crate) fn expression(e: &ast::Expr, call: Option<&SyntaxNode>, names: &tokens::Names) -> Option<(Lint, &'static str)> {
    match e {
        ast::Expr::MethodCallExpr(method) => {
            let (lint, message) = tokens::unwrap_message(method.name_ref()?.text())?;
            let found = match lint {
                Lint::ExpectUsed => crate::syntax::scan::wanted(lint) && crate::syntax::panics::expects(method, call),
                _ => method.arg_list().is_some_and(|a| a.args().next().is_none()),
            };
            found.then_some((lint, message))
        }
        ast::Expr::CallExpr(function_call) => tokens::unwrap_by_path(function_call, call, names),
        _ => tokens::is_byte_char_slice(e).then_some((Lint::ByteCharSlices, tokens::BYTE_CHARS)),
    }
}

/// Is `lint` silent where a constant is computed, which fails the build and not the program?
fn is_allowed_in_consts(lint: Lint, config: &Config) -> bool {
    match lint {
        Lint::ExpectUsed => config.allow_expect_in_consts,
        // Whatever the options say.
        Lint::ManualMap | Lint::ManualRangeContains | Lint::Panic => true,
        Lint::OutOfBoundsIndexing => config.suppress_restriction_lint_in_const,
        Lint::UnwrapUsed => config.allow_unwrap_in_consts,
        _ => false,
    }
}

/// Is `found` in a macro's arguments a call of a macro that isn't std's, by what names the file gives?
fn is_own_macro(found: &tokens::Found, own: &OwnMacros<'_>) -> bool {
    let name = match found.lint {
        Lint::DbgMacro => "dbg",
        Lint::Panic => "panic",
        Lint::Todo => "todo",
        Lint::Unimplemented => "unimplemented",
        Lint::Unreachable => "unreachable",
        _ => return false,
    };
    own.defines_at(name, found.start)
}

type Sink<'a> = dyn FnMut(Lint, &SyntaxNode, String) + 'a;

/// What `dbg_macro`, `todo` or one of the lints on a panic says of `call` itself.
pub(crate) fn std_macro(call: &ast::MacroCall) -> Option<(Lint, &'static str)> {
    let path = call.path()?;
    std_named(path.segment()?.name_ref()?.text()).filter(|_| is_std_path(&path))
}

/// [`std_macro`] of a `call` that isn't of a macro of the file's own, also where a `use` in sight gives one of std's crates the name
/// it is called by: `use std as s; s::println!()`.
fn std_call(call: &ast::MacroCall, own: &OwnMacros<'_>, names: &tokens::Names) -> Option<(Lint, &'static str)> {
    let path = call.path()?;
    let found = std_named(path.segment()?.name_ref()?.text())?;
    let is_std = if is_std_path(&path) {
        !own.defines(call)
    } else {
        metered("renamed_std_macros", || path.qualifier().is_some_and(|krate| names.is_std_renamed(&krate)))
    };
    is_std.then_some(found)
}

/// Can a macro called by `path` be std's? `dbg!` and `std::dbg!` are; `my::dbg!` isn't.
pub(crate) fn is_std_path(path: &ast::Path) -> bool {
    path.qualifier().is_none_or(|q| matches!(q.to_string().as_str(), "std" | "core" | "::std" | "::core"))
}

/// What `dbg_macro`, `todo`, a lint on a panic or a print lint says of a call of std's macro `name`.
fn std_named(name: &str) -> Option<(Lint, &'static str)> {
    match name {
        "dbg" => Some((Lint::DbgMacro, tokens::DBG)),
        "todo" => Some((Lint::Todo, tokens::TODO)),
        "panic" => Some((Lint::Panic, tokens::PANIC)),
        "unimplemented" => Some((Lint::Unimplemented, tokens::UNIMPLEMENTED)),
        "unreachable" => Some((Lint::Unreachable, tokens::UNREACHABLE)),
        name => crate::printing::of(name),
    }
}

/// What rustc's lint against unsafe code says of `node` itself, and where. Functions are in [`fn_lints`].
fn unsafe_code(node: &SyntaxNode, own: &OwnMacros<'_>) -> Option<(TextSize, String)> {
    let message = match node.kind() {
        SyntaxKind::ATTR => {
            let (name, start) = unsafe_attribute(&ast::Attr::cast(node.clone())?)?;
            return Some((start, format!("usage of the unsafe `{name}` attribute")));
        }
        SyntaxKind::BLOCK_EXPR => ast::BlockExpr::cast(node.clone())?.unsafe_token().map(|_| "usage of an `unsafe` block"),
        SyntaxKind::EXTERN_BLOCK => ast::ExternBlock::cast(node.clone())?.unsafe_token().map(|_| "usage of an `unsafe extern` block"),
        SyntaxKind::IMPL => ast::Impl::cast(node.clone())?.unsafe_token().map(|_| "implementation of an `unsafe` trait"),
        SyntaxKind::MACRO_CALL => {
            let call = ast::MacroCall::cast(node.clone())?;
            (is_global_asm(&call) && !own.defines(&call)).then_some("usage of `core::arch::global_asm`")
        }
        SyntaxKind::TRAIT => ast::Trait::cast(node.clone())?.unsafe_token().map(|_| "declaration of an `unsafe` trait"),
        _ => None,
    };
    message.map(|m| (head_start(node), m.into()))
}

/// `global_asm!`, by itself or from std.
fn is_global_asm(call: &ast::MacroCall) -> bool {
    let Some(path) = call.path() else { return false };
    let of = path.qualifier().map(|q| q.to_string());
    let of_std = of.as_deref().is_none_or(|q| matches!(q.trim_start_matches("::"), "arch" | "core::arch" | "std::arch"));
    of_std && path.segment().and_then(|s| s.name_ref()).is_some_and(|n| n.text() == "global_asm")
}

/// The name of an attribute that rustc calls unsafe, and where rustc points. Every `unsafe(..)` is one, or the code
/// doesn't compile; before edition 2024 three of them may stand without it. One in a `cfg_attr` may not apply.
fn unsafe_attribute(attr: &ast::Attr) -> Option<(String, TextSize)> {
    let text = attr_text(attr);
    let marked = text.strip_prefix("unsafe(");
    let name = marked.unwrap_or(&text).split(['=', '(', ')']).next()?;
    if marked.is_none() && !matches!(name, "export_name" | "link_section" | "no_mangle") {
        return None;
    }
    let mut tokens = attr.syntax().descendants_with_tokens().filter_map(NodeOrToken::into_token);
    tokens.find(|t| t.kind() == SyntaxKind::L_BRACK)?;
    let start = tokens.find(|t| !t.kind().is_trivia())?.text_range().start();
    Some((name.to_string(), start))
}

fn fn_lints(f: &ast::Fn, config: &Config, at: &mut Sink<'_>) {
    let node = f.syntax();
    if in_extern_block(node) {
        return;
    }
    if f.unsafe_token().is_some() {
        let message = match (node.parent().map(|p| p.kind()), f.body()) {
            (Some(SyntaxKind::ASSOC_ITEM_LIST), None) => "declaration of an `unsafe` method",
            (Some(SyntaxKind::ASSOC_ITEM_LIST), Some(_)) => "implementation of an `unsafe` method",
            _ => "declaration of an `unsafe` function",
        };
        at(Lint::UnsafeCode, node, message.into());
    }
    // The trait's signature forces an impl's: clippy reads neither its length nor its types.
    let in_trait_impl = in_trait_impl(node);
    if let Some(params) = f.param_list() {
        let count = params.params().count() + usize::from(params.self_param().is_some());
        if count > config.too_many_arguments_threshold && !in_trait_impl && f.abi().is_none() {
            let message = format!("this function has too many arguments ({count}/{})", config.too_many_arguments_threshold);
            let anchor = f.name().map_or_else(|| node.clone(), |n| n.syntax().clone());
            at(Lint::TooManyArguments, &anchor, message);
        }
    }
    if !in_trait_impl {
        // An `async fn`'s type is one the compiler wrote (`impl Future<Output = ..>`), which clippy leaves alone.
        let written = f.ret_type().filter(|_| f.async_token().is_none());
        metered("type_complexity", || signature_types(f.param_list(), written, config, at));
    }
    metered("needless_return", || {
        if let Some(body) = f.body() {
            crate::returns::in_function(&body, at);
        }
    });
}

fn redundant_field(f: &ast::RecordExprField, node: &SyntaxNode, at: &mut Sink<'_>) {
    // `a: a` has a colon; the shorthand `a` is a field with no `name_ref` of its own.
    let (Some(name), Some(ast::Expr::PathExpr(value))) = (f.name_ref(), f.expr()) else { return };
    let Some(path) = value.path() else { return };
    let plain = path.qualifier().is_none()
        // `a: a::<u8>` is more than its name.
        && path.segment().filter(|s| s.generic_arg_list().is_none()).and_then(|s| s.name_ref()).is_some_and(|n| n.text() == name.text());
    let has_colon = f.colon_token().is_some();
    if plain && has_colon {
        at(Lint::RedundantFieldNames, node, format!("redundant field names in struct initialization: `{name}`"));
    }
}

/// `type_complexity` on the types a function or a closure writes.
fn signature_types(params: Option<ast::ParamList>, ret: Option<ast::RetType>, config: &Config, at: &mut Sink<'_>) {
    let receiver = params.as_ref().and_then(ast::ParamList::self_param).and_then(|p| p.ty());
    for ty in receiver.into_iter().chain(params.iter().flat_map(ast::ParamList::params).filter_map(|p| p.ty())) {
        complexity(&ty, true, config, at);
    }
    if let Some(ty) = ret.and_then(|r| r.ty()) {
        complexity(&ty, false, config, at);
    }
}

/// clippy's `type_complexity`: a score that grows with the type's size and, for each level of
/// nesting, with the names in it. Types in a signature, a field, a `let`, a `static` or a `const`.
fn complexity(ty: &ast::Type, parameter: bool, config: &Config, at: &mut Sink<'_>) {
    if crate::complexity::score(ty, parameter) > config.type_complexity_threshold {
        at(Lint::TypeComplexity, ty.syntax(), "very complex type used. Consider factoring parts into `type` definitions".into());
    }
}

/// Is `node` an item of an `impl Trait for T`?
pub(crate) fn in_trait_impl(node: &SyntaxNode) -> bool {
    node.parent().and_then(|list| list.parent()).and_then(ast::Impl::cast).is_some_and(|i| i.trait_().is_some())
}

/// Is `node` an item of an `extern` block, which declares and doesn't define?
pub(crate) fn in_extern_block(node: &SyntaxNode) -> bool {
    node.parent().is_some_and(|p| p.kind() == SyntaxKind::EXTERN_ITEM_LIST)
}

/// May one of the attributes `attrs` be a macro that makes a `#[test]` of what is under them? `test` says that only a test build has that.
fn may_be_rewritten_as_a_test<'a>(mut attrs: impl Iterator<Item = &'a str>, test: bool) -> bool {
    test && attrs.any(|a| !is_builtin(a))
}

/// May a macro make a `#[test]` of what is at `inner` in the arguments of `node`? One of the file's shows what it
/// does, and `test`, which says that only a test build has the file, decides for the others. What a macro writes shows what it makes a test of, but for
/// the arguments of a call in there that isn't expanded.
fn may_be_made_a_test(node: &SyntaxNode, inner: &tokens::Scope, test: bool, macros: &HashMap<String, bool>) -> bool {
    let makes_one = |name: &String| macros.get(name).copied().unwrap_or(test);
    inner.unexpanded.iter().any(makes_one) || inner.in_tests.is_none() && item_macro(node).is_some_and(|name| makes_one(&name))
}

/// [`tokens::Scope::unexpanded`] of what is at `start` in `call`, which `made` has where items are: that one's macro, if it isn't expanded, and those of
/// the calls in its arguments.
fn unexpanded(made: &crate::expansion::Expanded, call: &SyntaxNode, start: TextSize) -> Vec<String> {
    let Some(name) = item_macro(call) else { return Vec::new() };
    // The arguments of a call among tokens: `name ! ( .. )`.
    let named = |tree: SyntaxNode| {
        let mut before = std::iter::successors(tree.prev_sibling_or_token(), ra_ap_syntax::SyntaxElement::prev_sibling_or_token);
        let mut next = || before.find(|e| !e.kind().is_trivia());
        next().filter(|e| e.kind() == SyntaxKind::BANG)?;
        next()?.into_token().filter(|t| t.kind() == SyntaxKind::IDENT).map(|t| t.text().to_string())
    };
    let at = call.token_at_offset(start).right_biased();
    let trees = at.into_iter().flat_map(|t| t.parent_ancestors()).take_while(|n| n != call);
    let within = trees.filter(|n| n.kind() == SyntaxKind::TOKEN_TREE).filter_map(named);
    within.chain((!made.expands(call)).then_some(name)).collect()
}

/// The lints that clippy runs on a file as it is written, before a `cfg` takes anything out of it.
const BEFORE_CFG: &[Lint] = &[
    Lint::DeprecatedCfgAttr,
    Lint::DeprecatedClippyCfgAttr,
    Lint::NonMinimalCfg,
    Lint::NonstandardMacroBraces,
    Lint::UnnecessaryClippyCfg,
];

/// The lints that find nothing in test code, whatever the options say: clippy asks `is_in_test` for them.
const NEVER_IN_TESTS: &[Lint] =
    &[Lint::DisallowedNames, Lint::ExplicitWrite, Lint::ImplTraitInParams, Lint::MissingAssertMessage, Lint::TrailingEmptyArray];

/// Those of [`NEVER_IN_TESTS`] that are on an item: clippy asks what is around it, and its own `#[cfg(test)]` doesn't count.
const ITEMS_NOT_IN_TESTS: &[Lint] = &[Lint::ImplTraitInParams, Lint::TrailingEmptyArray];

/// Is a `lint` at `node` one of those, where nothing but the item's own `#[cfg(test)]` makes it test code? The item is in a macro's call there, if
/// `node` is one, and what that is in is around it.
fn is_for_tests_by_its_own(lint: Lint, node: &SyntaxNode) -> bool {
    ITEMS_NOT_IN_TESTS.contains(&lint) && node.kind() != SyntaxKind::MACRO_CALL && is_for_tests_by_itself(node)
}

/// [`tokens::Scope::in_tests`] of a `lint` at `node` in the arguments of one of std's macros, by what is on it and around it there: known
/// for those of [`ITEMS_NOT_IN_TESTS`] alone.
pub(crate) fn in_tests_within(lint: Lint, node: &SyntaxNode) -> Option<bool> {
    ITEMS_NOT_IN_TESTS.contains(&lint).then(|| attrs_within(node).1 && !is_for_tests_by_its_own(lint, node))
}

/// Is what is at `inner` in a macro's arguments test code by an attribute there? That one build alone has the finding, for a part of an item, says
/// nothing of what is around the item.
fn is_made_a_test_by(inner: &tokens::Scope, lint: Lint) -> bool {
    let by_an_attribute = || inner.attrs.iter().any(|a| is_test_attr(a)) && !(inner.given && ITEMS_NOT_IN_TESTS.contains(&lint));
    inner.in_tests.unwrap_or_else(by_an_attribute)
}

/// Is the function or the struct that `node` is, or is in, test code by nothing but a `#[cfg(test)]` of its own?
fn is_for_tests_by_itself(node: &SyntaxNode) -> bool {
    let Some(item) = node.ancestors().find(|a| matches!(a.kind(), SyntaxKind::FN | SyntaxKind::STRUCT)) else { return false };
    let is_test = |of: &SyntaxNode| own_attrs(of).any(|a| is_test_attr(&a));
    !own_attrs(&item).any(|a| is_test_attr(&a) && !gives_only_cfg_test(&a)) && !item.ancestors().skip(1).any(|a| is_test(&a))
}

/// The levels that a `lint` at `node` is reported at, over the builds of the crates at `at` in `crates` that count
/// ([`crate::builds`]). `inner` is what is around it within a macro's arguments.
fn levels(
    lint: Lint,
    node: &SyntaxNode,
    around: &Above,
    inner: &tokens::Scope,
    (crates, at): (&[Crates<'_>], usize),
    macros: &LazyCell<HashMap<String, bool>, impl FnOnce() -> HashMap<String, bool>>,
) -> BTreeSet<Level> {
    let Above { attrs: own, of_file, test, test_code } = around;
    let config = crates[at].config;
    // clippy looks for these before it expands the file: a call still has its attributes, a `cfg_attr` in the file is not
    // yet what it gives unless it is the crate's, and no `cfg` in the file has taken anything out of a build.
    let early = BEFORE_CFG.contains(&lint);
    let call = if early { call_attrs(node) } else { Vec::new() };
    let in_tests_allowed = match lint {
        Lint::UnwrapUsed => config.allow_unwrap_in_tests,
        Lint::DbgMacro => config.allow_dbg_in_tests,
        Lint::ExpectUsed => config.allow_expect_in_tests,
        Lint::IndexingSlicing => config.allow_indexing_slicing_in_tests,
        Lint::Panic => config.allow_panic_in_tests,
        lint if NEVER_IN_TESTS.contains(&lint) => true,
        Lint::PrintLiteral | Lint::PrintStderr | Lint::PrintStdout | Lint::PrintWithNewline | Lint::PrintlnEmptyString => {
            config.allow_print_in_tests
        }
        // `write!` is none of the macros that the option is for.
        Lint::UseDebug => {
            let name = ast::MacroCall::cast(inner.by.as_ref().unwrap_or(node).clone()).and_then(|c| c.path()?.segment()?.name_ref());
            config.allow_print_in_tests && name.is_some_and(|n| !n.text().starts_with("write"))
        }
        _ => false,
    };
    // clippy skips a crate that is built for tests: not its code, but the builds that have `cfg(test)`.
    let skips_test_builds = matches!(lint, Lint::WildcardImports | Lint::EnumGlobUse);
    let inner_test = inner.attrs.iter().any(|a| needs_test(a));
    let only_tests = |view: &View| view.above.test || (!early && (inner_test || *test));
    let cfgs: Vec<&str> = own.iter().chain(inner.attrs.iter()).filter(|_| !early).filter_map(|a| predicate(a)).collect();
    let having = |of: &Crates<'_>, view: &View| {
        let above = view.above.attrs.iter().filter_map(|a| predicate(a));
        Having::of(view.builds, only_tests(view), above.chain(cfgs.iter().copied()), &of.config.features)
    };
    // What is above the file counts where it is known how a crate has it, and that nothing else loads it. A lint that clippy runs before it takes away what a `cfg` leaves
    // out sees all of a file that some build of the crate loads.
    let left_out = |of: &Crates<'_>, (place, view): (usize, &View), test: bool| {
        let (known, above) = (of.knows(view), |build: bool| of.lacks()[place][usize::from(build)]);
        let here = || own.iter().chain(inner.attrs.iter()).map(String::as_str);
        if early {
            // A `#[cfg(test)]` on a `mod` above is in `test` alone.
            return known && view.builds.all().iter().all(|&build| (view.above.test && !build) || above(build));
        }
        (known && !view.builds.all().contains(&test)) || above(test) || of.config.leaves_out(test, here())
    };
    let is_left_out = crates[at].is_left_out();
    let some_crate = is_left_out || crates.iter().any(|of| of.views.iter().any(|view| having(of, view).any()));
    // Code that no build has is reported all the same. An attribute that no build is given isn't there to report: one in a
    // `cfg_attr(not(test), ..)` of an integration test.
    if is_left_out || inner.given && !some_crate && crates[at].seen {
        return BTreeSet::new();
    }
    let mut levels = BTreeSet::new();
    for (place, view) in crates[at].views.iter().enumerate() {
        if inner.sure {
            let attrs = view.above.attrs.iter().chain(own).map(String::as_str);
            let built = view.builds.all().contains(&true) && !view.unsure;
            if !built || !surely_has(attrs, &config.features, config.build_target.as_deref()) {
                continue;
            }
        }
        // clippy leaves a build script's prints to it: that is how it talks to cargo.
        if (lint == Lint::SingleComponentPathImports && !view.private)
            || (lint == Lint::PrintStdout && view.builds == Builds::Script)
            || (lint == Lint::TestsOutsideTestModule && (view.above.cfg_test || own.iter().chain(&*inner.attrs).any(|a| is_cfg_test(a))))
            || (lint == Lint::PubUnderscoreFields && !view.open && !crates[at].config.item_lints.all_pub_fields)
            || (view.hidden && node.kind() == SyntaxKind::SOURCE_FILE && crate::syntax::is_doc_lint(lint))
        {
            continue;
        }
        // Test code is what clippy takes for it, and what a macro may make one of.
        let is_test = || {
            let attrs = own.iter().chain(inner.attrs.iter()).map(String::as_str);
            view.above.test_code
                || (*test_code && !is_for_tests_by_its_own(lint, node))
                || is_made_a_test_by(inner, lint)
                || may_be_rewritten_as_a_test(attrs, only_tests(view))
                // The file's macros are read only here: most findings never ask.
                || may_be_made_a_test(node, inner, only_tests(view), macros)
        };
        if in_tests_allowed && is_test() {
            continue;
        }
        let having = having(&crates[at], view);
        let builds = having.count(some_crate);
        // A lint that skips the builds with `cfg(test)` has what the build without it may have, and nothing else: not code that
        // `cfg(all(test, ..))` leaves out of it, nor code that no build has.
        let builds: Vec<bool> =
            if skips_test_builds { vec![false; usize::from(having.has_a_build_without_test())] } else { builds.to_vec() };
        let builds: Vec<bool> = builds.into_iter().filter(|&test| !left_out(&crates[at], (place, view), test)).collect();
        let above = &view.above.attrs;
        // What clippy has when it loads a file is the `mod` that loads it, expanded, and the file as it is written. A crate's
        // own attributes are expanded too.
        let of_mod = view.of_mod.unwrap_or(0);
        let expanded = above.len() + if view.of_mod.is_none() { *of_file } else { 0 };
        // Clippy hasn't read the module's file when it looks at its `mod` as that is written.
        let below = if early { &NOTHING } else { view.levels_below(node) };
        let of_crate = view.of_mod.map_or(above.len() + *of_file, |_| view.of_crate);
        let own_levels = if inner.of_what_loads && view.of_mod.is_some() { &[] } else { own.as_slice() };
        let attrs = above.iter().chain(own_levels).chain(below).chain(&call).chain(inner.attrs.iter()).map(String::as_str).enumerate();
        let attrs = attrs.take(if inner.of_crate { of_crate } else { usize::MAX });
        let attrs = attrs.filter(|(i, a)| !early || (*i >= of_mod && (*i < expanded || !a.starts_with("cfg_attr("))));
        let attrs: Vec<&str> = attrs.map(|(_, a)| a).collect();
        let cfgs: Vec<&str> = above.iter().filter_map(|a| predicate(a)).chain(cfgs.iter().copied()).collect();
        let waits_for = Aside::before(lint);
        #[cfg(feature = "types")]
        let waits_for = waits_for.or(inner.allowing);
        let allows = |test: bool| waits_for.is_none_or(|aside| config.allows(aside, test, &cfgs, attrs.iter().copied()));
        let shadowed = |test: bool| inner.shadow.is_some_and(|lint| !config.allows_lint(lint, test, &cfgs, attrs.iter().copied()));
        let builds: Vec<bool> = builds.into_iter().filter(|&test| allows(test) && !shadowed(test)).collect();
        // Of a file that a macro's `mod` loads, the levels of the crate's root are in the configuration, and are further out too.
        let bare = (early && view.of_mod.is_some() && !config.crate_levels().is_empty()).then(|| config.without_crate_root());
        levels.extend(bare.as_ref().unwrap_or(config).levels_at(lint, &builds, &cfgs, &attrs));
        if let Some(head) = inner.head.filter(|_| !early && view.of_mod.is_none()) {
            let builds = view.builds.all().iter().filter(|&&test| !(skips_test_builds && test));
            let builds = builds.filter(|&&test| !config.leaves_out(test, above.iter().map(String::as_str)));
            levels.extend(builds.flat_map(|&test| levels_in_a_head(lint, config, test, (above, &own[..*of_file]), head)));
        }
    }
    levels
}

/// The levels of a `lint` in the head of a crate's root, with `head` of its attributes `own` above it, in a build that one of those further down
/// leaves the crate out of. rustc takes the items away then, and the attributes from that `cfg` on: clippy still has those above it
/// (`expand_cfg_false` in rustc's `rustc_expand/src/expand.rs`), and no level that a later one sets.
fn levels_in_a_head(lint: Lint, config: &Config, test: bool, (above, own): (&Trail, &[String]), head: usize) -> BTreeSet<Level> {
    let cut = own.iter().position(|a| config.leaves_out(test, std::iter::once(a.as_str())));
    let Some(kept) = cut.filter(|&cut| cut >= head).map(|cut| &own[..cut]) else { return BTreeSet::new() };
    let attrs: Vec<&str> = above.iter().chain(kept).map(String::as_str).collect();
    let cfgs: Vec<&str> = attrs.iter().filter_map(|a| predicate(a)).collect();
    // The levels of the root's own attributes are in the configuration too, those after the `cfg` as well.
    config.without_crate_root().levels_at(lint, &[test], &cfgs, &attrs)
}

/// How many `#![..]`s of the file have to stay for what a lint says of `node` at `start` to be there, if that is in the head of the file: those above it, and `node` when
/// it is one. `None` too where none of those further down may leave the file out of a build.
fn attrs_above(node: &SyntaxNode, start: TextSize) -> Option<usize> {
    let file = if node.kind() == SyntaxKind::ATTR { node.parent()? } else { node.clone() };
    if file.kind() != SyntaxKind::SOURCE_FILE {
        return None;
    }
    let (above, below): (Vec<ast::Attr>, Vec<ast::Attr>) = own_attr_nodes(&file).partition(|a| a.syntax().text_range().end() <= start);
    let own = usize::from(node.kind() == SyntaxKind::ATTR);
    below.iter().skip(own).any(|a| attr_text(a).starts_with("cfg")).then_some(above.len() + own)
}

/// What is in a `cfg(..)`, as [`attr_text`] gives it.
pub(crate) fn predicate(attr: &str) -> Option<&str> {
    attr.strip_prefix("cfg(")?.strip_suffix(')')
}

/// What the attribute `attr` has of `cfg`s: itself, or a `cfg_attr` that gives them and nothing else.
fn only_cfgs(attr: &str) -> Option<String> {
    if predicate(attr).is_some() {
        return Some(attr.to_string());
    }
    let (when, given) = cfg_attr(attr)?;
    let given: Vec<String> = given.into_iter().filter_map(only_cfgs).collect();
    (!given.is_empty()).then(|| format!("cfg_attr({when},{})", given.join(",")))
}

/// Whether clippy runs the pass of `lint` in a build of one of `crates`, by what the file says: it does where the lint isn't at allow in the crate's
/// root, or at anything with an attribute that names it. An `expect` turns it on too. What the file's own macros write counts, and not what
/// those of other files do.
pub(crate) fn is_on_in(lint: Lint, text: &str, file: &SourceFile, crates: &[Crates<'_>]) -> bool {
    let attrs = AttrsAbove::default();
    let owners = |root: &SyntaxNode| -> Vec<SyntaxNode> {
        let named = walk::nodes(root, |kind| kind == SyntaxKind::ATTR).filter_map(ast::Attr::cast);
        named.filter(|a| crate::config::may_name(lint, &attr_text(a))).filter_map(|a| a.syntax().parent()).collect()
    };
    // `node` is in the file, and `within` what is around the place in what a macro's call there writes.
    let is_on = |of: &Crates<'_>, node: &SyntaxNode, within: &[String]| {
        let own = attrs.of(node);
        of.views.iter().zip(of.lacks()).any(|(view, lacks)| {
            let here = || own.attrs.iter().chain(within).map(String::as_str);
            let only_tests = view.above.test || here().any(needs_test);
            let all =
                || view.above.attrs.iter().map(String::as_str).chain(here()).chain(view.levels_below(node).iter().map(String::as_str));
            let cfgs: Vec<&str> = all().filter_map(predicate).collect();
            view.builds.all().iter().any(|&test| {
                let is_there = !lacks[usize::from(test)] && (test || !only_tests) && !of.config.leaves_out(test, here());
                is_there && !of.config.allows_lint(lint, test, &cfgs, all())
            })
        })
    };
    let is_root = |of: &&Crates<'_>| of.views.iter().any(|view| view.of_mod.is_none());
    if crates.iter().filter(is_root).any(|of| is_on(of, file.syntax(), &[])) {
        return true;
    }
    if !crate::config::may_name(lint, text) {
        return false;
    }
    if owners(file.syntax()).iter().any(|node| crates.iter().any(|of| is_on(of, node, &[]))) {
        return true;
    }
    let (macros, year) = (StdNames::default(), crates.first().map_or(2024, |c| c.config.edition));
    let own = OwnMacros::new(text, file.syntax(), &macros, year);
    metered("expansions", || crate::expansion::of_file(text, file.syntax(), &own, &[])).iter().any(|made| {
        owners(&made.root).iter().any(|node| {
            let within: Vec<String> = made.attrs.iter().cloned().chain(attrs_within(node).0).collect();
            crates.iter().any(|of| is_on(of, &made.call, &within))
        })
    })
}

/// What is above a node in its file.
struct Above {
    /// The attributes on it and on what is around it, outermost first and in source order within an item, as
    /// [`attr_text`] gives them. Of those on a macro's call only the `cfg`s are there, also those that a `cfg_attr` gives: rustc drops the others with the call.
    attrs: Vec<String>,
    /// How many of the first are the file's own.
    of_file: usize,
    /// Only a test build compiles it: it is under a `#[cfg(..)]` that needs `test`.
    test: bool,
    /// Clippy takes it for test code: it is under `#[cfg(test)]`, `#[test]` or one named after it.
    test_code: bool,
}

/// [`Above`] for the nodes with a finding, each computed once, and the attributes of each node around them read once:
/// an item can have as many doc comments as findings.
#[derive(Default)]
struct AttrsAbove {
    last: RefCell<Option<(SyntaxNode, Rc<Above>)>>,
    own: RefCell<HashMap<SyntaxNode, Rc<Vec<String>>>>,
}

impl AttrsAbove {
    fn of(&self, node: &SyntaxNode) -> Rc<Above> {
        if let Some((_, above)) = self.last.borrow().as_ref().filter(|(last, _)| last == node) {
            return Rc::clone(above);
        }
        let mut above = Above { attrs: Vec::new(), of_file: 0, test: false, test_code: false };
        let mut chain: Vec<SyntaxNode> = node.ancestors().collect();
        chain.reverse();
        for around in chain {
            let mut own = self.own.borrow_mut();
            let kind = around.kind();
            let attrs = own.entry(around).or_insert_with_key(|n| Rc::new(own_attrs(n).chain(inner_attrs(n)).collect()));
            above.test |= attrs.iter().any(|a| needs_test(a));
            let is_call = matches!(kind, SyntaxKind::MACRO_CALL | SyntaxKind::MACRO_EXPR);
            // A `#[cfg(test)]` on a call is gone with it when clippy asks.
            above.test_code |= attrs.iter().any(|a| is_test_attr(a) && !(is_call && gives_only_cfg_test(a)));
            if is_call {
                above.attrs.extend(attrs.iter().filter_map(|a| only_cfgs(a)));
            } else {
                above.attrs.extend(attrs.iter().cloned());
            }
            if kind == SyntaxKind::SOURCE_FILE {
                above.of_file = above.attrs.len();
            }
        }
        let above = Rc::new(above);
        *self.last.borrow_mut() = Some((node.clone(), Rc::clone(&above)));
        above
    }
}

/// The `#![..]` in the body of the item `node`, which are the item's as much as those before it.
pub(crate) fn inner_attrs(node: &SyntaxNode) -> impl Iterator<Item = String> + use<> {
    let body = match node.kind() {
        SyntaxKind::FN => node.last_child().and_then(|b| b.first_child()).filter(|b| b.kind() == SyntaxKind::STMT_LIST),
        SyntaxKind::EXTERN_BLOCK | SyntaxKind::IMPL | SyntaxKind::MODULE | SyntaxKind::TRAIT => node.last_child(),
        _ => None,
    };
    body.into_iter().flat_map(|b| own_attrs(&b))
}

/// The attributes on the macro call `node`, which as an expression or a statement has them around it.
fn call_attrs(node: &SyntaxNode) -> Vec<String> {
    let around = node.parent().filter(|p| p.kind() == SyntaxKind::MACRO_EXPR);
    let is_call = node.kind() == SyntaxKind::MACRO_CALL;
    around.iter().chain([node]).filter(|_| is_call).flat_map(leading_attrs).collect()
}

/// The name of the macro that `node` is a call of, when it stands where items do, so that it may make functions.
fn item_macro(node: &SyntaxNode) -> Option<String> {
    let items = [SyntaxKind::SOURCE_FILE, SyntaxKind::ITEM_LIST, SyntaxKind::MACRO_ITEMS];
    let call = ast::MacroCall::cast(node.clone()).filter(|_| node.parent().is_some_and(|p| items.contains(&p.kind())))?;
    Some(call.path()?.segment()?.name_ref()?.text().to_string())
}

/// The macros that a file defines, each with whether it makes a `#[test]` of what it is given. Not those that call
/// another macro, which may.
fn macros_making_tests(file: &SyntaxNode) -> HashMap<String, bool> {
    let mut out = HashMap::new();
    for rules in file.descendants().filter_map(ast::MacroRules::cast) {
        let (Some(name), Some(body)) = (rules.name(), rules.token_tree()) else { continue };
        let tokens = || body.syntax().descendants_with_tokens().filter_map(NodeOrToken::into_token);
        // In `#[test]`, `#[tokio::test]` or `#[cfg(test)]`, and not a word of the macro's own.
        let in_attribute = |t: &SyntaxToken| {
            let mut before = t.parent_ancestors().filter_map(|n| n.prev_sibling_or_token());
            before.any(|e| e.kind() == SyntaxKind::POUND)
        };
        let test = tokens().any(|t| t.text().contains("test") && in_attribute(&t));
        if test || !tokens().any(|t| t.kind() == SyntaxKind::BANG) {
            *out.entry(name.text().to_string()).or_default() |= test;
        }
    }
    out
}

/// An attribute's name, without its path, from its text as [`attr_text`] gives it.
fn attr_name(attr: &str) -> &str {
    let path = attr.split(['(', '=', '[', '{']).next().unwrap_or(attr);
    path.rsplit("::").next().unwrap_or(path)
}

/// Does the attribute make what it is on clippy's test code: `#[cfg(test)]` and nothing more in the `cfg`, `#[test]`, or
/// one named after it (`#[tokio::test]`, `#[rstest]`), which is taken to make a `#[test]`?
pub(crate) fn is_test_attr(attr: &str) -> bool {
    match attr.strip_prefix("cfg_attr(").and_then(|rest| rest.strip_suffix(')')) {
        Some(rest) => cfg::split(rest).into_iter().skip(1).any(is_test_attr),
        None => attr == "cfg(test)" || attr_name(attr).contains("test"),
    }
}

/// Is the attribute `#[cfg(test)]`, with nothing more in the `cfg`, or a `cfg_attr` that gives it?
pub(crate) fn is_cfg_test(attr: &str) -> bool {
    attr == "cfg(test)" || cfg_attr(attr).is_some_and(|(_, given)| given.into_iter().any(is_cfg_test))
}

/// Is the attribute, which [`is_test_attr`] is true of, that by nothing but a `cfg(test)`, which a `cfg_attr` may give?
fn gives_only_cfg_test(attr: &str) -> bool {
    attr == "cfg(test)" || cfg_attr(attr).is_some_and(|(_, given)| given.into_iter().all(|a| !is_test_attr(a) || gives_only_cfg_test(a)))
}

/// Is the attribute `#[test]`, or one such as `#[tokio::test]` that writes it: is what it is on in a test build alone?
pub(crate) fn is_test(attr: &str) -> bool {
    attr_name(attr) == "test"
}

/// Does the attribute keep what it is on out of every build but a test's?
pub(crate) fn needs_test(attr: &str) -> bool {
    let cfg = attr.strip_prefix("cfg(").and_then(|rest| rest.strip_suffix(')'));
    match cfg {
        Some(of) => {
            of == "test" || (of.contains("test") && cfg::together([of]) == Some(true) && cfg::together([of, "not(test)"]) == Some(false))
        }
        None => !attr.starts_with("cfg_attr(") && is_test_attr(attr),
    }
}

/// The compiler's own attributes that code outside the standard library has, and its tools': any other is a macro's.
const BUILTIN: &[&str] = &[
    "allow",
    "automatically_derived",
    "cfg",
    "cfg_attr",
    "cold",
    "deny",
    "deprecated",
    "derive",
    "doc",
    "expect",
    "export_name",
    "feature",
    "forbid",
    "global_allocator",
    "ignore",
    "inline",
    "instruction_set",
    "link",
    "link_name",
    "link_section",
    "macro_export",
    "macro_use",
    "must_use",
    "no_mangle",
    "no_std",
    "non_exhaustive",
    "panic_handler",
    "path",
    "recursion_limit",
    "repr",
    "should_panic",
    "target_feature",
    "track_caller",
    "type_length_limit",
    "unsafe",
    "used",
    "warn",
];

pub(crate) fn is_builtin(attr: &str) -> bool {
    BUILTIN.contains(&attr_name(attr)) || attr.starts_with("clippy::") || attr.starts_with("rustfmt::")
}

/// The attributes of `node` itself, as [`attr_text`] gives them. With its doc comments they lead its children, so a long
/// list isn't read.
pub(crate) fn own_attrs(node: &SyntaxNode) -> impl Iterator<Item = String> + use<> {
    let has = ast::AnyHasAttrs::can_cast(node.kind()) || node.kind() == SyntaxKind::MACRO_EXPR;
    has.then(|| leading_attr_nodes(node).map(|a| attr_text(&a))).into_iter().flatten()
}

/// [`own_attrs`], as nodes.
pub(crate) fn own_attr_nodes(node: &SyntaxNode) -> impl Iterator<Item = ast::Attr> + use<> {
    let has = ast::AnyHasAttrs::can_cast(node.kind()) || node.kind() == SyntaxKind::MACRO_EXPR;
    has.then(|| leading_attr_nodes(node)).into_iter().flatten()
}

fn leading_attr_nodes(node: &SyntaxNode) -> impl Iterator<Item = ast::Attr> + use<> {
    let leading = work::counted(node.children()).take_while(|n| matches!(n.kind(), SyntaxKind::ATTR | SyntaxKind::DOC_COMMENT));
    leading.filter_map(ast::Attr::cast)
}

fn leading_attrs(node: &SyntaxNode) -> impl Iterator<Item = String> + use<> {
    leading_attr_nodes(node).map(|a| attr_text(&a))
}

/// The lints an `allow` or `expect` names: `(a, b)` gives `a` and `b`, and the reason is dropped.
fn named_lints(args: &str) -> impl Iterator<Item = &str> {
    args.trim_start_matches('(').trim_end_matches(')').split(',').filter(|w| !w.is_empty() && !w.starts_with("reason"))
}

/// The level an attribute's text, as [`attr_text`] gives it, sets for what `names` knows, which says whether a name
/// is a group's: `allow` and `expect` allow, `warn`, `deny` and `forbid` set theirs. A `cfg_attr` counts when `holds` says so
/// of its predicate; the last of several levels in it wins.
pub(crate) fn text_level(text: &str, holds: &dyn Fn(&str) -> bool, names: &dyn Fn(&str) -> Option<bool>) -> Option<Set> {
    text_level_with(Level::Allow, text, holds, names)
}

/// [`text_level`], with the level that an `expect` sets.
pub(crate) fn text_level_with(
    expect: Level,
    text: &str,
    holds: &dyn Fn(&str) -> bool,
    names: &dyn Fn(&str) -> Option<bool>,
) -> Option<Set> {
    if let Some((when, attrs)) = cfg_attr(text) {
        // Few of them name the lint, and those that don't needn't be judged.
        let level = attrs.into_iter().filter_map(|a| text_level_with(expect, a, holds, names)).last();
        return level.filter(|_| holds(when));
    }
    let levels = [("allow", Level::Allow), ("expect", expect), ("warn", Level::Warn), ("deny", Level::Deny), ("forbid", Level::Forbid)];
    levels.into_iter().find_map(|(word, level)| {
        let args = text.strip_prefix(word).filter(|args| args.starts_with('('))?;
        named_lints(args).filter_map(names).last().map(|by_group| Set { level, by_group })
    })
}

/// The predicate of a `cfg_attr`, as [`attr_text`] gives it, and the attributes in it.
pub(crate) fn cfg_attr(text: &str) -> Option<(&str, Vec<&str>)> {
    let mut parts = crate::cfg::split(text.strip_prefix("cfg_attr(")?.strip_suffix(')')?);
    (!parts.is_empty()).then(|| (parts.remove(0), parts))
}

/// Whether the build here, with `cfg(test)` or without it, as `test` says, surely lacks `node`, by the `cfg`s on it, on what is around it
/// and on the `mod`s above its file.
pub(crate) fn is_off(node: &SyntaxNode, test: bool, config: &Config) -> bool {
    let off = |text: String| predicate(&text).is_some_and(|when| config.surely_here(when, test) == Some(false));
    config.off_above[usize::from(test)] || work::counted(node.ancestors()).any(|n| own_attrs(&n).any(off))
}

/// Whether `node` may have the attribute `word` in both builds here, with `cfg(test)` and without it: as it is written, or from a `cfg_attr`
/// whose predicate isn't known to be off. In code that no build here has, what only this run says of a predicate isn't known.
pub(crate) fn may_have(node: &SyntaxNode, word: &str, config: &Config) -> bool {
    [false, true].into_iter().all(|test| {
        let is_out = |when: &str| {
            let settled = cfg::holds_in(when, test, &config.features);
            settled.map_or_else(|| config.surely_here(when, test) == Some(false) && !is_off(node, test, config), |holds| !holds)
        };
        own_attrs(node).any(|attr| may_give(&attr, word, &is_out))
    })
}

/// Whether the attribute `text` is `word`, or a `cfg_attr` that may give it: `is_out` says which predicates are known to be off.
pub(crate) fn may_give(text: &str, word: &str, is_out: &dyn Fn(&str) -> bool) -> bool {
    match cfg_attr(text) {
        Some((when, attrs)) => attrs.into_iter().any(|a| may_give(a, word, is_out)) && !is_out(when),
        None => text == word,
    }
}

/// Where a node's own text starts: after the attributes and comments that lead it, which is
/// where clippy points.
pub(crate) fn head_start(node: &SyntaxNode) -> TextSize {
    node.children_with_tokens()
        .find(|c| !matches!(c.kind(), SyntaxKind::ATTR | SyntaxKind::DOC_COMMENT | SyntaxKind::COMMENT | SyntaxKind::WHITESPACE))
        .map_or_else(|| node.text_range().start(), |c| c.text_range().start())
}

pub(crate) struct LineIndex {
    starts: Vec<u32>,
    /// The last place asked for and its column: many findings on one long line don't each count from its start.
    last: Cell<(u32, usize)>,
}

impl LineIndex {
    pub(crate) fn new(text: &str) -> LineIndex {
        let mut starts = vec![0];
        for (i, b) in text.bytes().enumerate() {
            if b == b'\n' {
                starts.push(u32::try_from(i + 1).unwrap_or(u32::MAX));
            }
        }
        LineIndex { starts, last: Cell::default() }
    }

    pub(crate) fn position(&self, text: &str, at: TextSize) -> (u32, u32) {
        let offset = u32::from(at);
        let line = self.starts.partition_point(|&s| s <= offset) - 1;
        let (from, before) =
            Some(self.last.get()).filter(|(last, _)| (self.starts[line]..=offset).contains(last)).unwrap_or((self.starts[line], 0));
        let column = before + text.get(from as usize..offset as usize).map_or(0, |s| s.chars().count());
        self.last.set((offset, column));
        (u32::try_from(line + 1).unwrap_or(u32::MAX), u32::try_from(column + 1).unwrap_or(u32::MAX))
    }
}

/// The attributes of the file `text` itself, as [`attr_text`] gives them.
pub(crate) fn file_attrs(text: &str) -> Vec<String> {
    nesting::tree(top(text)).iter().flat_map(ast::HasAttrs::attrs).map(|a| attr_text(&a)).collect()
}

/// The part of a file's `text` that has its inner attributes: rustc refuses one after the first item or what is on that, and a crate's
/// root is read for them in every run. All of `text` where what is there isn't plainly attributes, comments and then an item.
fn top(text: &str) -> &str {
    use ra_ap_rustc_lexer::{FrontmatterAllowed, TokenKind as T, tokenize};
    let (mut open, mut before, mut last, mut at) = (Vec::new(), [T::Semi; 2], 0, 0);
    for token in tokenize(text, FrontmatterAllowed::No) {
        let kind = token.kind;
        let from = at;
        at += token.len as usize;
        match (kind, open.last(), before) {
            (T::Whitespace | T::LineComment { .. } | T::BlockComment { .. }, ..) => continue,
            (T::OpenParen, Some(_), _) => open.push(T::CloseParen),
            (T::OpenBrace, Some(_), _) => open.push(T::CloseBrace),
            (T::OpenBracket, Some(_), _) | (T::OpenBracket, None, [T::Pound, T::Bang]) => open.push(T::CloseBracket),
            (T::CloseParen | T::CloseBrace | T::CloseBracket, Some(&closes), _) if kind == closes => {
                open.pop();
            }
            (T::CloseParen | T::CloseBrace | T::CloseBracket, ..) => return text,
            (_, Some(_), _) | (T::Pound, None, [_, T::Semi | T::CloseBracket]) | (T::Bang, None, [_, T::Pound]) => {}
            (T::Ident, None, [_, T::Semi | T::CloseBracket]) => return &text[..from],
            // An attribute of an item, from its `#` on.
            (T::OpenBracket, None, [_, T::Pound]) => return &text[..last],
            _ => return text,
        }
        (before, last) = ([before[1], kind], from);
    }
    text
}

/// Whether the attribute `text` leaves what it is on in the build, when `known` says which predicates hold: `None` when that isn't
/// known. Only a `cfg` may leave it out, also one in a `cfg_attr`.
pub(crate) fn keeps(text: &str, known: &dyn Fn(&str) -> Option<bool>) -> Option<bool> {
    if let Some(when) = predicate(text) {
        return known(when);
    }
    let Some((when, attrs)) = cfg_attr(text) else { return Some(true) };
    let kept: Vec<_> = attrs.into_iter().map(|a| keeps(a, known)).collect();
    if kept.iter().all(|k| *k == Some(true)) || known(when) == Some(false) {
        return Some(true);
    }
    if known(when).is_some() && kept.contains(&Some(false)) { Some(false) } else { None }
}

/// A crate root's inner attributes that set a level for its whole crate, in order, as [`attr_text`] gives them, and whether
/// it has `#![no_std]`.
pub(crate) fn crate_attrs(text: &str) -> (Vec<String>, bool) {
    let attrs = file_attrs(text);
    let no_std = attrs.iter().any(|a| a == "no_std");
    (attrs.into_iter().filter(|a| sets_a_level(a)).collect(), no_std)
}

#[cfg(test)]
mod top_tests {
    use super::*;

    /// What is read of a file's top has the attributes that a parse of all of it has.
    #[test]
    fn the_top_of_a_file_has_all_of_its_attributes() {
        let item = "fn f() { let a = [1]; }\n";
        for (attrs, is_cut) in [
            ("", true),
            ("// a\n/* b */ //! c\n", true),
            ("#![allow(a)]\n#![no_std]\n", true),
            ("//! c\n#![doc = \"]\"]\n/// d\n", true),
            ("# /* ] */ ! [cfg_attr(a, allow(b, c = r#\"[\"#))]\n", true),
            ("#![a { b [c] }]\n#[allow(d)]\n", true),
            ("#![a b]\n#![c]\n", true),
            ("#![a(]\n#![c]\n", false),
            ("#![a\n", false),
            ("#! a\n#![c]\n", false),
            ("#!/bin/a\n#![c]\n", false),
            ("---\na = 1\n---\n#![c]\n", false),
            ("\u{feff}#![c]\n", false),
            (";\n#![c]\n", false),
            ("::a!();\n#![c]\n", false),
        ] {
            let text = format!("{attrs}{item}");
            let whole: Vec<String> = nesting::tree(&text).iter().flat_map(ast::HasAttrs::attrs).map(|a| attr_text(&a)).collect();
            assert_eq!(file_attrs(&text), whole, "{text}");
            assert_eq!(top(&text).len() < text.len(), is_cut, "{text}");
        }
    }
}

#[cfg(test)]
mod unsafe_code_tests {
    use super::*;

    #[test]
    fn each_form_is_reported_where_and_as_rustc_does() {
        let mut config = Config::default();
        config.set(Lint::UnsafeCode, Level::Warn);
        // Spelled in parts so scripts/check-unsafe.sh, which greps for the word, passes. rustc 1.100.1 (2026-12-20).
        for (text, want) in [
            ("UNSAFE extern \"C\" {}", Some((1, "usage of an `UNSAFE extern` block"))),
            ("extern \"C\" {}", None),
            ("#[UNSAFE(no_mangle)] fn f() {}", Some((3, "usage of the UNSAFE `no_mangle` attribute"))),
            ("#[ UNSAFE(export_name = \"a\")] fn f() {}", Some((4, "usage of the UNSAFE `export_name` attribute"))),
            ("#[no_mangle] fn f() {}", Some((3, "usage of the UNSAFE `no_mangle` attribute"))),
            ("#[inline] fn f() {}", None),
            ("#[cfg_attr(a, UNSAFE(no_mangle))] fn f() {}", None),
            ("core::arch::global_asm!(\"\");", Some((1, "usage of `core::arch::global_asm`"))),
            ("my::global_asm!(\"\");", None),
            ("#[allow(UNSAFE_code)] global_asm!(\"\");", Some((23, "usage of `core::arch::global_asm`"))),
            ("macro_rules! global_asm { () => {} } global_asm!();", None),
            ("#[/*c*/UNSAFE(no_mangle)] fn f() {}", Some((8, "usage of the UNSAFE `no_mangle` attribute"))),
            ("#[UNSAFE(no_mangle)] fn f() { #![allow(UNSAFE_code)] }", None),
            ("impl S { pub UNSAFE fn f() {} }", Some((10, "implementation of an `UNSAFE` method"))),
            ("trait T { UNSAFE fn f(); }", Some((11, "declaration of an `UNSAFE` method"))),
        ] {
            let word = ["un", "safe"].concat();
            let found = lint_source(&text.replace("UNSAFE", &word), &config);
            let found: Vec<_> = found.iter().filter(|f| f.lint == Lint::UnsafeCode).map(|f| (f.column, f.message.clone())).collect();
            let want: Vec<_> = want.into_iter().map(|(column, message)| (column, message.replace("UNSAFE", &word))).collect();
            assert_eq!(found, want, "{text}");
        }
    }
}

#[cfg(test)]
mod cfg_return_tests {
    use super::*;

    fn returns(text: &str) -> usize {
        lint_source(text, &Config::default()).iter().filter(|f| f.lint == Lint::NeedlessReturn).count()
    }

    #[test]
    fn a_return_per_cfg_is_not_needless() {
        // simee's hostfs.rs shape: clippy sees one of the two, with its attribute, and skips it.
        assert_eq!(returns("fn f() -> u8 {\n    #[cfg(unix)]\n    return 1;\n    #[cfg(not(unix))]\n    return 2;\n}\n"), 0);
        assert_eq!(returns("fn f() -> u8 {\n    #[cfg(unix)]\n    return 1;\n}\n"), 0);
    }

    #[test]
    fn a_last_statement_under_a_cfg_skips_the_block() {
        assert_eq!(returns("fn f() -> u8 {\n    return 1;\n    #[cfg(windows)]\n    g();\n}\n"), 0);
    }

    #[test]
    fn a_plain_return_and_one_with_an_expect_of_the_lint_are_still_needless() {
        assert_eq!(returns("fn f() -> u8 {\n    return 1;\n}\n"), 1);
        let mut c = Config::default();
        c.set(Lint::DeadCode, Level::Allow);
        c.set(Lint::NeedlessReturn, Level::Warn);
        // The expect is fulfilled by the finding, which it then allows: no output, as in clippy.
        let expect = "fn f() -> u8 {\n    #[expect(clippy::needless_return)]\n    return 1;\n}\n";
        assert_eq!(lint_source(expect, &c), []);
    }
}

#[cfg(test)]
mod names_any_tests {
    use super::*;

    /// One that is on by default would have every call of a library's macro expanded, in every run.
    #[test]
    fn those_of_any_call_are_off_by_default() {
        let on: Vec<_> = OF_ANY_CALL.iter().filter(|l| l.default_level() != Level::Allow).map(|l| l.name()).collect();
        assert!(on.is_empty(), "{on:?}");
    }

    #[test]
    fn a_function_with_a_lints_name_in_its_own_names_no_lint() {
        for text in [
            "fs::create_dir_all(p)",
            "fs::create_dir(p)",
            "clippy::create_dirs",
            "my_clippy::create_dir",
            "clippy::all",
            "clippy",
            "clippy::",
        ] {
            assert!(!names_any(text, OF_ANY_CALL), "{text}");
        }
        for text in ["#![warn(clippy::create_dir)]", "#[deny(clippy::all, clippy :: try_err)]", "clippy::\n    try_err"] {
            assert!(names_any(text, OF_ANY_CALL), "{text}");
        }
    }
}
