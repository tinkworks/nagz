//! The lints of clippy's `restriction` group that report what a crate exports for not saying something: `exhaustive_enums`, `exhaustive_structs`
//! and `missing_inline_in_public_items`, ported from its `exhaustive_items.rs` and `missing_inline.rs` at its `rust-1.100.0` tag.
//!
//! Nearly every `pub` item is a candidate, so the outlines that every run makes and the cache keeps don't have them: a crate in which something
//! turns one of the lints on has its files outlined again, with them ([`crate::outline::demanded`]).

use crate::gated::{Candidate, Via, When, exportable_method, levels_of};
use crate::krate::Crate;
use crate::nesting;
use crate::outline::{Attrs, Outline, demanded, type_path};
use crate::source::{cfg_attr, head_start, own_attrs};
use crate::syntax::is_rewritten;
use crate::syntax::walk::nodes;
use crate::texts::Texts;
use crate::work::counted;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, HasGenericParams, HasName};
use ra_ap_syntax::{AstNode, SyntaxKind, SyntaxNode};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

/// The lints that such an outline is for: those of this file, and `absolute_paths`, which asks of the crate's types ([`crate::syntax::absolute_paths`]).
pub(crate) const LINTS: &[Lint] = &[Lint::AbsolutePaths, Lint::ExhaustiveEnums, Lint::ExhaustiveStructs, Lint::MissingInlineInPublicItems];

/// The outlines of the files of `krate` with the candidates of this file, where something may turn one of the lints on.
pub(crate) fn outlines(krate: &Crate<'_>, config: &Config, texts: &Texts<'_>) -> Option<HashMap<PathBuf, Outline>> {
    let on: Vec<Lint> = LINTS.iter().copied().filter(|&lint| config.on.has(lint)).collect();
    if on.is_empty() {
        return None;
    }
    let own = Attrs::default();
    let reported = |lint: &Lint| krate.modules.iter().any(|m| !levels_of(krate, config, *lint, m, &own).is_empty());
    let files: BTreeSet<&Path> = krate.modules.iter().map(|m| m.file).collect();
    let is_named = || files.iter().any(|file| texts.read(file).is_some_and(|text| names_one(&text, config)));
    if !on.iter().any(reported) && !is_named() {
        return None;
    }
    let outline = |file: &Path| texts.read(file).map_or_else(Outline::default, |text| demanded(&text, config));
    Some(files.into_iter().map(|file| (file.to_path_buf(), outline(file))).collect())
}

/// Whether an attribute of `text` may set the level of one of the lints: it names one, or their group, and not in a string or a comment of that line.
pub(crate) fn may_name_one(text: &str) -> bool {
    text.match_indices("clippy::").any(|(at, tool)| {
        let name = &text[at + tool.len()..];
        let end = name.find(|c: char| c != '_' && !c.is_ascii_alphanumeric()).unwrap_or(name.len());
        let line = text[..at].rsplit('\n').next().unwrap_or("");
        let is_quoted =
            line.ends_with('`') || line.trim_start().starts_with("//") || line.replace("\\\"", "").matches('"').count() % 2 == 1;
        !is_quoted
            && ["absolute_paths", "exhaustive_enums", "exhaustive_structs", "missing_inline_in_public_items", "restriction"]
                .contains(&&name[..end])
    })
}

/// [`may_name_one`], for sure: a string or a comment may have what looks like one, and the file is parsed only then.
fn names_one(text: &str, config: &Config) -> bool {
    let Some(file) = Some(text).filter(|text| may_name_one(text)).and_then(|text| nesting::tree_in(text, config.edition)) else {
        return false;
    };
    nodes(file.syntax(), |kind| kind == SyntaxKind::ATTR).any(|attr| may_name_one(&attr.text().to_string()))
}

/// What `item` may have, and the functions in it.
pub(crate) fn candidates(item: &SyntaxNode, out: &mut Vec<Candidate>) {
    if is_rewritten(item) {
        return;
    }
    match item.kind() {
        SyntaxKind::ENUM if !says(item, &["non_exhaustive"]) => {
            out.push(candidate(Lint::ExhaustiveEnums, item, "exported enums should not be exhaustive", Via::Item));
        }
        SyntaxKind::STRUCT if !says(item, &["non_exhaustive"]) && has_open_fields(item) => {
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
    // What is linked by its name is never inlined.
    if says(node, &["export_name", "inline", "linkage", "no_mangle"]) || is_rewritten(node) {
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

/// Has `node` an attribute named as one of `names`, whether a `cfg_attr` or an `unsafe(..)` gives it or not?
fn says(node: &SyntaxNode, names: &[&str]) -> bool {
    fn is_one(attr: &str, names: &[&str]) -> bool {
        if let Some((_, given)) = cfg_attr(attr) {
            return given.into_iter().any(|a| is_one(a, names));
        }
        let attr = attr.strip_prefix("unsafe(").unwrap_or(attr);
        names.contains(&attr.split(['(', '=', ')']).next().unwrap_or(attr))
    }
    own_attrs(node).any(|a| is_one(&a, names))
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
    use crate::crate_lints::tests::found;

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
        assert_eq!(lines(text, Lint::ExhaustiveStructs), at(&[1, 2]));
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
