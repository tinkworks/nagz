//! The lints of clippy's `restriction` group that report what a crate exports for not saying something: `exhaustive_enums`, `exhaustive_structs`
//! and `missing_inline_in_public_items`, ported from its `exhaustive_items.rs` and `missing_inline.rs` at its `rust-1.100.0` tag.
//!
//! Nearly every `pub` item is a candidate, so the outlines that every run makes and the cache keeps don't have them: a crate in which something
//! turns one of the lints on has its files outlined again, with them ([`crate::outline::demanded`]).

use crate::expansion::{self, Expanded, Given, HandedOn, Source, defined};
use crate::gated::{Candidate, Via, When, above, exportable_method, reports_one};
use crate::krate::{Crate, Module};
use crate::library_macros::{Calls, Libraries};
use crate::nesting;
use crate::outline::{At, Demand, Outline, demanded, may_need_safety_docs, type_path};
use crate::private_items;
use crate::shared_macros::{Defined, called};
use crate::source::{LineIndex, cfg_attr, head_start, inner_attrs, own_attrs};
use crate::syntax::arguments::{OwnMacros, StdNames};
use crate::syntax::exported_docs::LONGEST;
use crate::syntax::is_rewritten;
use crate::syntax::walk::nodes;
use crate::texts::Texts;
use crate::work::counted;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, HasGenericParams, HasName};
use ra_ap_syntax::{AstNode, SyntaxKind, SyntaxNode, TextSize};
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The lints that such an outline is for: those of this file, and `absolute_paths`, which asks of the crate's types ([`crate::syntax::absolute_paths`]).
/// `missing_panics_doc` is among them as it reads the bodies of what the crate exports ([`crate::syntax::may_panic`]).
pub(crate) const LINTS: &[Lint] =
    &[Lint::AbsolutePaths, Lint::ExhaustiveEnums, Lint::ExhaustiveStructs, Lint::MissingInlineInPublicItems, Lint::MissingPanicsDoc];

/// Those, and the ones of [`crate::private_items`].
pub(crate) fn every() -> impl Iterator<Item = Lint> {
    LINTS.iter().chain(private_items::LINTS).copied()
}

/// The lints of every run that wait for what the crate exports and that clippy has on what a macro writes too. The outlines of every run have
/// those on the items that a file writes itself, and the ones of [`outlines`] those on what its own macros write.
pub(crate) const OF_CALLS: &[Lint] = &[
    Lint::EnumVariantNames,
    Lint::InherentToString,
    Lint::InherentToStringShadowDisplay,
    Lint::ManualNonExhaustive,
    Lint::MissingErrorsDoc,
    Lint::MissingSafetyDoc,
    Lint::ModuleInception,
    Lint::TooLongFirstDocParagraph,
    Lint::UnnecessarySafetyDoc,
    Lint::UnusedAsync,
    Lint::UpperCaseAcronyms,
];

/// May a macro that `text` defines write something there that one of the lints `on`, of [`OF_CALLS`], is about? A scan, which may say yes for nothing.
pub(crate) fn may_write_one(text: &str, on: &[Lint]) -> bool {
    text.contains("macro_rules") && may_have_one(&[text], on)
}

/// Have `texts` together the words that one of the lints `on`, of [`OF_CALLS`], is about?
fn may_have_one(texts: &[&str], on: &[Lint]) -> bool {
    let has = |word: &str| texts.iter().any(|text| text.contains(word));
    let has_a_type = || ["enum", "struct", "trait", "type", "union"].iter().any(|word| has(word));
    // `mod` is in `model` too.
    let has_a_module = |text: &&str| text.split("mod").skip(1).any(|after| after.starts_with(char::is_whitespace));
    on.iter().any(|lint| match lint {
        Lint::EnumVariantNames => has("enum"),
        Lint::ManualNonExhaustive => has("struct") && has("()") || has("hidden"),
        Lint::MissingErrorsDoc => has("Result"),
        Lint::MissingSafetyDoc => texts.iter().any(|text| may_need_safety_docs(text)),
        Lint::InherentToString | Lint::InherentToStringShadowDisplay => has("to_string"),
        Lint::ModuleInception => texts.iter().any(has_a_module),
        Lint::TooLongFirstDocParagraph => has("/*") || has("doc") || texts.iter().any(|text| has_a_long_comment(text)),
        Lint::UnnecessarySafetyDoc => texts.iter().any(|text| crate::safety_doc::names_safety(text)),
        Lint::UnusedAsync => has("async"),
        Lint::UpperCaseAcronyms => has_a_type() && texts.iter().any(|text| has_two_capitals(text)),
        _ => true,
    })
}

/// Has `text` lines of a comment after each other, without an empty one, that are longer together than a first paragraph should be?
fn has_a_long_comment(text: &str) -> bool {
    let mut length = 0;
    text.lines().any(|line| {
        let said = line.trim_start().strip_prefix("//").map_or("", |said| said.trim_start_matches(['/', '!']).trim());
        length = if said.is_empty() { 0 } else { length + said.len() + 1 };
        length > LONGEST
    })
}

/// Has `text` two capital letters beside each other?
fn has_two_capitals(text: &str) -> bool {
    let mut before = false;
    text.chars().any(|c| std::mem::replace(&mut before, c.is_uppercase()) && before)
}

/// The calls in `file` in the place of an item that lead to one of the macros `given` and [`may_write_one`] of the lints `on`, by what they give and what the macros have.
/// Of what a library's macro writes itself clippy says nothing.
pub(crate) fn calls_that_may_write_one(text: &str, file: &SyntaxNode, given: &[Given<'_>], on: &[Lint]) -> HashSet<SyntaxNode> {
    // None of the lints is about the `impl` of a trait.
    let of_a_trait =
        |call: &SyntaxNode| call.parent().and_then(|list| list.parent()).and_then(ast::Impl::cast).is_some_and(|of| of.trait_().is_some());
    let mut calls: HashSet<SyntaxNode> = calls_for_items(file).filter(|call| !of_a_trait(call)).collect();
    if calls.is_empty() {
        return calls;
    }
    let own = nodes(file, |kind| kind == SyntaxKind::MACRO_RULES).filter_map(ast::MacroRules::cast);
    let own = own.filter_map(|rules| Some((rules.name()?.text().trim_start_matches("r#").to_string(), &text[rules.syntax().text_range()])));
    let own: Vec<(String, &str)> = own.collect();
    calls.retain(|call| {
        let (mut texts, mut by_others) = (vec![&text[call.text_range()]], false);
        let (mut known, mut next) = (HashSet::new(), 0);
        while let Some(text) = texts.get(next).copied() {
            next += 1;
            for name in called(text).filter(|name| known.insert(*name)) {
                texts.extend(own.iter().filter(|(own, _)| own == name).map(|(_, text)| *text));
                for given in given.iter().filter(|given| given.name == name) {
                    by_others = true;
                    texts.extend(given.text.filter(|_| given.library.is_none()));
                }
            }
        }
        // What the file's own macros write by themselves is in its outline.
        by_others && may_have_one(&texts, on)
    });
    calls
}

/// The macros that the files of a run may call and that they don't define themselves, for the outlines that are made again.
pub(crate) struct Lending<'a, 'f> {
    pub(crate) files: HashMap<&'a Path, LentTo<'a>>,
    pub(crate) libraries: &'a Libraries<'f>,
}

/// Those of one file.
pub(crate) struct LentTo<'a> {
    /// Those of the crate's other files.
    pub(crate) given: &'a [Given<'a>],
    /// Where each of those is defined.
    pub(crate) places: &'a [Option<Defined<'a>>],
    pub(crate) handed: &'a [HandedOn],
    pub(crate) library: Option<&'a Calls>,
    /// Whether what they write in the file may have a finding of [`OF_CALLS`] ([`crate::outline::writes_findings_by`]).
    pub(crate) writes: bool,
}

/// The texts of the files that have macros of others, each with its lines: many files may call those of one.
type Definitions<'a, 't> = RefCell<HashMap<&'a Path, Option<(Cow<'t, str>, LineIndex, Arc<Path>)>>>;

/// Where the byte `at` of the macro `of`, one of `places` by its number from 1 on, is.
fn place_in<'a, 't>(
    definitions: &Definitions<'a, 't>,
    places: &[Option<Defined<'a>>],
    texts: &Texts<'t>,
    of: Source,
    at: TextSize,
) -> Option<(Arc<Path>, At)> {
    let of = (*places.get(of.checked_sub(1)?)?)?;
    let read = || {
        let text = texts.read(of.file)?;
        let lines = LineIndex::new(&text);
        Some((text, lines, Arc::from(of.file)))
    };
    let mut definitions = definitions.borrow_mut();
    let (text, lines, file) = definitions.entry(of.file).or_insert_with(read).as_ref()?;
    let (line, column) = lines.position(text, TextSize::from(of.from) + at);
    Some((Arc::clone(file), At { line, column }))
}

/// Outlines that are made for some lints ([`outlines`]).
pub(crate) struct Made {
    pub(crate) outlines: HashMap<PathBuf, Outline>,
    /// Whether they have the candidates of this file.
    pub(crate) exported: bool,
    /// Whether they have those of [`OF_CALLS`].
    pub(crate) of_calls: bool,
}

/// The outlines of the files of `krate` with the candidates of this file, where something may turn one of the lints on, and with what the files' own
/// macros and those `lent` to them write that [`OF_CALLS`] are about. Where nothing turns the first on, a file without the second has what `plain` has for it.
pub(crate) fn outlines(
    krate: &Crate<'_>,
    config: &Config,
    texts: &Texts<'_>,
    plain: &HashMap<PathBuf, Outline>,
    lending: Option<&Lending<'_, '_>>,
) -> Option<Made> {
    let is_on = |lint: &Lint| config.on.has(*lint);
    let on: Vec<Lint> = every().filter(is_on).collect();
    let files: BTreeSet<&Path> = krate.modules.iter().map(|m| m.file).collect();
    // Modules with the same above them have one answer.
    let mut asked = HashSet::new();
    let mut is_new = |m: &Module<'_>| asked.insert(above(krate, m));
    let mut is_reported = |on: &[Lint]| !on.is_empty() && krate.modules.iter().any(|m| is_new(m) && reports_one(krate, config, on, m));
    let is_named = || files.iter().any(|file| texts.read(file).is_some_and(|text| names_one(&text, config)));
    let exported = !on.is_empty() && (is_reported(&on) || is_named());
    let on: Vec<Lint> = OF_CALLS.iter().copied().filter(is_on).collect();
    // Few files have such a macro, and the levels are asked only then: an item may have its own. What `plain` says of a file is of edition
    // 2024, and 2021 reads a macro's rules as that does where it reads the text so. What other files hand on only keeps a call from being read.
    let lent_to = |file: &Path| lending.and_then(|lending| lending.files.get(file));
    let writes = |file: &Path| {
        if lent_to(file).is_some_and(|lent| lent.writes) {
            return true;
        }
        let has_none = plain.get(file).is_some_and(|outline| !outline.writes_findings);
        // Most files end here, without a look at their text.
        if has_none && config.edition >= 2024 {
            return false;
        }
        let is_known = |text: &str| has_none && config.edition >= 2021 && nesting::parses_as_2024(text, config.edition);
        texts.read(file).is_some_and(|text| may_write_one(&text, &on) && !is_known(&text))
    };
    let writing: BTreeSet<&Path> =
        if on.is_empty() { BTreeSet::new() } else { files.iter().copied().filter(|file| writes(file)).collect() };
    if !exported && writing.is_empty() {
        return None;
    }
    let others = handed_on(&files, texts);
    let none = BTreeSet::new();
    let definitions = Definitions::default();
    let outline = |file: &Path| {
        let others = others.get(file).unwrap_or(&none);
        let Some(text) = texts.read(file) else { return Outline::default() };
        let demand = Demand { config, exported, of_calls: writing.contains(file), definitions: None, only_asks: false };
        let Some((lending, lent)) = lending.zip(lent_to(file)) else {
            return demanded(&text, demand, &|file| written(&text, file, config, others));
        };
        let of_libraries = lent.library.map_or_default(|calls| lending.libraries.lent(calls, &text, lent.given));
        let of_libraries = of_libraries.given();
        let all = [lent.given, of_libraries.as_slice()].concat();
        if all.is_empty() {
            return demanded(&text, demand, &|file| written(&text, file, config, others));
        }
        let place = |of, at| place_in(&definitions, lent.places, texts, of, at);
        demanded(&text, Demand { definitions: Some(&place), ..demand }, &|file| written_by(&text, file, config, (&all, lent.handed), None))
    };
    if exported {
        let outlines: HashMap<PathBuf, Outline> = files.into_iter().map(|file| (file.to_path_buf(), outline(file))).collect();
        let of_calls = writing.iter().any(|file| outlines[*file].has_findings());
        return Some(Made { outlines, exported, of_calls });
    }
    let mut outlines: HashMap<PathBuf, Outline> = writing.iter().map(|file| (file.to_path_buf(), outline(file))).collect();
    if !outlines.values().any(Outline::has_findings) {
        return None;
    }
    for file in files {
        if !outlines.contains_key(file) {
            outlines.insert(file.to_path_buf(), plain.get(file).map_or_default(Outline::of_items));
        }
    }
    Some(Made { outlines, exported, of_calls: true })
}

/// For each of the crate's `files`, the macros that any `mod` of it may give the name of to one of another file, where some file has a
/// `#![macro_use]`: nothing tells here which of them hands on what.
fn handed_on<'a>(files: &BTreeSet<&'a Path>, texts: &Texts<'_>) -> HashMap<&'a Path, BTreeSet<String>> {
    let hands_on = |text: &str| text.split("#!").skip(1).any(|attr| attr.split(']').next().is_some_and(|a| a.contains("macro_use")));
    if !files.iter().any(|file| texts.read(file).is_some_and(|text| hands_on(&text))) {
        return HashMap::new();
    }
    let of = |file: &&'a Path| {
        let text = texts.read(file)?;
        Some((*file, defined(&text).map(str::to_string).collect::<BTreeSet<_>>()))
    };
    let own: HashMap<&Path, BTreeSet<String>> = files.iter().filter_map(of).collect();
    let mut times: HashMap<&str, usize> = HashMap::new();
    for name in own.values().flatten() {
        *times.entry(name).or_default() += 1;
    }
    let shared = |names: &BTreeSet<String>| names.iter().filter(|name| times[name.as_str()] > 1).cloned().collect();
    own.iter().map(|(file, names)| (*file, shared(names))).collect()
}

/// Whether an attribute of `text` may set the level of one of the lints: it names one, or their group, and not in a string or a comment of that line.
pub(crate) fn may_name_one(text: &str) -> bool {
    // Most files have none, and that is quicker to ask than where one is.
    text.contains("clippy::")
        && text.match_indices("clippy::").any(|(at, tool)| {
            let name = &text[at + tool.len()..];
            let end = name.find(|c: char| c != '_' && !c.is_ascii_alphanumeric()).unwrap_or(name.len());
            let line = text[..at].rsplit('\n').next().unwrap_or("");
            let is_quoted =
                line.ends_with('`') || line.trim_start().starts_with("//") || line.replace("\\\"", "").matches('"').count() % 2 == 1;
            !is_quoted
                && (["nursery", "pedantic", "restriction"].contains(&&name[..end])
                    || every().any(|lint| lint.name().strip_prefix("clippy::") == Some(&name[..end])))
        })
}

/// [`may_name_one`], for sure: a string or a comment may have what looks like one, and the file is parsed only then.
fn names_one(text: &str, config: &Config) -> bool {
    let Some(file) = Some(text).filter(|text| may_name_one(text)).and_then(|text| nesting::tree_in(text, config.edition)) else {
        return false;
    };
    nodes(file.syntax(), |kind| kind == SyntaxKind::ATTR).any(|attr| may_name_one(&attr.text().to_string()))
}

/// The calls of `file` in the place of an item: only those write one that the crate may export.
fn calls_for_items(file: &SyntaxNode) -> impl Iterator<Item = SyntaxNode> {
    let is_item = |call: &SyntaxNode| {
        call.parent().is_some_and(|p| matches!(p.kind(), SyntaxKind::SOURCE_FILE | SyntaxKind::ITEM_LIST | SyntaxKind::ASSOC_ITEM_LIST))
    };
    nodes(file, |kind| kind == SyntaxKind::MACRO_CALL).filter(is_item)
}

/// [`written`], with what the calls of the macros `lent` to the file write: those of its crate's other files, and those of libraries after them. With `only`, what
/// those of its calls do.
pub(crate) fn written_by(
    text: &str,
    file: &SyntaxNode,
    config: &Config,
    lent: (&[Given<'_>], &[HandedOn]),
    only: Option<&HashSet<SyntaxNode>>,
) -> Vec<Expanded> {
    if calls_for_items(file).next().is_none() {
        return Vec::new();
    }
    let names = StdNames::default();
    crate::work::metered("exported_items", || {
        expansion::of_every(text, file, &OwnMacros::new(text, file, &names, config.edition), lent, only)
    })
}

/// What the calls of the macros that `file` defines write, where this can tell: the items there are the crate's like any others.
/// A `mod name;` may give the names `others` to macros of other files.
pub(crate) fn written(text: &str, file: &SyntaxNode, config: &Config, others: &BTreeSet<String>) -> Vec<Expanded> {
    if !text.contains("macro_rules") || calls_for_items(file).next().is_none() {
        return Vec::new();
    }
    let names = StdNames::default();
    let handing = nodes(file, |kind| kind == SyntaxKind::MODULE).filter(|m| !others.is_empty() && expansion::is_in_a_file(m));
    let scopes = handing.filter_map(|m| expansion::scope_after(&m)).map(|scope| scope.start.into()..scope.end.into());
    let handed: Vec<HandedOn> =
        scopes.flat_map(|scope| others.iter().map(move |name| HandedOn { name: name.clone(), scope: scope.clone() })).collect();
    crate::work::metered("exported_items", || expansion::of_file(text, file, &OwnMacros::new(text, file, &names, config.edition), &handed))
}

/// What `item` may have, and the functions in it.
pub(crate) fn candidates(item: &SyntaxNode, out: &mut Vec<Candidate>) {
    if is_rewritten(item) {
        return;
    }
    match item.kind() {
        SyntaxKind::ENUM if !says(item, NON_EXHAUSTIVE) => {
            out.push(candidate(Lint::ExhaustiveEnums, item, "exported enums should not be exhaustive", Via::Item));
        }
        SyntaxKind::STRUCT if !says(item, NON_EXHAUSTIVE) && has_open_fields(item) => {
            out.push(candidate(Lint::ExhaustiveStructs, item, "exported structs should not be exhaustive", Via::Item));
        }
        SyntaxKind::FN => inline(item, Via::Item, Vec::new(), out),
        SyntaxKind::TRAIT => {
            let Some(of) = ast::Trait::cast(item.clone()) else { return };
            for f in methods(of.assoc_item_list()).filter(|f| f.body().is_some()) {
                inline(f.syntax(), Via::Item, Vec::new(), out);
            }
        }
        SyntaxKind::IMPL => {
            let Some(imp) = ast::Impl::cast(item.clone()) else { return };
            if imp.trait_().is_none() {
                let of = type_path(imp.self_ty());
                for f in methods(imp.assoc_item_list()).filter(|f| exportable_method(f.syntax())) {
                    inline(f.syntax(), Via::Method(of.clone()), Vec::new(), out);
                }
            } else if let Some(all) = of_an_impl(&imp) {
                for f in methods(imp.assoc_item_list()) {
                    inline(f.syntax(), Via::Never, all.clone(), out);
                }
            }
        }
        _ => {}
    }
}

fn methods(list: Option<ast::AssocItemList>) -> impl Iterator<Item = ast::Fn> {
    list.into_iter().flat_map(|l| counted(l.syntax().children())).filter_map(ast::Fn::cast)
}

/// `missing_inline_in_public_items` on the function `node`. The crate exports it where all of `traits` are exported, if it has some.
fn inline(node: &SyntaxNode, via: Via, traits: Vec<Vec<String>>, out: &mut Vec<Candidate>) {
    if says(node, INLINE) || is_rewritten(node) {
        return;
    }
    let mut found = candidate(Lint::MissingInlineInPublicItems, node, "missing `#[inline]` on a publicly callable function", via);
    // Nothing of its own exports a trait's method, so it is a finding when the rest doesn't take it back.
    found.spare = !traits.is_empty();
    found.traits = traits;
    out.push(found);
}

/// The trait and the type that the methods of `imp` are exported with, by their paths. Clippy asks nothing of what the type is made of.
/// `None` where one can't be read.
fn of_an_impl(imp: &ast::Impl) -> Option<Vec<Vec<String>>> {
    let mut out = vec![type_path(imp.trait_())];
    match imp.self_ty()? {
        ty @ (ast::Type::PathType(_) | ast::Type::DynTraitType(_)) => out.push(type_path(Some(ty))),
        ast::Type::ImplTraitType(_) | ast::Type::InferType(_) | ast::Type::MacroType(_) => return None,
        // `&A`, `[A; 2]` and the like are exported, whatever `A` is.
        _ => {}
    }
    let params: Vec<String> = imp
        .generic_param_list()
        .into_iter()
        .flat_map(|l| l.type_or_const_params())
        .filter_map(|p| match p {
            ast::TypeOrConstParam::Type(p) => Some(p.name()?.text().to_string()),
            ast::TypeOrConstParam::Const(_) => None,
        })
        .collect();
    if out.iter().any(Vec::is_empty) {
        return None;
    }
    out.retain(|path| !matches!(path.as_slice(), [one] if params.contains(one)));
    Some(out)
}

/// Is every field of the struct `node` `pub`, and none with a value of its own? One without fields has none that isn't.
fn has_open_fields(node: &SyntaxNode) -> bool {
    let Some(fields) = ast::Struct::cast(node.clone()).map(|s| s.field_list()) else { return false };
    let all = fields
        .into_iter()
        .flat_map(|l| counted(l.syntax().children()))
        .filter(|f| matches!(f.kind(), SyntaxKind::RECORD_FIELD | SyntaxKind::TUPLE_FIELD));
    all.into_iter().all(|field| {
        let has_value = field.children_with_tokens().any(|t| t.kind() == SyntaxKind::EQ);
        !has_value && crate::gated::may_export_member(&field)
    })
}

/// The attribute that an enum or a struct needs.
const NON_EXHAUSTIVE: &[&str] = &["non_exhaustive"];

/// Those of which a function needs one: what is linked by its name is never inlined.
const INLINE: &[&str] = &["export_name", "inline", "linkage", "no_mangle"];

/// What gives an item docs: `doc = ".."`, and no other `doc`.
const DOCS: &[&str] = &["doc"];

/// Has `node` an attribute named as one of `names`, in an `unsafe(..)` or not, whatever the build?
fn says(node: &SyntaxNode, names: &[&str]) -> bool {
    own_attrs(node).any(|a| is_one(&a, names))
}

fn is_one(attr: &str, names: &[&str]) -> bool {
    if names == DOCS {
        return private_items::is_a_doc(attr);
    }
    let attr = attr.strip_prefix("unsafe(").unwrap_or(attr);
    names.contains(&attr.split(['(', '=', ')']).next().unwrap_or(attr))
}

/// The predicates under which a `cfg_attr` gives `node` what a finding of `lint` there says is missing ([`crate::gated::Pending`]).
pub(crate) fn spared_under(lint: Lint, node: &SyntaxNode) -> Vec<String> {
    fn add(attr: &str, names: &[&str], above: Option<&str>, out: &mut Vec<String>) {
        let Some((when, given)) = cfg_attr(attr) else {
            out.extend(above.filter(|_| is_one(attr, names)).map(String::from));
            return;
        };
        let when = above.map_or_else(|| when.to_string(), |above| format!("all({above},{when})"));
        for a in given {
            add(a, names, Some(&when), out);
        }
    }
    let names = match lint {
        Lint::ExhaustiveEnums | Lint::ExhaustiveStructs => NON_EXHAUSTIVE,
        Lint::MissingInlineInPublicItems => INLINE,
        Lint::MissingDocsInPrivateItems => DOCS,
        _ => return Vec::new(),
    };
    let mut out = Vec::new();
    own_attrs(node).for_each(|a| add(&a, names, None, &mut out));
    // Docs may be inside the braces of a module or a function too.
    if names == DOCS {
        inner_attrs(node).for_each(|a| add(&a, names, None, &mut out));
    }
    out
}

fn candidate(lint: Lint, node: &SyntaxNode, message: &str, via: Via) -> Candidate {
    let (when, message, start) = (When::Always, message.to_string(), head_start(node));
    Candidate {
        lint,
        node: node.clone(),
        start,
        message,
        when,
        via,
        traits: Vec::new(),
        hides: Vec::new(),
        asks: None,
        unbuilt: None,
        spare: false,
    }
}

#[cfg(test)]
mod tests {
    use crate::Lint;
    use crate::crate_lints::tests::{found, found_here};

    fn lines(text: &str, lint: Lint) -> Vec<String> {
        found(&[("src/lib.rs", &format!("#![warn({})] {text}", lint.name()))], lint)
    }

    fn at(lines: &[u32]) -> Vec<String> {
        lines.iter().map(|l| format!("src/lib.rs:{l}")).collect()
    }

    #[test]
    fn an_exported_type_should_not_be_exhaustive() {
        let text = "pub enum A { B }\nenum C { D }\n#[non_exhaustive]\npub enum E { F }\nmod m { pub enum G { H } pub enum I { J } }\npub use m::G;\n";
        assert_eq!(lines(text, Lint::ExhaustiveEnums), at(&[1, 5]));
        let text = "pub struct A;\npub struct B(pub u8);\npub struct C { pub a: u8, b: u8 }\npub struct D { pub(crate) a: u8 }\nstruct E;\n#[cfg_attr(a, non_exhaustive)]\npub struct F;\n";
        assert_eq!(lines(text, Lint::ExhaustiveStructs), at(&[1, 2, 7]));
    }

    #[test]
    fn what_a_macro_of_the_file_writes_is_exported_like_any_item() {
        let safety = |text: &str| lines(text, Lint::MissingSafetyDoc);
        let rule = "macro_rules! m { ($($t:tt)*) => { $($t)* } }\n";
        assert_eq!(safety(&format!("{rule}m! {{\n pub unsafe fn a() {{}}\n unsafe fn b() {{}}\n}}\n")), at(&[3]));
        // In a module of the call's, which is as private as it says.
        let in_a_module = |vis: &str| format!("{rule}m! {{ {vis} mod a {{\n pub unsafe fn a() {{}}\n}} }}\n");
        assert_eq!(safety(&in_a_module("pub")), at(&[3]));
        assert_eq!(safety(&in_a_module("")), at(&[]));
        // The definition has its own, once for all calls.
        let twice = "macro_rules! m { ($a:ident) => {\n pub unsafe fn $a() {}\n} }\nm!(a);\nm!(b);\n";
        assert_eq!(safety(twice), at(&[2]));
        // The docs count, whoever wrote them.
        let docs = "macro_rules! m { ($(#[$m:meta])* $a:ident) => { $(#[$m])*\n pub unsafe fn $a() {} } }\n";
        assert_eq!(safety(&format!("{docs}m! {{\n/// # Safety\na }}\n")), at(&[]));
        assert_eq!(safety(&format!("{docs}m! {{\n/// Text.\na }}\n")), at(&[2]));
    }

    #[test]
    fn a_method_that_a_macro_writes_is_exported_with_its_type() {
        let of = |ty: &str| {
            let text = format!("macro_rules! m {{ () => {{\n pub unsafe fn a() {{}}\n}} }}\n{ty} A;\nimpl A {{ m!(); }}\n");
            lines(&text, Lint::MissingSafetyDoc)
        };
        assert_eq!(of("pub struct"), at(&[2]));
        assert_eq!(of("struct"), at(&[]));
        assert_eq!(of("#[doc(hidden)] pub struct"), at(&[2]));
        let hidden = "macro_rules! m { () => {\n pub unsafe fn a() {}\n} }\npub struct A;\n#[doc(hidden)]\nimpl A { m!(); }\n";
        assert_eq!(lines(hidden, Lint::MissingSafetyDoc), at(&[]));
        let in_a_trait = "macro_rules! m { () => {\n unsafe fn a();\n} }\npub trait A { m!(); }\ntrait B { m!(); }\n";
        assert_eq!(lines(in_a_trait, Lint::MissingSafetyDoc), at(&[2]));
    }

    #[test]
    fn an_item_that_a_call_gives_is_private_where_nothing_exports_it() {
        let text = |vis: &str| {
            format!("macro_rules! m {{ ($($t:tt)*) => {{ $($t)* }} }}\nm! {{ {vis} mod a {{\n pub enum Bar {{ C, D, BarOne }}\n}} }}\n")
        };
        assert_eq!(lines(&text(""), Lint::EnumVariantNames), at(&[3]));
        assert_eq!(lines(&text("pub"), Lint::EnumVariantNames), at(&[]));
    }

    #[test]
    fn a_long_paragraph_is_found_where_one_wrote_both_ends_of_the_item() {
        let docs = format!("/// {}\n/// b\n", "a".repeat(201));
        let of = |rule: &str, call: &str| lines(&format!("macro_rules! m {{ {rule} }}\nm! {{ {call} }}\n"), Lint::TooLongFirstDocParagraph);
        assert_eq!(of(&format!("($a:ident) => {{\n{docs}pub struct $a; }}"), "A"), at(&[2]));
        assert_eq!(of(&format!("($v:vis) => {{\n{docs}$v struct A; }}"), "pub"), at(&[]));
        assert_eq!(of("($($t:tt)*) => { $($t)* }", &format!("\n{docs}pub struct A;")), at(&[3]));
    }

    #[test]
    fn a_module_that_a_call_gives_is_found_in_one_of_its_name() {
        let of = |text: &str| lines(&format!("macro_rules! m {{ ($($t:tt)*) => {{ $($t)* }} }}\n{text}"), Lint::ModuleInception);
        assert_eq!(of("mod a {\n m! { mod a {} }\n}\n"), at(&[3]));
        assert_eq!(of("mod a {\n m! { mod b {} }\n}\nm! { mod c {} }\n"), at(&[]));
        assert_eq!(of("m! { mod a {\n #[allow(clippy::module_inception)] mod a {}\n} }\n"), at(&[]));
        // The name alone is the call's.
        assert_eq!(of("macro_rules! n { ($a:ident) => { mod $a {} } }\nmod a {\n n!(a);\n}\n"), at(&[]));
        let files = [("src/lib.rs", "mod a;\n"), ("src/a.rs", "macro_rules! m { ($i:item) => { $i } }\nm! { mod a {} }\n")];
        assert_eq!(found(&files, Lint::ModuleInception), ["src/a.rs:2"]);
    }

    #[test]
    fn a_to_string_that_a_call_gives_is_found_where_the_type_has_no_display() {
        let of = |rules: &str, text: &str| {
            let given = "macro_rules! m { ($($t:tt)*) => { $($t)* } }";
            lines(&format!("{given}{rules}\npub struct A;\n{text}"), Lint::InherentToString)
        };
        let method = "pub fn to_string(&self) -> String { a() }";
        assert_eq!(of("", &format!("impl A {{ m! {{ {method} }} }}\n")), at(&[3]));
        assert_eq!(of("", &format!("m! {{ impl A {{ {method} }} }}\n")), at(&[3]));
        // The definition's has none.
        assert_eq!(of(&format!(" macro_rules! n {{ ($a:ident) => {{ impl $a {{ {method} }} }} }}"), "n!(A);\n"), at(&[]));
        // Another `String`, and a `Display` that a macro of the file writes for what a call names.
        assert_eq!(of("", &format!("m! {{ impl A {{ {method} }} }}\nstruct String;\n")), at(&[]));
        let shown = " macro_rules! n { ($a:ident) => { impl std::fmt::Display for $a {} } }";
        assert_eq!(of(shown, &format!("m! {{ impl A {{ {method} }} }}\nn!(A);\n")), at(&[]));
        // One that calls another may have it from that.
        let calls = " macro_rules! n { ($a:ident) => { unknown!($a); } }";
        assert_eq!(of(calls, &format!("m! {{ impl A {{ {method} }} }}\nn!(A);\n")), at(&[]));
    }

    #[test]
    fn a_file_by_itself_has_what_its_macros_write() {
        let text = "#![warn(clippy::missing_errors_doc)]\nmacro_rules! m { () => {\n pub fn a() -> Result<u8, u8> { Ok(1) }\n} }\nm!();\n";
        let all = crate::lint_source(text, &crate::Config::default());
        assert_eq!(all.iter().filter(|f| f.lint == Lint::MissingErrorsDoc).map(|f| f.line).collect::<Vec<_>>(), [3]);
    }

    #[test]
    fn an_outline_says_whether_the_macros_of_its_file_write_findings() {
        let of = |text: &str| crate::outline::outline(text, 2024).writes_findings;
        let rule = "macro_rules! m { ($a:ident) => { pub unsafe fn $a() {} } }\n";
        assert!(of(&format!("{rule}m!(a);\n")));
        assert!(of(&format!("{rule}pub struct A;\nimpl A {{ m!(a); }}\n")));
        assert!(of(&format!("{rule}mod b {{ m!(a); }}\n")));
        // Nothing calls it in the place of an item, what it writes has no finding, or the file writes that itself.
        assert!(!of(rule));
        assert!(!of(&format!("{rule}fn b() {{ m!(a); }}\n")));
        assert!(!of("macro_rules! m { ($a:ident) => { fn $a() {} } }\nm!(a);\n"));
        assert!(!of("macro_rules! m { ($a:ident) => { fn $a() {} } }\nm!(a);\npub unsafe fn b() {}\n"));
    }

    #[test]
    fn a_file_with_findings_by_its_macros_has_them_beside_one_without_in_every_edition() {
        let writes = "macro_rules! m { ($a:pat) => { pub unsafe fn a() {} } }\nm!(1 | 2);\n";
        let none = "macro_rules! m { () => { fn a() {} } }\nm!();\n";
        let of = |edition: &str| {
            let manifest = format!("[package]\nname = \"a\"\nedition = \"{edition}\"\n");
            let files =
                [("Cargo.toml", manifest.as_str()), ("src/lib.rs", "pub mod a;\npub mod b;\n"), ("src/a.rs", writes), ("src/b.rs", none)];
            crate::crate_lints::tests::found(&files, Lint::MissingSafetyDoc)
        };
        assert_eq!(of("2021"), ["src/a.rs:1"]);
        assert_eq!(of("2024"), ["src/a.rs:1"]);
        // `1 | 2` is no `pat` there, so the call writes nothing.
        assert_eq!(of("2018"), [""; 0]);
    }

    #[test]
    fn an_async_function_that_a_call_gives_may_be_named_beside_it() {
        let rule = "macro_rules! m { ($($t:tt)*) => { $($t)* } }\nm! {\n async fn a() {}\n}\n";
        let with = |more: &str| lines(&format!("{rule}{more}"), Lint::UnusedAsync);
        assert_eq!(with("fn b() { a(); }\n"), at(&[3]));
        assert_eq!(with("fn b() { let _ = a; }\n"), at(&[]));
        // The file of the module may.
        assert_eq!(with("mod c;\n"), at(&[]));
        let method =
            "macro_rules! m { ($($t:tt)*) => { $($t)* } }\nstruct A;\nimpl A { m! {\n async fn a() {}\n} }\nfn b() { let _ = A::a; }\n";
        assert_eq!(lines(method, Lint::UnusedAsync), at(&[4]));
    }

    #[test]
    fn what_a_macro_of_another_file_writes_is_exported_like_any_item() {
        let lib = |more: &str| {
            let lints = "#![warn(clippy::exhaustive_structs, clippy::missing_docs_in_private_items, clippy::missing_safety_doc)]\n";
            format!("{lints}#[macro_use]\nmod b;\n{more}")
        };
        let macros =
            "\nmacro_rules! pass { ($($t:tt)*) => { $($t)* } }\nmacro_rules! m { () => {\n pub struct A;\n pub unsafe fn a() {}\n} }\n";
        let of = |more: &str, a: &str, lint| found(&[("src/lib.rs", &lib(more)), ("src/b.rs", macros), ("src/a.rs", a)], lint);
        let (structs, safety, docs) = (Lint::ExhaustiveStructs, Lint::MissingSafetyDoc, Lint::MissingDocsInPrivateItems);
        // The definition has its own in its file, once for all calls, and the call what it gives.
        assert_eq!(of("m!();\nmod a;\n", "m!();\n", structs), ["src/b.rs:4"]);
        assert_eq!(of("m!();\n", "", safety), ["src/b.rs:5"]);
        assert_eq!(of("pass! {\n pub struct A;\n pub unsafe fn a() {}\n}\n", "", structs), ["src/lib.rs:5"]);
        assert_eq!(of("pass! {\n pub struct A;\n pub unsafe fn a() {}\n}\n", "", safety), ["src/lib.rs:6"]);
        // Where nothing exports the module of the calls.
        let calls = "m!();\npass! { pub struct B; pub unsafe fn b() {} }\n";
        assert_eq!(of("mod a;\n", calls, structs), [""; 0]);
        assert_eq!(of("mod a;\n", calls, safety), [""; 0]);
        assert_eq!(of("pub mod a;\n", calls, structs), ["src/a.rs:2", "src/b.rs:4"]);
        // The levels are those of the call.
        assert_eq!(of("#[allow(clippy::exhaustive_structs)]\npub mod a;\n", calls, structs), [""; 0]);
        // Of private items only what the call gives.
        let private = of("mod a;\n", "//! Docs.\npass! {\n struct B;\n}\nm!();\n", docs);
        assert_eq!(private.into_iter().filter(|at| at.starts_with("src/a.rs")).collect::<Vec<_>>(), ["src/a.rs:3"]);
        // In a module that the definition names only what is seen outside of it, as real clippy 1.101.0 has it (2027-01-02).
        let given = |rule: &str, call: &str| {
            let text = format!(
                "#![warn(clippy::missing_docs_in_private_items)] macro_rules! m {{ ($($t:tt)*) => {{ $($t)* }} }}\n{rule}\n{call}\n"
            );
            found(&[("src/lib.rs", text.as_str())], docs).into_iter().filter(|at| at == "src/lib.rs:3").count()
        };
        assert_eq!(given("macro_rules! n { ($($t:tt)*) => { mod a { $($t)* } } }", "n! { struct A; mod b { struct B; } }"), 0);
        let named = "macro_rules! n { ($($t:tt)*) => { mod a { $($t)* } } }";
        // Nothing is said yet of a `pub` item there, which a macro may export.
        for (call, count) in [
            ("n! { pub(crate) enum A { B } }", 2),
            ("n! { pub(super) struct A { b: u8 } }", 1),
            ("n! { pub(self) struct A; }", 0),
            ("n! { struct A; impl A { pub fn a() {} } }", 0),
            ("n! { mod b { pub struct A; } }", 0),
            ("n! { trait A { fn a(); } }", 0),
        ] {
            assert_eq!(given(named, call), count, "{call}");
        }
        assert_eq!(given("macro_rules! n { ($($t:tt)*) => { mod a { m! { $($t)* } } } }", "n! { struct A; }"), 0);
        assert_eq!(given("macro_rules! n { ($a:ident $($t:tt)*) => { mod $a { $($t)* } } }", "n! { a struct A; }"), 1);
        assert_eq!(given("macro_rules! n { ($($t:tt)*) => { enum A { $($t)* } } }", "n! { B }"), 1);
        // A variant by its name alone is at the `$a` of the definition.
        assert_eq!(given("macro_rules! n { ($a:ident) => { enum A { $a } } }", "n!(B);"), 0);
        // rustc has an item that a `$v:vis` begins in the definition, at that: nothing is said of one.
        let begun = "macro_rules! v { ($v:vis [$($t:tt)*]) => { $v $($t)* } }\nv!(pub [struct B;]);\n";
        assert_eq!(of("pub mod a;\n", begun, structs), [""; 0]);
        // Of an item that the call names in another file than the `pub(crate)` nothing is said: rustc has no span for it.
        let named = |call: &str| {
            let lib = format!("#![warn(clippy::redundant_pub_crate)]\n#[macro_use]\nmod b;\nmod a {{ {call} }}\n");
            let macros =
                "macro_rules! n { ($a:ident) => {\n pub(crate) fn $a() {}\n} }\nmacro_rules! o { () => {\n pub(crate) fn a() {}\n} }\n";
            found(&[("src/lib.rs", lib.as_str()), ("src/b.rs", macros)], Lint::RedundantPubCrate)
        };
        assert_eq!((named("n!(a);"), named("o!();")), (vec![], vec!["src/b.rs:5".to_string()]));
        // A macro of the file's own may call it.
        let own = "macro_rules! own { ($($t:tt)*) => { pass! { $($t)* } } }\nown! {\n pub struct B;\n}\n";
        assert_eq!(of("pub mod a;\n", own, structs), ["src/a.rs:3"]);
    }

    #[test]
    fn what_a_library_s_macro_is_given_is_exported_like_any_item() {
        let manifest = "[package]\nname = \"a\"\nedition = \"2024\"\n[dependencies]\nb = { path = \"b\" }\n";
        let library = "#[macro_export]\nmacro_rules! pass { ($($t:tt)*) => { $($t)* } }\n\
                       #[macro_export]\nmacro_rules! m { ($a:ident) => { pub struct $a; pub unsafe fn a() {} } }\n";
        let of = |lib: &str, lint: Lint| {
            let lib = format!("#![warn({})]\n{lib}", lint.name());
            let all = [
                ("Cargo.toml", manifest),
                ("b/Cargo.toml", "[package]\nname = \"b\"\nedition = \"2024\"\n"),
                ("b/src/lib.rs", library),
                ("src/lib.rs", &lib),
            ];
            found(&all, lint).into_iter().filter(|at| !at.starts_with("b/")).collect::<Vec<_>>()
        };
        let given = "b::pass! {\n pub struct A;\n pub unsafe fn a() {}\n struct B;\n}\n";
        assert_eq!(of(given, Lint::ExhaustiveStructs), at(&[3]));
        assert_eq!(of(given, Lint::MissingSafetyDoc), at(&[4]));
        assert_eq!(of(&format!("mod c {{ {given} }}\n"), Lint::ExhaustiveStructs), at(&[]));
        // Of an item that the library has a part in clippy says nothing.
        for lint in [Lint::ExhaustiveStructs, Lint::MissingSafetyDoc] {
            assert_eq!(of("b::m!(A);\n", lint), at(&[]));
        }
    }

    #[test]
    fn a_macro_of_another_file_may_name_an_async_function_that_a_call_gives() {
        // As real clippy 1.100.1 has it (2027-01-02).
        let wraps = "macro_rules! w { ($($t:tt)*) => { $($t)* } }\n";
        let of = |b: &str, a: &str| {
            let lib = "#![warn(clippy::unused_async)]\n#[macro_use]\nmod b;\nmod a;\n";
            found(&[("src/lib.rs", lib), ("src/b.rs", b), ("src/a.rs", &format!("{wraps}{a}"))], Lint::UnusedAsync)
        };
        let macros = "macro_rules! names { () => { let _ = f; } }\nmacro_rules! calls { () => { let _ = f(); } }\n";
        let with = |call: &str| of(macros, &format!("w! {{\n async fn f() {{}}\n}}\nfn g() {{ {call} }}\n"));
        assert_eq!(with("names!();"), [""; 0]);
        assert_eq!(with("calls!();"), ["src/a.rs:3"]);
        assert_eq!(with("f();"), ["src/a.rs:3"]);
        // One that the file writes itself and one that a call gives are asked for together.
        let both = of(macros, "w! {\n async fn f() {}\n}\nasync fn h() {}\nfn g() { names!(); }\n");
        assert_eq!(both, ["src/a.rs:5"]);
    }

    #[test]
    fn a_result_of_the_file_s_own_is_no_std_s_in_what_a_macro_writes() {
        let mut config = crate::Config::default();
        config.check_private_items = true;
        let returning = |ty: &str, own: &str| {
            let rule = format!("macro_rules! m {{ () => {{\n fn a() -> {ty} {{ b() }}\n}} }}\nm!();\n");
            let all = crate::lint_source(&format!("#![warn(clippy::missing_errors_doc)] {rule}{own}"), &config);
            all.iter().filter(|f| f.lint == Lint::MissingErrorsDoc).map(|f| f.line).collect::<Vec<_>>()
        };
        let of = |own: &str| returning("Result<u8, u8>", own);
        assert_eq!(of(""), [2]);
        // As real clippy 1.100.1 has it (2027-01-02).
        assert_eq!(of("enum Result<T, E> { A(T), B(E) }\n"), [0; 0]);
        assert_eq!(of("use other::Result;\n"), [0; 0]);
        assert_eq!(of("mod c { type Result<T> = std::result::Result<T, u8>; }\n"), [2]);
        // A path says by itself that it is std's.
        for own in ["enum Result<T, E> { A(T), B(E) }\n", "use other::Result;\n"] {
            assert_eq!(returning("std::result::Result<u8, u8>", own), [2]);
            assert_eq!(returning("(std::io::Result<()>)", own), [2]);
        }
    }

    #[test]
    fn an_exported_function_should_be_inline() {
        let lint = Lint::MissingInlineInPublicItems;
        assert_eq!(
            lines("pub fn a() {}\nfn b() {}\n#[inline(always)]\npub fn c() {}\n#[unsafe(no_mangle)]\npub fn d() {}\n", lint),
            at(&[1])
        );
        assert_eq!(lines("pub trait A {\n fn a() {}\n fn b();\n}\ntrait B {\n fn a() {}\n}\n", lint), at(&[2]));
        assert_eq!(
            lines("pub struct A;\nimpl A {\n pub fn a() {}\n fn b() {}\n}\nstruct B;\nimpl B {\n pub fn a() {}\n}\n", lint),
            at(&[3])
        );
    }

    #[test]
    fn an_attribute_of_a_cfg_attr_counts_where_its_predicate_holds() {
        // As real clippy 1.100.1 has it with the default features, and with `--all-targets`.
        let manifest = "[package]\nname = \"a\"\nedition = \"2024\"\n[features]\ndefault = [\"on\"]\non = []\nff = []\n";
        let of = |more: &[(&str, &str)], when: &str, lint: Lint| {
            let (given, item) = match lint {
                Lint::ExhaustiveEnums => ("non_exhaustive", "enum E { A }"),
                Lint::ExhaustiveStructs => ("non_exhaustive", "struct S;"),
                _ => ("inline", "fn f() {}"),
            };
            let lib = format!("#![warn({})]\n#[cfg_attr({when}, {given})]\npub {item}\n", lint.name());
            let files = [("Cargo.toml", manifest), ("src/lib.rs", lib.as_str())];
            found_here(&[&files, more].concat(), lint).len()
        };
        for lint in [Lint::ExhaustiveEnums, Lint::ExhaustiveStructs, Lint::MissingInlineInPublicItems] {
            for (when, count) in [
                ("feature = \"ff\"", 1),
                ("not(feature = \"ff\")", 0),
                ("feature = \"on\"", 0),
                ("all()", 0),
                // One build of the two has it.
                ("test", 1),
                ("not(test)", 1),
                // The profile has it.
                ("debug_assertions", 0),
                ("not(debug_assertions)", 1),
                // Nagz can't tell.
                ("target_feature = \"avx\"", 0),
                ("not(target_feature = \"avx\")", 0),
            ] {
                assert_eq!(of(&[], when, lint), count, "{} {when}", lint.name());
            }
            // A build script may set it.
            let script = [("build.rs", "fn main() {}")];
            assert_eq!((of(&[], "has_x", lint), of(&script, "has_x", lint)), (1, 0), "{}", lint.name());
        }
        let inline = |attrs: &str| {
            let lib = format!("#![warn(clippy::missing_inline_in_public_items)]\n{attrs}\npub fn f() {{}}\n");
            found_here(&[("Cargo.toml", manifest), ("src/lib.rs", &lib)], Lint::MissingInlineInPublicItems).len()
        };
        assert_eq!(inline("#[cfg_attr(all(), cfg_attr(feature = \"ff\", inline))]"), 1);
        assert_eq!(inline("#[cfg_attr(feature = \"ff\", cfg_attr(all(), inline))]"), 1);
        assert_eq!(inline("#[cfg_attr(all(), cfg_attr(feature = \"on\", inline))]"), 0);
        assert_eq!(inline("#[cfg_attr(feature = \"ff\", unsafe(no_mangle))]"), 1);
        assert_eq!(inline("#[cfg_attr(feature = \"ff\", inline)]\n#[cfg_attr(not(feature = \"ff\"), inline)]"), 0);
    }

    #[test]
    fn an_attribute_of_a_cfg_attr_counts_on_an_item_that_no_build_here_has() {
        // `found` checks what a `cfg` leaves out too: no build with `x` has a finding.
        let manifest = "[package]\nname = \"a\"\nedition = \"2024\"\n[features]\nx = []\n";
        let of = |text: &str| {
            let lib = format!("#![warn(clippy::exhaustive_enums)]\n{text}\n");
            found(&[("Cargo.toml", manifest), ("src/lib.rs", &lib)], Lint::ExhaustiveEnums).len()
        };
        let given = "#[cfg_attr(feature = \"x\", non_exhaustive)] pub enum E { A }";
        assert_eq!(of(given), 1);
        assert_eq!(of(&format!("#[cfg(feature = \"x\")] {given}")), 0);
        assert_eq!(of(&format!("#[cfg(feature = \"x\")] pub mod m {{ {given} }}")), 0);
        assert_eq!(of("#[cfg(feature = \"x\")] pub enum E { A }"), 1);
    }

    #[test]
    fn a_method_of_a_trait_is_exported_with_the_trait_and_the_type() {
        let lint = Lint::MissingInlineInPublicItems;
        let types = "pub struct A;\nstruct B;\npub trait T { fn t(); }\ntrait P { fn t(); }\n";
        let of = |imp: &str| lines(&format!("{types}{imp} {{\n fn t() {{}}\n}}\n"), lint).len();
        for exported in [
            "impl T for A",
            "impl T for &B",
            "impl T for [B; 2]",
            "impl T for (u8, A)",
            "impl T for Vec<B>",
            "impl<X> T for X",
            "impl std::fmt::Display for A",
        ] {
            assert_eq!(of(exported), 1, "{exported}");
        }
        for private in ["impl T for B", "impl P for A", "impl P for &A", "impl std::fmt::Display for B"] {
            assert_eq!(of(private), 0, "{private}");
        }
    }

    #[test]
    fn a_proc_macro_exports_its_functions_in_its_test_build_alone() {
        let manifest = "[package]\nname = \"a\"\nedition = \"2024\"\n[lib]\nproc-macro = true\n";
        let text = "#![warn(clippy::missing_inline_in_public_items)]\npub fn a() {}\n#[cfg(not(test))]\npub fn b() {}\n";
        let of = |manifest: &str| found(&[("Cargo.toml", manifest), ("src/lib.rs", text)], Lint::MissingInlineInPublicItems);
        assert_eq!(of(manifest), at(&[2]));
        assert_eq!(of(&manifest.replace("proc-macro = true", "")), at(&[2, 4]));
    }

    #[test]
    fn what_a_macro_of_the_file_writes_is_exported_like_the_rest() {
        let lint = Lint::MissingInlineInPublicItems;
        let of = |text: &str| lines(text, lint);
        // Two calls, one place; and what each of them says of the name.
        let twice = "macro_rules! m { ($n:ident) => {\n pub fn $n() {}\n}; }\nmod a { m!(x); m!(y); }\n";
        assert_eq!(of(twice), at(&[]));
        assert_eq!(of(&format!("{twice}pub use a::x;\n")), at(&[2]));
        assert_eq!(of("macro_rules! m { ($($t:tt)*) => { $($t)* }; }\nm! {\n pub fn a() {}\n #[inline] pub fn b() {}\n}\n"), at(&[3]));
        // The attributes of the call, and of what the macro writes around it.
        let one = "macro_rules! m { () => {\n pub fn a() {}\n}; }\n";
        assert_eq!(of(&format!("{one}#[cfg(any())]\nm!();\n")), at(&[]));
        assert_eq!(of(&format!("{one}#[allow(clippy::missing_inline_in_public_items)]\nmod x {{ m!(); }}\npub use x::*;\n")), at(&[]));
        // What sets a level on the call says nothing of what it writes (real clippy 1.100.1, 2026-12-30).
        let quiet = "#[allow(clippy::missing_inline_in_public_items)]";
        assert_eq!(of(&format!("{one}{quiet}\nm!();\n")), at(&[2]));
        assert_eq!(of(&format!("{one}#[cfg_attr(all(), allow(clippy::missing_inline_in_public_items))]\nm!();\n")), at(&[2]));
        assert_eq!(of(&format!("{one}pub struct A;\nimpl A {{ {quiet} m!(); }}\n")), at(&[2]));
        assert_eq!(of(&format!("{one}macro_rules! o {{ () => {{ {quiet} m!(); }}; }}\no!();\n")), at(&[2]));
        let loud = format!("{one}#[warn(clippy::missing_inline_in_public_items)]\nm!();\n");
        assert_eq!(found(&[("src/lib.rs", &loud)], lint), at(&[]));
        assert_eq!(of("macro_rules! m { () => { pub mod x {\n pub fn a() {}\n} }; }\nm!();\n"), at(&[2]));
        assert_eq!(of("macro_rules! m { () => { mod x {\n pub fn a() {}\n} }; }\nm!();\n"), at(&[]));
        // In an `impl` and a trait, and by a call that another writes.
        assert_eq!(of(&format!("{one}pub struct A;\nimpl A {{ m!(); }}\n")), at(&[2]));
        assert_eq!(of(&format!("{one}struct A;\nimpl A {{ m!(); }}\n")), at(&[]));
        let nested = "macro_rules! n { () => { pub mod x { m!(); } }; }\nn!();\n";
        assert_eq!(of(&format!("{one}{nested}")), at(&[2]));
        assert_eq!(of(&format!("{one}{}", nested.replace("pub mod", "mod"))), at(&[]));
        assert_eq!(of("macro_rules! m { () => {\n fn a() {}\n}; }\npub trait T { m!(); }\ntrait P { m!(); }\n"), at(&[2]));
        // `Lint::gap`: one of a nested call with an argument in it.
        assert_eq!(of("macro_rules! n { ($n:ident) => {\n pub fn $n() {}\n}; }\nmacro_rules! m { () => { n!(x); }; }\nm!();\n"), at(&[]));
        // What it writes is there after what a glob gives before that, though that goes through an import (rustc 1.100.1, 2026-12-31).
        let globs = "mod a {\n pub fn a() {}\n}\nuse self::a as al;\npub use al::*;\nuse self::b::*;\n";
        assert_eq!(of(&format!("{one}mod b {{ m!(); }}\n{globs}")), at(&[6]));
        assert_eq!(of(&format!("{one}mod b {{ pub fn a() {{}} }}\n{globs}")), at(&[]));
        assert_eq!(of(&format!("macro_rules! m {{ () => {{\n mod b {{ pub fn a() {{}} }}\n}}; }}\nm!();\n{globs}")), at(&[6]));
        let glob = "macro_rules! m { () => {\n use self::b::*;\n}; }\nmod b { pub fn a() {} }\nm!();\n";
        assert_eq!(of(&format!("{glob}{}", globs.replace("use self::b::*;\n", ""))), at(&[7]));
        // A type that a macro writes is one that an `impl` can be for.
        assert_eq!(of("macro_rules! m { ($n:ident) => { pub struct $n; }; }\nm!(A);\nimpl A {\n pub fn a() {}\n}\n"), at(&[4]));
        assert_eq!(lines("macro_rules! m { ($n:ident) => {\n pub enum $n { X }\n}; }\nm!(A);\n", Lint::ExhaustiveEnums), at(&[2]));
    }

    /// An attribute that may be a macro may rewrite what a call under it writes, as it may what is written out there.
    #[test]
    fn what_a_macro_writes_under_an_attribute_macro_has_no_finding() {
        let lints = [Lint::MissingInlineInPublicItems, Lint::ExhaustiveEnums, Lint::ExhaustiveStructs];
        let of = |text: &str| lints.map(|lint| lines(text, lint));
        let all = "macro_rules! m { () => {\n pub fn a() {}\n pub enum E { X }\n pub struct S;\n}; }\n";
        let method = "macro_rules! m { () => {\n pub fn a() {}\n}; }\npub struct A(u8);\n";
        let outer = "macro_rules! o { () => { m!(); }; }\n";
        let none = [at(&[]), at(&[]), at(&[])];
        for (head, call) in [(all, "pub mod x { m!(); }"), (all, "m!();"), (method, "impl A { m!(); }")] {
            // One that the compiler has leaves it as it is.
            assert_eq!(of(&format!("{head}#[allow(dead_code)]\n{call}\n"))[0], at(&[2]), "{call}");
            assert_eq!(of(&format!("{head}#[usdt::provider]\n{call}\n")), none, "{call}");
        }
        assert_eq!(of(&format!("{method}impl A {{ #[usdt::provider] m!(); }}\n")), none);
        // A call that another macro writes, with the attribute on either.
        assert_eq!(of(&format!("{all}{outer}o!();\n")), [at(&[2]), at(&[3]), at(&[4])]);
        assert_eq!(of(&format!("{all}{outer}#[usdt::provider]\no!();\n")), none);
        assert_eq!(of(&format!("{all}{}o!();\n", outer.replace("m!()", "#[usdt::provider] m!()"))), none);
    }

    #[test]
    fn a_name_in_a_string_or_a_comment_turns_nothing_on() {
        use super::{may_name_one, names_one};
        let named = |text: &str| names_one(text, &crate::Config::default());
        assert!(
            named("#![cfg_attr(a, warn(\n    clippy::exhaustive_enums\n))]")
                && named("fn f() {\n    #[deny(clippy::restriction)]\n    {}\n}")
        );
        assert!(!may_name_one("// (clippy::absolute_paths)") && may_name_one("#[cfg_attr(feature = \"a\", warn(clippy::absolute_paths))]"));
        assert!(may_name_one("/*\n(clippy::absolute_paths) */") && !named("/*\n(clippy::absolute_paths) */"));
        assert!(!may_name_one("const A: &str = \"#![warn(clippy::absolute_paths)]\";") && !may_name_one("[\"clippy::absolute_paths\"]"));
    }

    #[test]
    fn an_attribute_turns_a_lint_on() {
        use crate::{Config, Level, lint_source};
        let mut config = Config::default();
        for &l in Lint::ALL {
            config.set(l, Level::Allow);
        }
        let count = |text: &str| lint_source(text, &config).len();
        assert_eq!(count("pub enum A { B }\n"), 0);
        assert_eq!(count("#![warn(clippy::exhaustive_enums)]\npub enum A { B }\n"), 1);
        assert_eq!(count("#[warn(clippy::exhaustive_enums)]\npub enum A { B }\npub enum C { D }\n"), 1);
    }
}
