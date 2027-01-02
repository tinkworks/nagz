//! What the names of an item and its parts say: `enum_variant_names`, `upper_case_acronyms` and, for a struct,
//! `manual_non_exhaustive`, which are ported from clippy 1.100.1's `item_name_repetitions.rs`, `upper_case_acronyms.rs` and
//! `manual_non_exhaustive.rs`. A finding here depends on what the crate exports, so an item makes its
//! [`Candidate`]s and [`crate::gated`] says when they are findings.
//!
//! [`module_inception`] is the one that reads the crate's modules.

use crate::gated::{Candidate, Via, When};
use crate::hidden::Hidden;
use crate::krate::Crate;
use crate::outline::{At, Attrs, Item, Vis};
use crate::source::{head_start, own_attrs};
use crate::syntax::uses::mentions::includes;
use crate::texts::Texts;
use crate::{Config, Finding, Lint};
use ra_ap_syntax::ast::{self, HasName, HasVisibility, VisibilityKind};
use ra_ap_syntax::{AstNode, NodeOrToken, SyntaxKind, SyntaxNode, SyntaxToken, TextSize};
use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};

/// `r#type` is the name `type`.
fn bare(name: &str) -> &str {
    name.strip_prefix("r#").unwrap_or(name)
}

pub(crate) fn candidates(item: &SyntaxNode, out: &mut Vec<Candidate>) {
    match item.kind() {
        SyntaxKind::ENUM => {
            if let Some(e) = ast::Enum::cast(item.clone()) {
                manual_non_exhaustive_enum(&e, out);
                enum_variant_names(&e, out);
                upper_case_acronyms_of_enum(&e, out);
            }
        }
        SyntaxKind::STRUCT => {
            if let Some(s) = ast::Struct::cast(item.clone()) {
                upper_case(item, s.name(), out);
                manual_non_exhaustive(&s, out);
            }
        }
        SyntaxKind::TRAIT => {
            if let Some(t) = ast::Trait::cast(item.clone()) {
                upper_case(item, t.name(), out);
            }
        }
        // An associated type, or one of an extern block, is no item of its own.
        SyntaxKind::TYPE_ALIAS
            if item.parent().is_some_and(|p| !matches!(p.kind(), SyntaxKind::ASSOC_ITEM_LIST | SyntaxKind::EXTERN_ITEM_LIST)) =>
        {
            if let Some(t) = ast::TypeAlias::cast(item.clone()) {
                upper_case(item, t.name(), out);
            }
        }
        _ => {}
    }
}

// --- clippy_utils::str_utils ---

/// Where a camel case word starts, as clippy's `camel_case_start_from_idx`: the byte offset of the start of the last word
/// that begins at or after `start`, and `s.len()` when there is none.
fn camel_case_start_from(s: &str, start_idx: usize) -> usize {
    let mut iter = s.char_indices().rev();
    match iter.next() {
        Some((_, first)) if first.is_lowercase() => {}
        _ => return s.len(),
    }
    let mut down = true;
    let mut last = s.len();
    for (byte_index, c) in iter {
        if byte_index < start_idx {
            break;
        }
        if down {
            if c.is_uppercase() {
                down = false;
                last = byte_index;
            } else if !c.is_lowercase() {
                return last;
            }
        } else if c.is_lowercase() {
            down = true;
        } else if c.is_uppercase() {
            last = byte_index;
        } else {
            return last;
        }
    }
    last
}

/// clippy's `camel_case_split`: `FooBar` is `Foo` and `Bar`.
fn camel_case_split(s: &str) -> Vec<&str> {
    let mut offsets = Vec::new();
    let mut at = camel_case_start_from(s, 0);
    while at < s.len() {
        offsets.push(at);
        at = camel_case_start_from(s, at + 1);
    }
    offsets.push(at);
    if offsets[0] != 0 {
        offsets.insert(0, 0);
    }
    offsets.windows(2).map(|w| &s[w[0]..w[1]]).collect()
}

/// How many characters at the start of `a` are the start of `b`.
fn count_match_start(a: &str, b: &str) -> usize {
    a.chars().zip(b.chars()).take_while(|(x, y)| x == y).count()
}

/// How many characters at the end of `a` are the end of `b`.
fn count_match_end(a: &str, b: &str) -> usize {
    a.chars().rev().zip(b.chars().rev()).take_while(|(x, y)| x == y).count()
}

// --- enum_variant_names ---

fn enum_variant_names(e: &ast::Enum, out: &mut Vec<Candidate>) {
    let variants: Vec<ast::Variant> = e.variant_list().into_iter().flat_map(|l| l.variants()).collect();
    let Some(item_name) = e.name().map(|n| bare(n.text()).to_string()) else { return };
    let when = When::Variants(variants.len());
    let item_chars = item_name.chars().count();
    for variant in &variants {
        let Some(name) = variant.name() else { continue };
        let name = bare(name.text()).to_string();
        let tuple_path = tuple_path_matches(&name, variant);
        let start = head_start(variant.syntax());
        if count_match_start(&item_name, &name) == item_chars
            && name.chars().nth(item_chars).is_some_and(|c| !c.is_lowercase())
            && name.chars().nth(item_chars + 1).is_some_and(|c| !c.is_numeric())
            && !tuple_path
        {
            let message = "variant name starts with the enum's name".to_string();
            out.push(Candidate {
                lint: Lint::EnumVariantNames,
                node: variant.syntax().clone(),
                start,
                message,
                when,
                via: Via::Item,
                traits: Vec::new(),
                hides: Vec::new(),
                asks: None,
                unbuilt: None,
                spare: true,
            });
        }
        if count_match_end(&item_name, &name) == item_chars && !tuple_path {
            let message = "variant name ends with the enum's name".to_string();
            out.push(Candidate {
                lint: Lint::EnumVariantNames,
                node: variant.syntax().clone(),
                start,
                message,
                when,
                via: Via::Item,
                traits: Vec::new(),
                hides: Vec::new(),
                asks: None,
                unbuilt: None,
                spare: true,
            });
        }
    }
    if let Some(message) = common_affix(&variants) {
        out.push(Candidate {
            lint: Lint::EnumVariantNames,
            node: e.syntax().clone(),
            start: head_start(e.syntax()),
            message,
            when,
            via: Via::Item,
            traits: Vec::new(),
            hides: Vec::new(),
            asks: None,
            unbuilt: None,
            spare: true,
        });
    }
}

/// `Foo(a::Foo)`: a tuple variant of one field whose type has the variant's name in its path.
fn tuple_path_matches(name: &str, variant: &ast::Variant) -> bool {
    let Some(ast::FieldList::TupleFieldList(fields)) = variant.field_list() else { return false };
    let mut fields = fields.fields();
    let (Some(field), None) = (fields.next(), fields.next()) else { return false };
    let Some(ast::Type::PathType(ty)) = field.ty() else { return false };
    std::iter::successors(ty.path(), ast::Path::qualifier)
        .any(|p| p.segment().and_then(|s| s.name_ref()).is_some_and(|n| bare(n.text()) == name))
}

/// `all variants have the same prefix`: what the variants' names share at their start or their end.
fn common_affix(variants: &[ast::Variant]) -> Option<String> {
    let names: Vec<String> = variants.iter().map(|v| v.name().map_or_default(|n| bare(n.text()).to_string())).collect();
    let first = names.first()?;
    let mut pre: Vec<&str> = camel_case_split(first);
    let mut post: Vec<&str> = pre.iter().rev().copied().collect();
    for name in &names {
        let split = camel_case_split(name);
        if split.len() == 1 {
            return None;
        }
        pre = pre.iter().zip(&split).take_while(|(a, b)| a == b).map(|(a, _)| *a).collect();
        post = post.iter().zip(split.iter().rev()).take_while(|(a, b)| a == b).map(|(a, _)| *a).collect();
    }
    let no_extra = pre.iter().all(|p| p.is_empty() || *p == "_");
    let (what, value) = match (no_extra, post.is_empty()) {
        (true, true) => return None,
        (false, _) => ("pre", pre.join("")),
        (true, false) => {
            post.reverse();
            ("post", post.join(""))
        }
    };
    Some(format!("all variants have the same {what}fix: `{value}`"))
}

// --- upper_case_acronyms ---

/// Is there a run of exactly two capitals at the end, or three anywhere?
fn contains_acronym(s: &str) -> bool {
    let mut count = 0;
    for c in s.chars() {
        if c.is_ascii_uppercase() {
            count += 1;
            if count == 3 {
                return true;
            }
        } else {
            count = 0;
        }
    }
    count == 2
}

/// The candidates for one name: one that is all capitals is one always, and one with an acronym in it, when aggressive.
fn upper_case_name(node: &SyntaxNode, name: &ast::Name, out: &mut Vec<Candidate>) {
    let s = bare(name.text());
    let when = if s.len() > 2 && s.bytes().all(|c| c.is_ascii_uppercase()) {
        When::Always
    } else {
        let unprefixed = s.trim_start_matches('_');
        if unprefixed.starts_with(|c: char| c.is_ascii_uppercase()) && contains_acronym(unprefixed) {
            When::Aggressive
        } else {
            return;
        }
    };
    let message = format!("name `{s}` contains a capitalized acronym");
    out.push(Candidate {
        lint: Lint::UpperCaseAcronyms,
        node: node.clone(),
        start: name.syntax().text_range().start(),
        message,
        when,
        via: Via::Item,
        traits: Vec::new(),
        hides: Vec::new(),
        asks: None,
        unbuilt: None,
        spare: true,
    });
}

fn upper_case(item: &SyntaxNode, name: Option<ast::Name>, out: &mut Vec<Candidate>) {
    if let Some(name) = name {
        upper_case_name(item, &name, out);
    }
}

fn upper_case_acronyms_of_enum(e: &ast::Enum, out: &mut Vec<Candidate>) {
    upper_case(e.syntax(), e.name(), out);
    for variant in e.variant_list().into_iter().flat_map(|l| l.variants()) {
        upper_case(variant.syntax(), variant.name(), out);
    }
}

// --- manual_non_exhaustive ---

/// `pub struct S { pub a: u8, _private: () }`: of its fields, one is not `pub` and has the type `()`. Only an exported
/// struct is a finding. The enum form is [`manual_non_exhaustive_enum`].
fn manual_non_exhaustive(s: &ast::Struct, out: &mut Vec<Candidate>) {
    let (count, private): (usize, Vec<Option<ast::Type>>) = match s.field_list() {
        Some(ast::FieldList::RecordFieldList(l)) => {
            let fields: Vec<_> = l.fields().collect();
            (fields.len(), fields.iter().filter(|f| !is_pub(*f)).map(ast::RecordField::ty).collect())
        }
        Some(ast::FieldList::TupleFieldList(l)) => {
            let fields: Vec<_> = l.fields().collect();
            (fields.len(), fields.iter().filter(|f| !is_pub(*f)).map(ast::TupleField::ty).collect())
        }
        None => return,
    };
    let [Some(ast::Type::TupleType(unit))] = private.as_slice() else { return };
    if count > 1 && unit.fields().next().is_none() {
        let message = "this seems like a manual implementation of the non-exhaustive pattern".to_string();
        out.push(Candidate {
            lint: Lint::ManualNonExhaustive,
            node: s.syntax().clone(),
            start: head_start(s.syntax()),
            message,
            when: When::NonExhaustive,
            via: Via::Item,
            traits: Vec::new(),
            hides: Vec::new(),
            asks: None,
            unbuilt: None,
            spare: false,
        });
    }
}

/// What the derives on an enum build of it: `Clone` (not beside `Copy`, which it copies) and every derive that isn't
/// std's, whose code may build any variant.
fn derives_build_variants(e: &ast::Enum) -> bool {
    let derives: Vec<String> = own_attrs(e.syntax())
        .filter_map(|a| a.strip_prefix("derive(").and_then(|d| d.strip_suffix(')')).map(str::to_string))
        .flat_map(|d| crate::cfg::split(&d).into_iter().map(str::to_string).collect::<Vec<_>>())
        .collect();
    let has = |name: &str| derives.iter().any(|d| d == name || d.ends_with(&format!("::{name}")));
    let others = derives.iter().any(|d| {
        !matches!(
            d.rsplit("::").next().unwrap_or(d),
            "Debug" | "PartialEq" | "Eq" | "Hash" | "PartialOrd" | "Ord" | "Copy" | "Clone" | "Default"
        )
    });
    others || (has("Clone") && !has("Copy"))
}

/// `pub enum E { A, B, #[doc(hidden)] __Nonexhaustive }`, when nothing builds the hidden variant: it is `#[non_exhaustive]`
/// in all but name. Only an exported enum is a finding.
fn manual_non_exhaustive_enum(e: &ast::Enum, out: &mut Vec<Candidate>) {
    let variants: Vec<ast::Variant> = e.variant_list().into_iter().flat_map(|l| l.variants()).collect();
    // A `cfg_attr` that may give it `non_exhaustive` leaves it unsettled, like one that gives or takes `doc(hidden)`.
    let may_gain = |a: &str| a.starts_with("cfg_attr(") && a.contains("non_exhaustive");
    if variants.len() < 2 || own_attrs(e.syntax()).any(|a| a == "non_exhaustive" || may_gain(&a)) || derives_build_variants(e) {
        return;
    }
    let hidden: Vec<&ast::Variant> =
        variants.iter().filter(|v| v.field_list().is_none() && own_attrs(v.syntax()).any(|a| is_doc_hidden(&a))).collect();
    let [variant] = hidden.as_slice() else { return };
    let (Some(name), Some(variant_name)) = (e.name(), variant.name()) else { return };
    // An attribute that may give or take `doc(hidden)` or `non_exhaustive` under a `cfg` leaves it unsettled.
    if variants.iter().any(|v| own_attrs(v.syntax()).any(|a| a.starts_with("cfg_attr(") && a.contains("doc"))) {
        return;
    }
    out.push(Candidate {
        lint: Lint::ManualNonExhaustive,
        node: e.syntax().clone(),
        start: head_start(e.syntax()),
        message: "this seems like a manual implementation of the non-exhaustive pattern".to_string(),
        when: When::NonExhaustive,
        via: Via::Item,
        traits: Vec::new(),
        hides: Vec::new(),
        asks: None,
        unbuilt: Some((bare(name.text()).to_string(), bare(variant_name.text()).to_string())),
        spare: false,
    });
}

/// `doc(hidden)`, alone or with other words in the list: `doc(hidden,alias="q")`.
fn is_doc_hidden(attr: &str) -> bool {
    attr.strip_prefix("doc(").and_then(|a| a.strip_suffix(')')).is_some_and(|list| crate::cfg::split(list).contains(&"hidden"))
}

/// Does some code of the crate build the variant `variant` of `enumeration`: a path of an expression that ends in it and
/// begins at the enum (or at nothing, for one imported), or anything a macro has that may? A pattern, `Self::V` and a
/// type alias's path don't, as clippy's lint has it.
///
/// `hidden` are the files that the crate's macros may load ([`crate::hidden`]); when they can't be told, one may build it, and so may one that an
/// `include!` loads.
pub(crate) fn is_built(krate: &Crate<'_>, enumeration: &str, variant: &str, hidden: Option<&Hidden>, texts: &Texts<'_>) -> bool {
    // A file that isn't there may build it: one that git ignores, and that a build writes.
    let Some(hidden) = hidden.filter(|_| !krate.lacks_a_file(false)) else { return true };
    // The build without `cfg(test)` is one of those clippy looks at, so code that only tests have builds nothing.
    let own: BTreeSet<&Path> = krate.modules.iter().filter(|m| !m.attrs.test).map(|m| m.file).collect();
    built_in(own, variant, texts).has(enumeration) || hidden.beside.iter().any(|b| b.built(variant, texts).has(enumeration))
}

/// The enums of which some code builds a variant of one name.
#[derive(Default)]
pub(crate) struct Built {
    /// Of any enum: by the variant's name alone, in a macro, or in a file that an `include!` loads.
    any: bool,
    enums: HashSet<String>,
}

impl Built {
    fn has(&self, enumeration: &str) -> bool {
        self.any || self.enums.contains(enumeration)
    }
}

/// The enums of which a file of `files` builds a variant `variant`.
pub(crate) fn built_in<'p>(files: impl IntoIterator<Item = &'p Path>, variant: &str, texts: &Texts<'_>) -> Built {
    let mut built = Built::default();
    for text in files.into_iter().map(|f| texts.read(f)) {
        let Some(text) = text else { return Built { any: true, ..built } };
        if !text.contains(variant) && !includes(&text) {
            continue;
        }
        let Some(file) = crate::nesting::tree(&text) else { return Built { any: true, ..built } };
        for token in file.syntax().descendants_with_tokens().filter_map(NodeOrToken::into_token).filter(|t| t.kind() == SyntaxKind::IDENT) {
            match (bare(token.text()) == variant).then(|| builds(&token)).flatten() {
                Some(Builds::Of(enumeration)) => drop(built.enums.insert(enumeration)),
                Some(Builds::Any) => built.any = true,
                None => built.any |= loads_code(&token),
            }
            if built.any {
                return built;
            }
        }
    }
    built
}

/// Is `token` the name in an `include!`, whose file may build anything, or in a `use` that gives it another name?
fn loads_code(token: &SyntaxToken) -> bool {
    let next = || std::iter::successors(token.next_token(), SyntaxToken::next_token).find(|t| !t.kind().is_trivia());
    bare(token.text()) == "include"
        && next().is_some_and(|t| matches!(t.kind(), SyntaxKind::BANG | SyntaxKind::AS_KW))
        && !token.parent_ancestors().any(|a| own_attrs(&a).any(|attr| crate::source::needs_test(&attr)))
}

/// Which enum's variant a name builds.
enum Builds {
    Any,
    Of(String),
}

/// Can the identifier `token`, which is the name of a variant, build it, and of which enum?
fn builds(token: &SyntaxToken) -> Option<Builds> {
    let ancestors: Vec<SyntaxNode> = token.parent_ancestors().collect();
    if ancestors.iter().any(|a| own_attrs(a).any(|attr| crate::source::needs_test(&attr))) {
        return None;
    }
    let kinds: Vec<SyntaxKind> = ancestors.iter().map(SyntaxNode::kind).collect();
    // Its own definition, and a pattern, build nothing.
    if kinds.contains(&SyntaxKind::VARIANT) || kinds.iter().any(|k| ast::Pat::can_cast(*k)) {
        return None;
    }
    // What a macro has may be anything.
    if kinds.contains(&SyntaxKind::TOKEN_TREE) {
        return Some(Builds::Any);
    }
    if let Some(tree) = ancestors.iter().find_map(|n| ast::UseTree::cast(n.clone())) {
        // An import that gives it another name is used by that name.
        return tree.rename().map(|_| Builds::Any);
    }
    let path = ancestors.iter().find_map(|n| ast::Path::cast(n.clone()))?;
    if !kinds.contains(&SyntaxKind::PATH_EXPR) {
        return None;
    }
    // `E::V` or an imported `V`; `Self::V` and `Alias::V` aren't resolved paths.
    match path.qualifier().and_then(|q| q.segment()).and_then(|s| s.name_ref()) {
        None => Some(Builds::Any),
        Some(q) => Some(Builds::Of(bare(q.text()).to_string())),
    }
}

fn is_pub(field: &impl HasVisibility) -> bool {
    matches!(field.visibility().map(|v| v.kind()), Some(VisibilityKind::Pub))
}

// --- module_inception ---

const INCEPTION: &str = "module has the same name as its containing module";

/// Is a module `name` a finding in the module `parent`?
pub(crate) fn is_a_finding_in(krate: &Crate<'_>, parent: usize, name: &str, config: &Config) -> bool {
    let module = &krate.modules[parent];
    let may_be = parent != 0 && !module.block && module.name == name;
    may_be && (!config.items.allow_private_module_inception || is_public(krate, parent))
}

/// The module `node` that a macro's call gives: a finding where the module that it is in has its name, which only the crate knows.
pub(crate) fn inception_by_a_call(node: &SyntaxNode, out: &mut Vec<Candidate>) {
    let Some(name) = ast::Module::cast(node.clone()).and_then(|m| m.name()) else { return };
    let via = Via::InOneNamed(bare(name.text()).to_string());
    out.push(Candidate {
        lint: Lint::ModuleInception,
        node: node.clone(),
        start: head_start(node),
        message: INCEPTION.into(),
        when: When::Always,
        via,
        traits: Vec::new(),
        hides: Vec::new(),
        asks: None,
        unbuilt: None,
        spare: true,
    });
}

/// Every `mod a { mod a {} }` of a crate: a module that has the name of the one it is in. The outer one is not the root
/// and not a block, and is `pub` unless `allow-private-module-inception` says a private one is fine.
pub(crate) fn module_inception(krate: &Crate<'_>, config: &Config, out: &mut Vec<(PathBuf, Finding)>) {
    for (parent, module) in krate.modules.iter().enumerate() {
        if module.name.is_empty() || !is_a_finding_in(krate, parent, module.name, config) {
            continue;
        }
        for (i, item) in module.items.iter().enumerate() {
            let Item::Mod(m) = item else { continue };
            if bare(&m.name) != module.name {
                continue;
            }
            for &child in module.children.get(&i).into_iter().flatten() {
                let child = &krate.modules[child];
                let levels = crate::gated::levels_of(krate, config, Lint::ModuleInception, child, &Attrs::default());
                let At { line, column } = m.head;
                crate::work::found(Lint::ModuleInception);
                out.extend(levels.into_iter().map(|level| {
                    (
                        module.file.to_path_buf(),
                        Finding { lint: Lint::ModuleInception, level, line, column, message: INCEPTION.into(), suggestion: None },
                    )
                }));
            }
        }
    }
}

/// A module in a function's body that has the name of the one it is in, which the outline of its file doesn't hold.
pub(crate) fn inception_in_a_body(node: &SyntaxNode, config: &Config, sink: &mut dyn FnMut(Lint, &SyntaxNode, TextSize, String)) {
    let Some(inner) = ast::Module::cast(node.clone()).filter(|_| !crate::gated::in_modules(node)) else { return };
    let Some(outer) = node.parent().filter(|p| p.kind() == SyntaxKind::ITEM_LIST).and_then(|l| l.parent()).and_then(ast::Module::cast)
    else {
        return;
    };
    let (Some(a), Some(b)) = (inner.name(), outer.name()) else { return };
    let private_ok = config.items.allow_private_module_inception && !is_pub(&outer);
    if bare(a.text()) == bare(b.text()) && !private_ok {
        sink(Lint::ModuleInception, node, head_start(node), INCEPTION.into());
    }
}

/// Is the module `m` declared `pub`? The root is.
pub(crate) fn is_public(krate: &Crate<'_>, m: usize) -> bool {
    let Some(parent) = krate.modules[m].parent else { return true };
    krate.modules[parent]
        .children
        .iter()
        .filter(|(_, mods)| mods.contains(&m))
        .any(|(i, _)| matches!(&krate.modules[parent].items[*i], Item::Mod(decl) if decl.vis == Vis::Public))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crate_lints::tests::found as in_files;
    use crate::{Config, lint_source};

    fn with(toml: &str) -> Config {
        let mut config = Config::default();
        config.apply_clippy_toml(toml).expect("valid");
        config
    }

    fn lines(lint: Lint, text: &str, config: &Config) -> Vec<u32> {
        lint_source(text, config).into_iter().filter(|f| f.lint == lint).map(|f| f.line).collect()
    }

    #[test]
    fn the_threshold_is_the_number_of_variants_that_makes_a_look() {
        let text = "enum E {\n    FooAlpha,\n    FooBeta,\n}\n";
        assert_eq!(lines(Lint::EnumVariantNames, text, &Config::default()), [0; 0]);
        assert_eq!(lines(Lint::EnumVariantNames, text, &with("enum-variant-name-threshold = 2")), [1]);
        assert_eq!(lines(Lint::EnumVariantNames, text, &with("enum-variant-name-threshold = 3")), [0; 0]);
    }

    #[test]
    fn an_exported_enum_is_left_alone_unless_the_option_is_off() {
        let text = "pub enum E {\n    FooAlpha,\n    FooBeta,\n    FooGamma,\n}\nenum P {\n    BarAlpha,\n    BarBeta,\n    BarGamma,\n}\n";
        assert_eq!(lines(Lint::EnumVariantNames, text, &Config::default()), [6]);
        assert_eq!(lines(Lint::EnumVariantNames, text, &with("avoid-breaking-exported-api = false")), [1, 6]);
    }

    #[test]
    fn acronyms_in_the_middle_are_for_the_aggressive_option() {
        let text = "struct HttpRequestID;\nstruct HTTP;\nstruct Ab;\nstruct _XMLThing;\nenum E { OK, ABc }\n";
        assert_eq!(lines(Lint::UpperCaseAcronyms, text, &Config::default()), [2]);
        assert_eq!(lines(Lint::UpperCaseAcronyms, text, &with("upper-case-acronyms-aggressive = true")), [1, 2, 4, 5]);
    }

    #[test]
    fn a_manual_non_exhaustive_struct_needs_a_rust_that_has_the_attribute() {
        let text = "pub struct S {\n    pub a: u8,\n    _p: (),\n}\n";
        assert_eq!(lines(Lint::ManualNonExhaustive, text, &Config::default()), [1]);
        assert_eq!(lines(Lint::ManualNonExhaustive, text, &with("msrv = \"1.39\"")), [0; 0]);
        assert_eq!(lines(Lint::ManualNonExhaustive, text, &with("msrv = \"1.40\"")), [1]);
    }

    /// A name under a `cfg` hides what the glob gives in the builds that have it: whether the struct is exported isn't
    /// proven either way, so it has no finding (names.rs exports it, for `missing_safety_doc`).
    #[test]
    fn a_struct_that_a_name_under_a_cfg_may_hide_is_not_known_to_be_exported() {
        let inner = "mod inner {\n    pub struct S {\n        pub a: u8,\n        _p: (),\n    }\n}\n";
        let hidden = format!("{inner}pub mod outer {{\n    pub use super::inner::*;\n    #[cfg(unix)]\n    pub struct S;\n}}\n");
        assert_eq!(lines(Lint::ManualNonExhaustive, &hidden, &Config::default()), [0; 0]);
        let plain = format!("{inner}pub mod outer {{\n    pub use super::inner::*;\n}}\n");
        assert_eq!(lines(Lint::ManualNonExhaustive, &plain, &Config::default()), [2]);
    }

    /// A run for the builds here knows which of them has the name that hides the glob's: clippy 1.100.1 reports the struct where one
    /// exports it, and the enum where one doesn't (`cargo clippy --all-targets`, on Linux, 2026-12-25).
    #[test]
    fn what_a_name_under_a_cfg_hides_is_known_in_the_builds_here() {
        let (off, here) = if cfg!(windows) { ("unix", "windows") } else { ("windows", "unix") };
        let mut config = Config::default();
        config.only_built = true;
        config.features.insert("on".into());
        let of =
            |lint: Lint, item: &str, rest: &str, config: &Config| lines(lint, &format!("mod inner {{\npub {item}\n}}\n{rest}\n"), config);
        let exported = |rest: &str, config: &Config| of(Lint::ManualNonExhaustive, "struct E { pub a: u8, _p: () }", rest, config) == [2];
        let private =
            |rest: &str, config: &Config| of(Lint::EnumVariantNames, "enum E { FooAlpha, FooBeta, FooGamma }", rest, config) == [2];
        let hides = |cfg: &str| format!("pub use inner::*;\n#[cfg({cfg})] struct E;");
        for (cfg, some_exports, some_does_not) in [
            (here, false, true),
            (off, true, false),
            ("feature = \"on\"", false, true),
            ("feature = \"off\"", true, false),
            // One of the two builds of a library has each of these.
            ("test", true, true),
            ("not(test)", true, true),
            ("debug_assertions", false, false),
        ] {
            assert_eq!((exported(&hides(cfg), &config), private(&hides(cfg), &config)), (some_exports, some_does_not), "{cfg}");
        }
        // The glob itself may be off, and so may the file or module that hides or exports.
        let glob = format!("#[cfg({off})] pub use inner::*;\n#[cfg({off})] struct E;");
        assert_eq!((exported(&glob, &config), private(&glob, &config)), (false, true));
        let by_file = format!("pub use inner::*;\n#[cfg({off})] pub use b::E;\nmod b {{ #![cfg({off})] pub struct E; }}");
        assert_eq!((exported(&by_file, &config), private(&by_file, &config)), (true, false));
        // What may not be there doesn't surely export: a glob or a module under a `cfg` that isn't known, as `has_x` where a build
        // script may set it.
        config.features.insert(crate::cfg::ANY_NAME.into());
        for unknown in ["not(debug_assertions)", "has_x"] {
            let hidden = format!("pub use super::inner::*; #[cfg({off})] struct E;");
            for text in [
                format!("#[cfg({unknown})] pub use inner::*;\n#[cfg({off})] struct E;"),
                format!("#[cfg({unknown})] pub mod out {{ {hidden} }}"),
                format!("mod out {{ {hidden} }}\n#[cfg({unknown})] pub use out::*;"),
                // One build has the glob's, and the other one the module's: neither is sure.
                format!("pub use inner::*;\n#[cfg({unknown})] struct E;\n#[cfg({unknown})] pub mod out {{ {hidden} }}"),
            ] {
                assert_eq!((exported(&text, &config), private(&text, &config)), (false, false), "{text}");
            }
            // Where a module that is there exports it too, it is sure.
            let both = format!("#[cfg({unknown})] pub use inner::*;\n#[cfg({off})] struct E;\npub mod out {{ {hidden} }}");
            assert_eq!((exported(&both, &config), private(&both, &config)), (true, false), "{both}");
        }
        config.features.remove(crate::cfg::ANY_NAME);
        // What a macro may export stays unknown.
        let by_macro = format!("{}\nm! {{ pub use inner::E; }}", hides(here));
        assert_eq!((exported(&by_macro, &config), private(&by_macro, &config)), (false, false));
        // With `check-cfg-off` the run is for no build.
        assert_eq!((exported(&hides(off), &Config::default()), private(&hides(here), &Config::default())), (false, false));
    }

    /// Clippy reports an exported item too when `avoid-breaking-exported-api` is off, so there is nothing to know.
    #[test]
    fn whether_an_enum_is_exported_does_not_matter_with_the_option_off() {
        let text = "mod inner {\n    pub enum E {\n        FooAlpha,\n        FooBeta,\n        FooGamma,\n    }\n}\npub use inner::*;\n#[cfg(debug_assertions)]\nstruct E;\n";
        assert_eq!(lines(Lint::EnumVariantNames, text, &Config::default()), [0; 0]);
        assert_eq!(lines(Lint::EnumVariantNames, text, &with("avoid-breaking-exported-api = false")), [2]);
    }

    #[test]
    fn a_variant_that_only_tests_build_is_not_built() {
        let head = "pub enum E {\n    A,\n    #[doc(hidden)]\n    __Hidden,\n}\n";
        assert_eq!(lines(Lint::ManualNonExhaustive, &format!("{head}fn f() -> E {{ E::__Hidden }}\n"), &Config::default()), [0; 0]);
        let test = format!("{head}#[cfg(test)]\nmod tests {{ fn f() -> super::E {{ super::E::__Hidden }} }}\n");
        assert_eq!(lines(Lint::ManualNonExhaustive, &test, &Config::default()), [1]);
    }

    #[test]
    fn a_variant_built_in_a_module_that_a_macro_declares_is_built() {
        // As real clippy 1.100.1 has it: `cfg_rt! { mod rt; }` and `modules!(rt)` load a file as any `mod` does.
        let head = "pub enum E {\n    A,\n    #[doc(hidden)]\n    __Hidden,\n}\n";
        let of = |macros: &str, rt: &str| {
            let lib = format!("{head}{macros}");
            in_files(&[("src/lib.rs", &lib), ("src/rt.rs", rt)], Lint::ManualNonExhaustive)
        };
        let built = "pub fn h() -> crate::E { crate::E::__Hidden }\n";
        for macros in ["cfg_rt! { mod rt; }\n", "macro_rules! modules { ($n:ident) => { mod $n; } }\nmodules!(rt);\n"] {
            assert_eq!(of(macros, built), [""; 0], "{macros}");
            assert_eq!(of(macros, ""), ["src/lib.rs:1"], "{macros}");
        }
    }

    #[test]
    fn a_variant_that_an_included_file_may_build_is_built() {
        // As real clippy 1.100.1 has it, with a file that builds the variant (2026-12-22).
        let head = "pub enum E {\n    A,\n    #[doc(hidden)]\n    __Hidden,\n}\n";
        let of = |more: &str| {
            let lib = format!("{head}pub mod o;\n{more}");
            in_files(&[("src/lib.rs", &lib), ("src/o.rs", ""), ("src/x.in", "E::__Hidden")], Lint::ManualNonExhaustive).len()
        };
        for built in [
            "pub fn b() -> E { include!(\"x.in\") }\n",
            "pub fn b() -> E { std::include ! (\"x.in\") }\n",
            "macro_rules! inc { ($f:expr) => { include!($f) } }\npub fn b() -> E { inc!(\"x.in\") }\n",
            "use std::include as inc;\npub fn b() -> E { inc!(\"x.in\") }\n",
            "use std::r#include as inc;\npub fn b() -> E { inc!(\"x.in\") }\n",
            "pub fn b() -> E { include /* c */ !(\"x.in\") }\n",
            "pub fn b() -> E { #[path = \"rt.rs\"] mod a; a::b() }\n",
        ] {
            assert_eq!(of(built), 0, "{built}");
        }
        for not in
            ["#[cfg(test)]\nfn b() -> E { include!(\"x.in\") }\n", "// include!(\"x.in\")\n", "const X: &str = include_str!(\"x.in\");\n"]
        {
            assert_eq!(of(not), 1, "{not}");
        }
    }

    #[test]
    fn a_module_that_tests_load_and_a_macro_may_load_without_them_builds() {
        let head = "pub enum E {\n    A,\n    #[doc(hidden)]\n    __Hidden,\n}\n#[cfg(test)]\nmod rt;\n";
        let of = |more: &str| {
            let lib = format!("{head}{more}");
            in_files(&[("src/lib.rs", &lib), ("src/rt.rs", "pub fn h() -> crate::E { crate::E::__Hidden }\n")], Lint::ManualNonExhaustive)
                .len()
        };
        // Clippy reports the second, whose macro loads nothing: nagz doesn't guess that.
        assert_eq!((of("cfg_x! { #[cfg(not(test))] mod rt; }\n"), of("cfg_x! { fn g() {} }\n"), of("")), (0, 0, 1));
    }

    /// To parse the files beside each program again for its enum took 5.6 s for 1,200 programs (2026-12-22).
    #[test]
    fn the_files_beside_many_crates_are_asked_once_for_a_variant() {
        let bin = |i: usize| {
            (
                format!("src/bin/p{i}.rs"),
                format!("x::all!();\nmod m {{ pub enum E{i} {{ A, #[doc(hidden)] __H }} }}\npub use m::E{i};\nfn main() {{}}\n"),
            )
        };
        let files: Vec<_> = (0..2).map(bin).collect();
        let files = files.iter().map(|(p, t)| (PathBuf::from(p), t.clone().into_bytes()));
        let (memory, dir) = (crate::Memory::new(files), Path::new("src/bin"));
        let texts = Texts::new(&memory, None);
        let tree = crate::hidden::Tree::new(&memory, &texts);
        let [one, two] = [(); 2].map(|()| tree.beside(dir).built("__H", &texts));
        assert!(std::sync::Arc::ptr_eq(&one, &two) && !one.has("E0"));
        assert!(
            built_in(
                [Path::new("a.rs")],
                "__H",
                &Texts::new(&crate::Memory::new([("a.rs".into(), b"fn f() { E1::__H; }".to_vec())]), None)
            )
            .has("E1")
        );
    }

    /// proptest 1.12.0 has this: the build without tests has no `include!`, and clippy 1.100.1 reports the variant there.
    #[test]
    fn a_macro_that_only_tests_have_hides_nothing() {
        let lib = "pub enum E {\n    A,\n    #[doc(hidden)]\n    __Hidden,\n}\n#[cfg(test)]\nmod t {\n    include!(\"x.rs\");\n}\n";
        let of = |lib: &str| in_files(&[("src/lib.rs", lib), ("src/x.rs", "")], Lint::ManualNonExhaustive);
        assert_eq!(of(lib), ["src/lib.rs:1"]);
        assert_eq!(of(&lib.replace("#[cfg(test)]", "")), [""; 0]);
    }

    #[test]
    fn a_variant_built_under_a_macro_s_attribute_is_built() {
        let head = "pub enum E {\n    A,\n    #[doc(hidden)]\n    __Hidden,\n}\n";
        let built = format!("{head}#[instrument]\nfn f() -> E {{ E::__Hidden }}\n");
        assert_eq!(lines(Lint::ManualNonExhaustive, &built, &Config::default()), [0; 0]);
    }

    #[test]
    fn a_hidden_variant_may_have_other_words_and_the_enum_may_gain_the_attribute() {
        let of = |attrs: &str, variant: &str| format!("{attrs}pub enum E {{\n    A,\n    {variant}\n    __Hidden,\n}}\n");
        let found = |text: &str| lines(Lint::ManualNonExhaustive, text, &Config::default());
        assert_eq!(found(&of("", "#[doc(hidden, alias = \"q\")]")), [1]);
        assert_eq!(found(&of("", "#[doc(alias = \"q\")]")), [0; 0]);
        assert_eq!(found(&of("#[cfg_attr(docsrs, non_exhaustive)]\n", "#[doc(hidden)]")), [0; 0]);
    }

    #[test]
    fn a_module_in_a_private_one_is_fine_if_the_option_says_so() {
        let text = "mod a {\n    mod a {}\n}\npub mod b {\n    mod b {}\n}\n";
        assert_eq!(lines(Lint::ModuleInception, text, &Config::default()), [2, 5]);
        assert_eq!(lines(Lint::ModuleInception, text, &with("allow-private-module-inception = true")), [5]);
    }

    #[test]
    fn what_a_file_loads_is_in_the_module_of_its_name() {
        let files =
            [("src/lib.rs", "mod a;\npub mod b;\n"), ("src/a.rs", "mod a {}\n"), ("src/b/mod.rs", "pub mod b;\n"), ("src/b/b.rs", "")];
        assert_eq!(in_files(&files, Lint::ModuleInception), ["src/a.rs:1", "src/b/mod.rs:1"]);
    }

    #[test]
    fn a_pub_item_is_exported_through_the_crate_s_other_files() {
        let enumeration = "enum E {\n    FooAlpha,\n    FooBeta,\n    FooGamma,\n}\n";
        let of = |lib: &str| {
            let a = format!("pub {enumeration}");
            in_files(&[("src/lib.rs", lib), ("src/a.rs", &a)], Lint::EnumVariantNames)
        };
        assert_eq!(of("mod a;\n"), ["src/a.rs:1"]);
        assert_eq!(of("pub mod a;\n"), [""; 0]);
        assert_eq!(of("mod a;\npub use a::E;\n"), [""; 0]);
        assert_eq!(of("mod a;\npub use a::E as F;\n"), [""; 0]);
        assert_eq!(of("mod a;\nuse a::E;\n"), ["src/a.rs:1"]);
    }

    #[test]
    fn a_name_is_split_where_a_capital_starts_a_word() {
        assert_eq!(camel_case_split("FooBar"), ["Foo", "Bar"]);
        assert_eq!(camel_case_split("FooBarBaz"), ["Foo", "Bar", "Baz"]);
        assert_eq!(camel_case_split("Foo"), ["Foo"]);
        // As clippy has it: a capital at the end makes the name one word, and a run of them is a word each.
        assert_eq!(camel_case_split("HTTPRequest"), ["H", "T", "T", "P", "Request"]);
        assert_eq!(camel_case_split("FooHTTP"), ["FooHTTP"]);
        assert_eq!(camel_case_split("Foo1Bar"), ["Foo1", "Bar"]);
        assert_eq!(camel_case_split("A"), ["A"]);
    }

    #[test]
    fn acronyms_are_three_capitals_or_two_at_the_end() {
        assert!(contains_acronym("HTTPRequest"));
        assert!(contains_acronym("RequestID"));
        assert!(contains_acronym("IDRequest"));
        assert!(!contains_acronym("IDrequest"));
        assert!(!contains_acronym("Request"));
        assert!(contains_acronym("ABC"));
    }
}
