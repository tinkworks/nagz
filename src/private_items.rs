//! Four lints on a crate's items that ask where its modules are and what it exports: `missing_docs_in_private_items`, `module_name_repetitions`,
//! `multiple_inherent_impl` and `redundant_pub_crate`, ported from clippy's `missing_doc.rs`, `item_name_repetitions.rs`, `inherent_impl.rs` and
//! `redundant_pub_crate.rs` at its `rust-1.100.0` tag.
//!
//! Nearly every item is a candidate, so they are in the outlines that [`crate::exported_items`] has made where something turns one of them on.

use crate::expansion::Expanded;
use crate::exported_items::spared_under;
use crate::gated::{self, Candidate, Gate, Pending, Spared, Via, When, builds_of, exportable_method, in_modules, may_export_member};
use crate::item_names::is_public;
use crate::krate::{Crate, Module};
use crate::names::Names;
use crate::nesting;
use crate::outline::{Attrs, Item, Meta, Mod, Use, Vis, attrs_of, bare, metas, type_path};
use crate::source::{head_start, own_attrs};
use crate::syntax::is_rewritten;
use crate::texts::Texts;
use crate::work::counted;
use crate::{Config, Finding, Level, Lint};
use ra_ap_syntax::ast::{self, HasGenericArgs, HasGenericParams, HasName, HasTypeBounds, HasVisibility, VisibilityKind};
use ra_ap_syntax::{AstNode, NodeOrToken, SyntaxKind, SyntaxNode, TextSize};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

/// The lints of this file.
pub(crate) const LINTS: &[Lint] =
    &[Lint::MissingDocsInPrivateItems, Lint::ModuleNameRepetitions, Lint::MultipleInherentImpl, Lint::RedundantPubCrate];

/// What these get wrong, for [`Lint::gap`].
pub(crate) fn gap(lint: Lint) -> &'static str {
    match lint {
        Lint::MissingDocsInPrivateItems => {
            "everything with `missing-docs-in-crate-items`; an item in a macro's call, but for one of a `macro_rules!` whose call is expanded and that is given it \
             whole; one under an attribute that may be a macro; one that a macro may export has none, and one in a file that no `mod` reaches"
        }
        Lint::ModuleNameRepetitions => {
            "an item of a module in a body; one in a macro's call, but for one of a `macro_rules!` whose call is expanded and that is given it whole; one under an \
             attribute that may be a macro; one in a file that no `mod` reaches"
        }
        Lint::MultipleInherentImpl => {
            "an `impl` in a body, and one that a macro writes, which may be the first of its type; one under a `cfg` that isn't known here and that the first isn't under; \
             two in different modules that name another crate's type or trait in their arguments or bounds, but for those of std's prelude where no glob \
             of another crate and no macro may give another; two that say one thing in other words (an alias in an \
             argument, a default, a lifetime that is left out)"
        }
        Lint::RedundantPubCrate => {
            "an item in a body; an import of another crate's item, or of a name that a macro has too, where clippy reports what is no macro; an item whose \
             visibility is a path that isn't of `crate` or `super` alone, or that a macro's call gives; one in a file that no `mod` reaches, and one in a \
             module that a macro may export"
        }
        _ => "",
    }
}

/// What one of these lints asks of the crate's modules ([`Gate::Placed`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Placed {
    /// An item that the crate's root may see: always, or only where it is this many modules below it (`pub(super)`).
    Seen(Option<usize>),
    /// A `pub` item, by its name.
    Named(String),
    /// An `impl` without a trait.
    Inherent(Box<Inherent>),
    /// A type with a level of its own.
    Defined,
    /// Another name for a type, with arguments that the name doesn't show.
    Alias,
}

/// What tells the `impl`s of a type apart.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Inherent {
    /// The path of its type.
    of: Vec<String>,
    /// The arguments of the type.
    args: String,
    /// The bounds of the `impl`, in order.
    bounds: Vec<String>,
    /// The names in these that may mean something else in another module.
    names: BTreeSet<String>,
}

/// The candidates of `item`, an item of a module.
pub(crate) fn candidates(item: &SyntaxNode, config: &Config, out: &mut Vec<Candidate>) {
    if !LINTS.iter().any(|&lint| config.on.has(lint)) || !in_modules(item) || is_rewritten(item) {
        return;
    }
    if config.on.has(Lint::MissingDocsInPrivateItems) {
        undocumented(item, config, out);
    }
    if config.on.has(Lint::RedundantPubCrate) {
        seen_by_the_root(item, out);
    }
    if config.on.has(Lint::ModuleNameRepetitions) && may_export_member(item) {
        for (name, start) in names_of(item).into_iter().filter(|(name, _)| name != "_") {
            out.push(candidate(Lint::ModuleNameRepetitions, item, start, String::new(), Via::Placed(Placed::Named(name))));
        }
    }
    if config.on.has(Lint::MultipleInherentImpl) {
        let message = || "multiple implementations of this structure".to_string();
        let placed = match item.kind() {
            SyntaxKind::IMPL => ast::Impl::cast(item.clone()).and_then(|i| inherent(&i)).map(|i| Placed::Inherent(Box::new(i))),
            SyntaxKind::STRUCT | SyntaxKind::ENUM | SyntaxKind::UNION | SyntaxKind::TRAIT => {
                own_attrs(item).any(|a| a.contains("multiple_inherent_impl") || a.contains("restriction")).then_some(Placed::Defined)
            }
            SyntaxKind::TYPE_ALIAS => {
                let of = ast::TypeAlias::cast(item.clone()).and_then(|t| t.ty());
                of.filter(|ty| !matches!(ty, ast::Type::PathType(p) if !p.syntax().text().contains_char('<'))).map(|_| Placed::Alias)
            }
            _ => None,
        };
        out.extend(placed.map(|placed| candidate(Lint::MultipleInherentImpl, item, head_start(item), message(), Via::Placed(placed))));
    }
}

fn candidate(lint: Lint, node: &SyntaxNode, start: TextSize, message: String, via: Via) -> Candidate {
    Candidate {
        lint,
        node: node.clone(),
        start,
        message,
        when: When::Always,
        via,
        traits: Vec::new(),
        hides: Vec::new(),
        asks: None,
        unbuilt: None,
        spare: true,
    }
}

// --- missing_docs_in_private_items ---

/// `missing_docs_in_private_items` on `item` and what is in it. A body has none.
fn undocumented(item: &SyntaxNode, config: &Config, out: &mut Vec<Candidate>) {
    // The option asks which modules see an item, by its exports in the crate too, which nothing here knows.
    if config.items.missing_docs_in_crate_items {
        return;
    }
    let mut add = |node: &SyntaxNode, name: Option<ast::Name>, what: &str, via: Via| {
        if let Some(name) = name.filter(|name| name.text() != "_" && !is_taken_for_written(node, name) && !has_docs(node)) {
            let start = name.syntax().text_range().start();
            out.push(candidate(Lint::MissingDocsInPrivateItems, node, start, format!("missing documentation for {what}"), via));
        }
    };
    let name = ast::AnyHasName::cast(item.clone()).and_then(|n| n.name());
    let what = match item.kind() {
        SyntaxKind::CONST => "a constant",
        SyntaxKind::ENUM => "an enum",
        SyntaxKind::FN => "a function",
        SyntaxKind::MODULE => "a module",
        SyntaxKind::STATIC => "a static",
        SyntaxKind::STRUCT => "a struct",
        SyntaxKind::TRAIT => "a trait",
        SyntaxKind::TYPE_ALIAS => "a type alias",
        SyntaxKind::UNION => "a union",
        SyntaxKind::MACRO_RULES => {
            if !own_attrs(item).any(|a| a.contains("macro_export")) {
                add(item, name, "a macro", Via::Never);
            }
            return;
        }
        SyntaxKind::IMPL => {
            let Some(of) = ast::Impl::cast(item.clone()).filter(|i| i.trait_().is_none()) else { return };
            if own_attrs(item).any(|a| a == "automatically_derived") {
                return;
            }
            let path = type_path(of.self_ty());
            for (member, name, what) in members(of.assoc_item_list()) {
                let via = if exportable_method(&member) { Via::Method(path.clone()) } else { Via::Never };
                add(&member, name, what, via);
            }
            return;
        }
        _ => return,
    };
    add(item, name, what, Via::Item);
    let fields = |list: Option<ast::FieldList>| {
        let list = list.into_iter().flat_map(|l| counted(l.syntax().children()).collect::<Vec<_>>());
        list.filter_map(ast::RecordField::cast)
            .filter(|f| !config.items.missing_docs_allow_unused || !f.name().is_some_and(|name| name.text().starts_with('_')))
    };
    // One that isn't `pub` is private whatever the type is.
    let of_field = |f: &ast::RecordField| if may_export_member(f.syntax()) { Via::Item } else { Via::Never };
    match item.kind() {
        SyntaxKind::STRUCT => {
            for f in fields(ast::Struct::cast(item.clone()).and_then(|s| s.field_list())) {
                add(f.syntax(), f.name(), "a field", of_field(&f));
            }
        }
        SyntaxKind::UNION => {
            for f in fields(ast::Union::cast(item.clone()).and_then(|u| u.record_field_list()).map(ast::FieldList::RecordFieldList)) {
                add(f.syntax(), f.name(), "a field", of_field(&f));
            }
        }
        SyntaxKind::ENUM => {
            let list = ast::Enum::cast(item.clone()).and_then(|e| e.variant_list());
            for v in list.into_iter().flat_map(|l| counted(l.syntax().children()).collect::<Vec<_>>()).filter_map(ast::Variant::cast) {
                add(v.syntax(), v.name(), "a variant", Via::Item);
                for f in fields(v.field_list()) {
                    add(f.syntax(), f.name(), "a field", Via::Item);
                }
            }
        }
        SyntaxKind::TRAIT => {
            for (member, name, what) in members(ast::Trait::cast(item.clone()).and_then(|t| t.assoc_item_list())) {
                add(&member, name, what, Via::Item);
            }
        }
        _ => {}
    }
}

/// What an `impl` or a trait has, each with its name and what rustc calls it. None that an attribute may rewrite.
fn members(list: Option<ast::AssocItemList>) -> Vec<(SyntaxNode, Option<ast::Name>, &'static str)> {
    let all = list.into_iter().flat_map(|l| counted(l.syntax().children()).collect::<Vec<_>>()).filter_map(ast::AssocItem::cast);
    let one = |item| match item {
        ast::AssocItem::Fn(f) => {
            let is_method = f.param_list().is_some_and(|l| l.self_param().is_some());
            Some((f.syntax().clone(), f.name(), if is_method { "a method" } else { "an associated function" }))
        }
        ast::AssocItem::Const(c) => Some((c.syntax().clone(), c.name(), "an associated constant")),
        ast::AssocItem::TypeAlias(t) => Some((t.syntax().clone(), t.name(), "an associated type")),
        ast::AssocItem::MacroCall(_) => None,
    };
    all.filter_map(one).filter(|(node, ..)| !is_rewritten(node)).collect()
}

/// Whether clippy takes `node`, with the name `name`, for what a proc macro wrote: it compares the two ends of its text with what it is.
fn is_taken_for_written(node: &SyntaxNode, name: &ast::Name) -> bool {
    let is_raw = || name.syntax().text().to_string().starts_with("r#");
    match node.kind() {
        SyntaxKind::RECORD_FIELD => is_raw() && ast::RecordField::cast(node.clone()).is_none_or(|f| f.visibility().is_none()),
        SyntaxKind::VARIANT => {
            let Some(v) = ast::Variant::cast(node.clone()) else { return false };
            // The value of a variant is a part of it, and ends it.
            let value = v.const_arg().map(|value| value.syntax().text().to_string());
            let ends = match v.kind() {
                ast::StructKind::Unit => value.is_none_or(|v| v.trim_end_matches([')', ',']).ends_with(&name.text().to_string())),
                ast::StructKind::Record(_) => value.is_none_or(|v| v.trim_end_matches([')', ',']).ends_with('}')),
                ast::StructKind::Tuple(_) => true,
            };
            is_raw() || !ends
        }
        // One that is safe to call only where the target has the feature is `unsafe` to the compiler, and isn't written so.
        SyntaxKind::FN => {
            let plain = ast::Fn::cast(node.clone()).is_some_and(|f| {
                f.visibility().is_none() && f.unsafe_token().is_none() && f.const_token().is_none() && f.async_token().is_none()
            });
            plain && own_attrs(node).any(|a| a.contains("target_feature("))
        }
        _ => false,
    }
}

/// Is `attr` a `doc = ".."`?
pub(crate) fn is_a_doc(attr: &str) -> bool {
    attr.strip_prefix("doc").is_some_and(|rest| rest.starts_with('='))
}

/// Whether `node` has docs in every build: a comment, or an attribute, those inside the braces of a module or a function too.
fn has_docs(node: &SyntaxNode) -> bool {
    metas(node).iter().any(is_docs)
}

fn is_docs(meta: &Meta) -> bool {
    match meta {
        Meta::Doc(_) => true,
        Meta::Attr(when, ast::Meta::KeyValueMeta(m)) => when.is_none() && m.path().is_some_and(|p| p.syntax().text() == "doc"),
        Meta::Attr(..) => false,
    }
}

// --- redundant_pub_crate ---

/// `redundant_pub_crate` on `item`, if its `pub(..)` may name the crate's root.
fn seen_by_the_root(item: &SyntaxNode, out: &mut Vec<Candidate>) {
    let what = match item.kind() {
        SyntaxKind::CONST => "constant",
        SyntaxKind::ENUM => "enum",
        SyntaxKind::EXTERN_CRATE => "extern crate",
        SyntaxKind::FN => "function",
        SyntaxKind::MODULE => "module",
        SyntaxKind::STATIC => "static",
        SyntaxKind::STRUCT => "struct",
        SyntaxKind::TRAIT => "trait",
        SyntaxKind::TYPE_ALIAS => "type alias",
        SyntaxKind::UNION => "union",
        SyntaxKind::USE => "import",
        _ => return,
    };
    let below = match ast::AnyHasVisibility::cast(item.clone()).and_then(|v| v.visibility()).map(|v| v.kind()) {
        Some(VisibilityKind::PubCrate) => None,
        Some(VisibilityKind::PubSuper) => Some(1),
        Some(VisibilityKind::In(path)) => {
            let names: Vec<String> = path.syntax().text().to_string().split("::").map(|name| name.trim().to_string()).collect();
            match names.as_slice() {
                [one] if one == "crate" => None,
                all if all.iter().all(|name| name == "super") => Some(all.len()),
                _ => return,
            }
        }
        _ => return,
    };
    let message = format!("pub(crate) {what} inside private module");
    out.push(candidate(Lint::RedundantPubCrate, item, head_start(item), message, Via::Placed(Placed::Seen(below))));
}

/// The names that std and its like have both for a macro and for what else they may have by it, and the macros that have a path of their own.
const MACROS: &[&str] = &[
    "Clone",
    "Copy",
    "Debug",
    "Default",
    "Eq",
    "Hash",
    "Ord",
    "PartialEq",
    "PartialOrd",
    "addr_of",
    "addr_of_mut",
    "asm",
    "assert",
    "assert_eq",
    "assert_matches",
    "assert_ne",
    "bench",
    "cfg",
    "cfg_select",
    "column",
    "compile_error",
    "concat",
    "const_format_args",
    "dbg",
    "debug_assert",
    "debug_assert_eq",
    "debug_assert_matches",
    "debug_assert_ne",
    "derive",
    "env",
    "eprint",
    "eprintln",
    "file",
    "format",
    "format_args",
    "global_allocator",
    "global_asm",
    "include",
    "include_bytes",
    "include_str",
    "is_aarch64_feature_detected",
    "is_loongarch_feature_detected",
    "is_riscv_feature_detected",
    "is_s390x_feature_detected",
    "is_x86_feature_detected",
    "join",
    "line",
    "matches",
    "module_path",
    "naked_asm",
    "offset_of",
    "option_env",
    "panic",
    "pin",
    "print",
    "println",
    "ready",
    "stringify",
    "test",
    "thread_local",
    "todo",
    "trace_macros",
    "try",
    "unimplemented",
    "unreachable",
    "vec",
    "write",
    "writeln",
];

/// Whether the import `u` of the module `m` surely brings in no macro: clippy leaves those alone. `own` are the names of the crate's.
fn gives_no_macro(krate: &Crate<'_>, names: &Names<'_, '_>, m: usize, u: &Use, own: &BTreeSet<String>) -> bool {
    // What a glob gives isn't asked.
    let (Some(_), Some(last)) = (&u.name, u.path.last()) else { return true };
    if own.contains(last) || MACROS.contains(&last.as_str()) {
        return false;
    }
    let is_the_crate_s =
        |value| names.only(m, &u.path.names(), value, true).is_some_and(|(m, i)| !matches!(krate.modules[m].items[i], Item::Use(_)));
    let first = u.path.iter().find(|name| !name.is_empty()).map_or("", String::as_str);
    let is_std = || matches!(first, "std" | "core" | "alloc") && names.types(m, &[first.to_string()]).is_empty();
    // Another crate's may be a macro, or a derive of a trait's name.
    is_the_crate_s(false) || is_the_crate_s(true) || is_std()
}

/// How many modules the module `m` is below the root.
fn depth(krate: &Crate<'_>, m: usize) -> usize {
    std::iter::successors(krate.modules[m].parent, |&m| krate.modules[m].parent).count()
}

/// The `mod` that loads the module `m`: the module that it is in and its place there.
fn declared(krate: &Crate<'_>, m: usize) -> Option<(usize, usize)> {
    let parent = krate.modules[m].parent?;
    krate.modules[parent].children.iter().find(|(_, mods)| mods.contains(&m)).map(|(i, _)| (parent, *i))
}

// --- module_name_repetitions ---

/// The names that `item` has in its module, and where they are: one, or those of the trees of a `use`.
fn names_of(item: &SyntaxNode) -> Vec<(String, TextSize)> {
    let Some(of) = ast::Use::cast(item.clone()) else { return name_of(item).into_iter().collect() };
    // Of a glob nothing is known, and clippy takes a `self` in braces for a name that is `self`.
    let trees = of.syntax().descendants().filter_map(ast::UseTree::cast);
    let single = trees.filter(|t| t.use_tree_list().is_none() && t.star_token().is_none());
    let name = |t: ast::UseTree| match t.rename() {
        Some(rename) => rename.name().map(|n| name_at(n.syntax())),
        None => Some(name_at(t.path()?.segment()?.name_ref()?.syntax())),
    };
    single.filter_map(name).collect()
}

fn name_at(name: &SyntaxNode) -> (String, TextSize) {
    (bare(&name.text().to_string()), name.text_range().start())
}

/// The name that `item`, which is no `use`, has in its module, and where that is.
fn name_of(item: &SyntaxNode) -> Option<(String, TextSize)> {
    let of = name_at;
    let renamed = |rename: ast::Rename| rename.name().map_or_else(|| ("_".to_string(), item.text_range().start()), |n| of(n.syntax()));
    match item.kind() {
        SyntaxKind::EXTERN_CRATE => {
            let krate = ast::ExternCrate::cast(item.clone())?;
            krate.rename().map(renamed).or_else(|| Some(of(krate.name_ref()?.syntax())))
        }
        SyntaxKind::CONST
        | SyntaxKind::ENUM
        | SyntaxKind::FN
        | SyntaxKind::MODULE
        | SyntaxKind::STATIC
        | SyntaxKind::STRUCT
        | SyntaxKind::TRAIT
        | SyntaxKind::TYPE_ALIAS
        | SyntaxKind::UNION => Some(of(ast::AnyHasName::cast(item.clone())?.name()?.syntax())),
        _ => None,
    }
}

/// clippy's `to_camel_case`: a name with a capital stays as it is.
fn camel(name: &str) -> String {
    if name.chars().any(char::is_uppercase) {
        return name.to_string();
    }
    let word = |word: &str| {
        let mut chars = word.chars();
        chars.next().into_iter().flat_map(char::to_uppercase).chain(chars).collect::<String>()
    };
    name.split('_').map(word).collect()
}

/// What clippy says of a `pub` item `name` in the `pub` module `module`.
fn repeated(name: &str, module: &str, config: &Config) -> Option<&'static str> {
    let (name, module) = (camel(name), camel(module));
    if name == module {
        return (!config.items.allow_exact_repetitions).then_some("item name is the same as its containing module's name");
    }
    if name.len() <= module.len() {
        return None;
    }
    let goes_on = |rest: &str| rest.starts_with(|c: char| c == '_' || c.is_uppercase() || c.is_numeric());
    if name.strip_prefix(&module).is_some_and(goes_on) {
        return Some("item name starts with its containing module's name");
    }
    let is_allowed = |prefix: &str| config.items.allowed_prefixes.iter().any(|allowed| camel(allowed) == prefix);
    name.strip_suffix(&module).filter(|prefix| !is_allowed(prefix)).map(|_| "item name ends with its containing module's name")
}

// --- multiple_inherent_impl ---

/// The types and traits of the prelude's that mean the same in every module that has nothing else by the name ([`Names::has_nothing_called`]).
const KNOWN: &[&str] = &["Box", "Clone", "Copy", "Option", "Result", "Send", "Sized", "String", "Sync", "Vec"];

/// The types that do so beside a glob of std's too, which gives no other type by the name ([`Names::leave_to_the_prelude`]).
const PRIMITIVES: &[&str] =
    &["bool", "char", "f32", "f64", "i128", "i16", "i32", "i64", "i8", "isize", "str", "u128", "u16", "u32", "u64", "u8", "usize"];

/// What tells `imp` from another `impl` of its type; `None` for one of a trait, or of a type whose path this can't read.
fn inherent(imp: &ast::Impl) -> Option<Inherent> {
    if imp.trait_().is_some() {
        return None;
    }
    let ty = imp.self_ty()?;
    let of = type_path(Some(ty.clone()));
    if of.is_empty() {
        return None;
    }
    // rustc tells parameters apart by their names and their places.
    let mut params: HashMap<String, usize> = HashMap::new();
    let mut bounds = Vec::new();
    let mut names = BTreeSet::new();
    let list: Vec<ast::GenericParam> = imp.generic_param_list().into_iter().flat_map(|l| l.generic_params()).collect();
    for (i, param) in list.iter().enumerate() {
        let name = match param {
            ast::GenericParam::TypeParam(p) => p.name().map(|n| n.text().to_string()),
            ast::GenericParam::ConstParam(p) => p.name().map(|n| n.text().to_string()),
            ast::GenericParam::LifetimeParam(p) => p.lifetime().map(|l| l.text().to_string()),
        };
        params.insert(name?, i);
    }
    let mut text = |node: &SyntaxNode| {
        let mut out = String::new();
        for token in node.descendants_with_tokens().filter_map(NodeOrToken::into_token).filter(|t| !t.kind().is_trivia()) {
            out.push_str(token.text());
            out.push(' ');
            match params.get(token.text()) {
                Some(i) => out.push_str(&format!("#{i} ")),
                None if token.kind() == SyntaxKind::IDENT => {
                    names.insert(token.text().to_string());
                }
                None => {}
            }
        }
        out
    };
    let args = match &ty {
        ast::Type::PathType(p) => p.path()?.segment()?.generic_arg_list().map(|args| {
            let args: Vec<String> = args.generic_args().map(|arg| text(arg.syntax())).collect();
            args.join(", ")
        }),
        ast::Type::DynTraitType(t) => Some(format!("dyn {}", text(t.syntax()))),
        _ => return None,
    };
    let mut bound = |of: String, list: Option<ast::TypeBoundList>, text: &mut dyn FnMut(&SyntaxNode) -> String| {
        bounds.extend(list.into_iter().flat_map(|l| l.bounds()).map(|b| format!("{of}: {}", text(b.syntax()))));
    };
    for param in list {
        match param {
            ast::GenericParam::TypeParam(p) => bound(text(p.name()?.syntax()), p.type_bound_list(), &mut text),
            ast::GenericParam::LifetimeParam(p) => bound(text(p.lifetime()?.syntax()), p.type_bound_list(), &mut text),
            // Its type is the same wherever the type of the `impl` is, which has it.
            ast::GenericParam::ConstParam(_) => {}
        }
    }
    for pred in imp.where_clause().into_iter().flat_map(|w| w.predicates()) {
        let of = pred.ty().map(|t| t.syntax().clone()).or_else(|| pred.lifetime().map(|l| l.syntax().clone()))?;
        bound(text(&of), pred.type_bound_list(), &mut text);
    }
    let args = args.unwrap_or_default();
    // Each type parameter has this one.
    bounds.retain(|one| !one.ends_with(": Sized "));
    // rustc takes a lifetime of a `for<'a>`, which `Fn(&u8)` has too, for another one in each `impl`.
    let binds = |text: &String| {
        let has = |word: &str| text.split(' ').any(|token| token == word);
        has("for") || (["Fn", "FnMut", "FnOnce", "fn"].into_iter().any(has) && (has("&") || has("'_")))
    };
    if bounds.iter().chain([&args]).any(binds) {
        return None;
    }
    // What is left out above has a name too.
    names.retain(|name| bounds.iter().chain([&args]).any(|text| text.split(' ').any(|token| token == name)));
    bounds.sort();
    Some(Inherent { of, args, bounds, names })
}

/// Which `impl`s of a type count together (`inherent-impl-lint-scope`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ImplScope {
    Module,
    File,
    #[default]
    Crate,
}

/// How many aliases of aliases are followed.
const MOST_ALIASES: usize = 16;

/// The finding `p`, the item `i` of a module, and its `impl`.
type AnImpl<'a> = (usize, usize, &'a Pending, &'a Inherent);

/// The `impl`s without a trait in the module `m` and those in it, as they are in the source.
fn impls<'a>(krate: &Crate<'a>, m: usize, out: &mut Vec<AnImpl<'a>>) {
    for (i, item) in krate.modules[m].items.iter().enumerate() {
        if let Item::Gated(p) = item
            && let Gate::Placed { placed: Placed::Inherent(of), .. } = &p.gate
        {
            out.push((m, i, p, of));
        }
        krate.modules[m].children.get(&i).into_iter().flatten().for_each(|&child| impls(krate, child, out));
    }
}

/// `multiple_inherent_impl`: every `impl` of a type after the first, where the type, its arguments and the bounds are the same. Each build
/// has its own. Clippy reports them at the level of the crate's root.
fn several_impls<'n, 'c: 'n, 'a: 'c>(
    krate: &Crate<'a>,
    config: &Config,
    names: &impl Fn() -> &'n Names<'c, 'a>,
    out: &mut Vec<(PathBuf, Finding)>,
) {
    let lint = Lint::MultipleInherentImpl;
    let mut all = Vec::new();
    if !krate.modules.is_empty() {
        impls(krate, 0, &mut all);
    }
    if all.len() < 2 {
        return;
    }
    let none = Attrs::default();
    let (mut of_types, mut with_args) = (HashMap::<(usize, usize), &Attrs>::new(), BTreeSet::new());
    for (m, module) in krate.modules.iter().enumerate() {
        for (i, item) in module.items.iter().enumerate() {
            match item {
                Item::Gated(Pending { gate: Gate::Placed { back, placed: Placed::Defined }, attrs, .. }) => {
                    of_types.insert((m, i - back), attrs);
                }
                Item::Gated(Pending { gate: Gate::Placed { back, placed: Placed::Alias }, .. }) => {
                    with_args.insert((m, i - back));
                }
                _ => {}
            }
        }
    }
    // The first alias on the way from `path` in the module `m` that has arguments which the `impl` doesn't show.
    let through = |mut m: usize, mut path: &'a [String]| {
        for _ in 0..if with_args.is_empty() { 0 } else { MOST_ALIASES } {
            let place = names().only(m, path, false, false)?;
            if with_args.contains(&place) {
                return Some(place);
            }
            match &krate.modules[place.0].items[place.1] {
                Item::Type { alias, .. } if !alias.is_empty() => (m, path) = (place.0, alias),
                _ => return None,
            }
        }
        None
    };
    let mut found: BTreeMap<(usize, usize), (&Pending, [bool; 2])> = BTreeMap::new();
    for test in [false, true] {
        let is_on =
            |m: usize, own: &Attrs| !gated::levels_in(krate, config, lint, &krate.modules[m], own, &|build| build == test).is_empty();
        let mut seen = BTreeSet::new();
        for &(m, i, p, of) in &all {
            let module = &krate.modules[m];
            if !builds_of(krate, config, module, &p.attrs).contains(&test) {
                continue;
            }
            // Of what isn't known to be in this build, only what is under the same predicates is known to be there together.
            let is_known = gated::is_built_in(&module.attrs, &p.attrs, config, test);
            let under = (!is_known).then(|| module.attrs.cfg.iter().chain(&p.attrs.cfg).collect::<BTreeSet<_>>());
            // Where a predicate is off here, so is all that is under it, the type too: that says nothing of a build that has the `impl`.
            let known = |when: &str| if is_known { config.surely_here(when, test) } else { None };
            let Some(ty) = names().only_type_in(m, &of.of, &known) else { continue };
            if !is_on(ty.0, of_types.get(&ty).unwrap_or(&&none)) || !is_on(m, &p.attrs) {
                continue;
            }
            let scope = match config.items.inherent_impl_scope {
                ImplScope::Module => (Some(m), None),
                ImplScope::File => (None, Some(module.file)),
                ImplScope::Crate => (None, None),
            };
            let is_test = module.attrs.test || p.attrs.test;
            // A name that isn't of one item of the crate is taken for one of its module's, but for what each module has without an import.
            let is_known_name = |name: &String| {
                (PRIMITIVES.contains(&name.as_str()) && names().leave_to_the_prelude(m, name))
                    || (KNOWN.contains(&name.as_str()) && names().has_nothing_called(m, name))
            };
            let means = |name: &String| {
                names().only(m, std::slice::from_ref(name), false, false).ok_or_else(|| (!is_known_name(name)).then_some(m))
            };
            let named: Vec<_> = of.names.iter().map(means).collect();
            if !seen.insert((ty, through(m, &of.of), &of.args, &of.bounds, named, scope, is_test, under)) {
                found.entry((m, i)).or_insert((p, [false; 2])).1[usize::from(test)] = true;
            }
        }
    }
    for ((m, _), (p, builds)) in found {
        let levels = gated::levels_in(krate, config, lint, &krate.modules[0], &none, &|test| builds[usize::from(test)]);
        report(p, krate.modules[m].file, &p.message, levels, out);
    }
}

/// Of `node`, which `made` has: in a module that the definition of a macro names clippy asks for docs only on what is seen in the module around that
/// one. `None` outside of such a module; `above` is the answer for the call that wrote `made`, where another call did. What can't be told isn't seen.
pub(crate) fn seen_above(made: &Expanded, node: &SyntaxNode, above: Option<bool>) -> Option<bool> {
    let mut seen = true;
    for around in node.ancestors() {
        if around != *node && made.names_the_module(&around) {
            return Some(seen);
        }
        seen = seen && is_seen_around(made, &around);
    }
    above.map(|above| above && seen)
}

/// Whether what has `node` is seen outside of the module that it is in, as far as that is.
fn is_seen_around(made: &Expanded, node: &SyntaxNode) -> bool {
    use SyntaxKind as K;
    let is_in = |kind| {
        node.ancestors().skip(1).find(|n| !matches!(n.kind(), K::ASSOC_ITEM_LIST | K::RECORD_FIELD_LIST)).is_some_and(|n| n.kind() == kind)
    };
    match node.kind() {
        K::CONST | K::FN | K::TYPE_ALIAS if is_in(K::TRAIT) => true,
        K::RECORD_FIELD if is_in(K::VARIANT) => true,
        K::CONST | K::ENUM | K::FN | K::MODULE | K::RECORD_FIELD | K::STATIC | K::STRUCT | K::TRAIT | K::TYPE_ALIAS | K::UNION => {
            let Some(vis) = node.children().find_map(ast::Visibility::cast) else { return false };
            match vis.syntax().text().to_string().replace(char::is_whitespace, "").as_str() {
                "pub" | "pub(crate)" => true,
                "pub(super)" => node.ancestors().skip(1).find(|n| n.kind() == K::MODULE).is_some_and(|n| made.names_the_module(&n)),
                _ => false,
            }
        }
        K::IMPL => {
            let of = type_path(ast::Impl::cast(node.clone()).and_then(|of| of.self_ty()));
            let beside = node.parent().into_iter().flat_map(|list| list.children().collect::<Vec<_>>());
            let mut types = beside.filter(|n| matches!(n.kind(), K::ENUM | K::STRUCT | K::UNION));
            let is_it =
                |n: &SyntaxNode| n.children().find_map(ast::Name::cast).is_some_and(|name| [name.text().to_string()] == of.as_slice());
            types.find(is_it).is_some_and(|n| is_seen_around(made, &n))
        }
        K::MACRO_RULES => false,
        _ => true,
    }
}

fn report(p: &Pending, file: &Path, message: &str, levels: BTreeSet<Level>, out: &mut Vec<(PathBuf, Finding)>) {
    let file = p.file.as_deref().unwrap_or(file);
    crate::work::found(p.lint);
    let one = |level| Finding { lint: p.lint, level, line: p.at.line, column: p.at.column, message: message.to_string(), suggestion: None };
    out.extend(levels.into_iter().map(|level| (file.to_path_buf(), one(level))));
}

/// Who can name `item`.
fn vis_of(item: &Item) -> Vis {
    match item {
        Item::Mod(Mod { vis, .. })
        | Item::Use(Use { vis, .. })
        | Item::Fn { vis, .. }
        | Item::Trait { vis, .. }
        | Item::Type { vis, .. }
        | Item::Value { vis, .. } => *vis,
        _ => Vis::Private,
    }
}

/// Every finding of these lints in the crate, whose outlines have their candidates.
pub(crate) fn check(krate: &Crate<'_>, config: &Config, texts: &Texts<'_>, out: &mut Vec<(PathBuf, Finding)>) {
    if !LINTS.iter().any(|&lint| config.on.has(lint)) {
        return;
    }
    let names = OnceCell::new();
    let names = || names.get_or_init(|| Names::new(krate));
    let macros = OnceCell::new();
    let macros = || {
        macros.get_or_init(|| {
            let files: BTreeSet<&Path> = krate.modules.iter().map(|m| m.file).collect();
            let of = |file: &Path| texts.read(file).map_or_default(|t| crate::expansion::defined(&t).map(String::from).collect::<Vec<_>>());
            files.into_iter().flat_map(of).collect::<BTreeSet<String>>()
        })
    };
    several_impls(krate, config, &names, out);
    for (m, module) in krate.modules.iter().enumerate() {
        for (i, item) in module.items.iter().enumerate() {
            let Item::Gated(p) = item else { continue };
            if !LINTS.contains(&p.lint) || p.lint == Lint::MultipleInherentImpl {
                continue;
            }
            let of = match &p.gate {
                Gate::Item { back } | Gate::Placed { back, .. } => Some(i - back),
                _ => None,
            };
            // A module in a file has the attributes and the docs of that too.
            let in_files = of.filter(|&of| matches!(&module.items[of], Item::Mod(Mod { items: None, .. })));
            let in_files: Vec<&Module<'_>> =
                in_files.and_then(|of| module.children.get(&of)).into_iter().flatten().map(|&child| &krate.modules[child]).collect();
            // One that is left out here by its `cfg` isn't by what its file says.
            if !in_files.is_empty() && gated::builds_of(krate, config, module, &p.attrs).is_empty() {
                continue;
            }
            let none = Attrs::default();
            let places = if in_files.is_empty() { vec![(module, &p.attrs)] } else { in_files.iter().map(|&file| (file, &none)).collect() };
            for (around, own) in places {
                let levels_of = |p: &Pending| {
                    gated::levels_in(krate, config, p.lint, around, own, &|test| gated::is_for_build(krate, p, (m, i), config, test))
                };
                let mut levels = levels_of(p);
                let of_docs = p.lint == Lint::MissingDocsInPrivateItems;
                if levels.is_empty() || (of_docs && (around.attrs.hidden || own.hidden)) {
                    continue;
                }
                let in_its_file = if in_files.is_empty() { Some(Cow::Borrowed(p)) } else { with_docs_of_file(p, around, texts, config) };
                let Some(in_its_file) = in_its_file else { continue };
                let p = &*in_its_file;
                if matches!(in_its_file, Cow::Owned(_)) {
                    levels = levels_of(p);
                }
                let counts = |test: bool| gated::is_for_build(krate, p, (m, i), config, test);
                let message = match &p.gate {
                    Gate::Placed { placed: Placed::Named(name), .. } => {
                        if m == 0 || module.block || !is_public(krate, m) {
                            continue;
                        }
                        let Some(message) = repeated(name, module.name, config) else { continue };
                        message
                    }
                    _ => p.message.as_str(),
                };
                let imports = || module.items[of.unwrap_or(i)..i].iter().filter_map(|u| if let Item::Use(u) = u { Some(u) } else { None });
                let is_an_import = || p.message.contains(" import ");
                if p.lint == Lint::RedundantPubCrate && is_an_import() && !imports().all(|u| gives_no_macro(krate, names(), m, u, macros()))
                {
                    continue;
                }
                let spared = |build: Option<bool>| match (&p.gate, of) {
                    (Gate::Placed { placed: Placed::Seen(below), .. }, _) => {
                        let Some((parent, at)) = declared(krate, m).filter(|_| !module.block) else { return Spared::Yes };
                        if below.is_some_and(|below| below != depth(krate, m)) {
                            return Spared::Yes;
                        }
                        if vis_of(&krate.modules[parent].items[at]) != Vis::Public {
                            return Spared::No;
                        }
                        let of_the_module = Pending { gate: Gate::Item { back: 0 }, ..p.clone() };
                        gated::spared(&of_the_module, (parent, at), &names, config, build)
                    }
                    (Gate::Placed { .. }, _) => Spared::No,
                    (Gate::Item { .. }, Some(of)) if vis_of(&module.items[of]) != Vis::Public => Spared::No,
                    _ => gated::spared(p, (m, i), &names, config, build),
                };
                match spared(None) {
                    Spared::No => {}
                    Spared::Open if config.only_built => {
                        let is_one = |test| counts(test) && spared(Some(test)) == Spared::No;
                        levels = gated::levels_in(krate, config, p.lint, around, own, &is_one);
                    }
                    Spared::Open | Spared::Yes => continue,
                }
                report(p, module.file, message, levels, out);
            }
        }
    }
}

/// The finding `p` of a module in a file, `around`, with the predicates under which that file gives the module docs. `None` where the module
/// needs no finding: the file has a `cfg` that is off in every build, or, for a finding of docs, has some in each.
fn with_docs_of_file<'p>(p: &'p Pending, around: &Module<'_>, texts: &Texts<'_>, config: &Config) -> Option<Cow<'p, Pending>> {
    let of_docs = p.lint == Lint::MissingDocsInPrivateItems;
    let may_say = |text: &str| ["cfg"].iter().chain(["//!", "/*!", "doc"].iter().filter(|_| of_docs)).any(|word| text.contains(word));
    let text = texts.read(around.file).filter(|text| may_say(text));
    let Some(file) = text.and_then(|text| nesting::tree_in(&text, config.edition)) else { return Some(Cow::Borrowed(p)) };
    let metas = metas(file.syntax());
    if of_docs && metas.iter().any(is_docs) {
        return None;
    }
    attrs_of(metas)?;
    let given = spared_under(p.lint, file.syntax());
    if given.is_empty() {
        return Some(Cow::Borrowed(p));
    }
    let unless = p.unless.iter().cloned().chain(given).collect();
    Some(Cow::Owned(Pending { attrs: around.attrs.clone(), unless, ..p.clone() }))
}

#[cfg(test)]
mod tests {
    use crate::Lint;
    use crate::crate_lints::tests::{found, found_here};

    /// The findings of `lint` in the files of a library, each by its file and line, with `options` in its `clippy.toml`. What they say was
    /// compared with clippy 1.100.1 on 2027-01-01.
    fn with(files: &[(&str, &str)], options: &str, lint: Lint) -> Vec<String> {
        let name = lint.name().strip_prefix("clippy::").unwrap_or_default();
        let manifest = format!("[package]\nname = \"a\"\nedition = \"2024\"\n[lints.clippy]\n{name} = \"warn\"\n");
        found_here(&[files, &[("Cargo.toml", manifest.as_str()), ("clippy.toml", options)]].concat(), lint)
    }

    fn lines(text: &str, lint: Lint) -> Vec<u32> {
        with(&[("src/lib.rs", text)], "", lint).iter().filter_map(|at| at.rsplit(':').next()?.parse().ok()).collect()
    }

    #[test]
    fn what_the_crate_exports_needs_no_docs_of_this_lint() {
        let of = |text: &str| lines(text, Lint::MissingDocsInPrivateItems);
        assert_eq!(of("pub fn a() {}\nfn b() {}\nfn main() {}\nmod m {\n fn main() {}\n pub fn c() {}\n}\npub use m::c;\n"), [2, 4, 5]);
        assert_eq!(of("pub struct A {\n pub a: u8,\n b: u8,\n}\nimpl A {\n pub fn c() {}\n fn d() {}\n}\n"), [3, 7]);
        assert_eq!(of("struct A;\n#[automatically_derived]\nimpl A {\n fn a() {}\n}\n"), [1]);
        assert_eq!(of("trait T {\n fn a();\n}\npub trait P {\n fn a();\n}\nimpl T for u8 {\n fn a() {}\n}\n"), [1, 2]);
        // No build of tests has a finding.
        assert_eq!(of("#[cfg(test)]\nfn a() {}\n#[cfg(not(test))]\nfn b() {}\n#[test]\nfn c() {}\n"), [4]);
        // A macro may export it.
        assert_eq!(of("macro_rules! m { ($n:ident) => { pub use a::$n; }; }\n/// Docs.\nmod a {\n pub fn b() {}\n}\nm!(b);\n"), [1]);
    }

    #[test]
    fn what_clippy_takes_for_a_proc_macro_s_has_no_finding() {
        let of = |text: &str| lines(&format!("/// Docs.\n{text}"), Lint::MissingDocsInPrivateItems);
        assert_eq!(of("#[repr(u8)]\nenum A {\n B = 1,\n C,\n D(u8) = 3,\n E {} = 4,\n F {},\n r#type,\n}\n"), [5, 6, 8]);
        assert_eq!(of("struct A {\n r#in: u8,\n pub r#as: u8,\n}\n"), [4]);
        let feature = "#[target_feature(enable = \"avx\")]";
        assert_eq!(
            of(&format!("struct A;\n{feature}\nfn a() {{}}\n{feature}\nunsafe fn b() {{}}\n{feature}\npub(crate) fn c() {{}}\n")),
            [6, 8]
        );
    }

    #[test]
    fn docs_are_in_a_comment_or_an_attribute_of_the_build() {
        let of = |text: &str| lines(&format!("{text}\nfn a() {{}}\n"), Lint::MissingDocsInPrivateItems).len();
        for (attrs, count) in [
            ("/// A.", 0),
            ("/** A. */", 0),
            ("#[doc = \"A.\"]", 0),
            ("#[doc = include_str!(\"a.md\")]", 0),
            ("#[cfg_attr(all(), doc = \"A.\")]", 0),
            ("#[cfg_attr(any(), doc = \"A.\")]", 1),
            ("#[doc(hidden)]", 0),
            ("#[doc(alias = \"b\")]", 1),
            ("// A.", 1),
        ] {
            assert_eq!(of(attrs), count, "{attrs}");
        }
    }

    #[test]
    fn a_module_in_a_file_has_the_docs_and_the_levels_of_that() {
        let of = |file: &str| with(&[("src/lib.rs", "mod a;\n"), ("src/a.rs", file)], "", Lint::MissingDocsInPrivateItems);
        assert_eq!(of("fn b() {}\n"), ["src/a.rs:1", "src/lib.rs:1"]);
        assert_eq!(of("//! Docs.\nfn b() {}\n"), ["src/a.rs:2"]);
        assert_eq!(of("#![doc = \"Docs.\"]\nfn b() {}\n"), ["src/a.rs:2"]);
        assert_eq!(of("// Like //! this.\nfn b() {}\n"), ["src/a.rs:2", "src/lib.rs:1"]);
        assert_eq!(of("#![doc(hidden)]\nfn b() {}\n"), [""; 0]);
        assert_eq!(of("#![cfg(any())]\nfn b() {}\n"), [""; 0]);
        let off = [("src/lib.rs", "#[cfg(not(debug_assertions))]\nmod a;\n"), ("src/a.rs", "fn b() {}\n")];
        assert_eq!(with(&off, "", Lint::MissingDocsInPrivateItems), [""; 0]);
        assert_eq!(of("#![allow(clippy::missing_docs_in_private_items)]\nfn b() {}\n"), [""; 0]);
    }

    #[test]
    fn docs_that_a_cfg_attr_gives_inside_a_module_count_where_it_holds() {
        let of = |lib: &str, file: &str, default: &str| {
            let manifest = format!(
                "[package]\nname = \"a\"\nedition = \"2024\"\n[features]\ndefault = [{default}]\non = []\n[lints.clippy]\nmissing_docs_in_private_items = \"warn\"\n"
            );
            let files = [("Cargo.toml", manifest.as_str()), ("src/lib.rs", lib), ("src/a.rs", file)];
            found_here(&files, Lint::MissingDocsInPrivateItems)
        };
        let docs = "#![cfg_attr(feature = \"on\", doc = \"Docs.\")]\n";
        let nested = "#![cfg_attr(all(), cfg_attr(feature = \"on\", allow(unused), doc = \"Docs.\"))]\n";
        for docs in [docs, nested] {
            assert_eq!(of("mod a;\n", docs, "\"on\""), [""; 0], "{docs}");
            assert_eq!(of("mod a;\n", docs, ""), ["src/lib.rs:1"], "{docs}");
            assert_eq!(of(&format!("mod a {{\n{docs}}}\n"), "", "\"on\""), [""; 0], "{docs}");
            assert_eq!(of(&format!("mod a {{\n{docs}}}\n"), "", ""), ["src/lib.rs:1"], "{docs}");
            assert_eq!(of(&format!("fn a() {{\n{docs}}}\n"), "", "\"on\""), [""; 0], "{docs}");
        }
        // Clippy doesn't look for docs in a build of tests.
        assert_eq!(of("mod a;\n", "#![cfg_attr(test, doc = \"Docs.\")]\n", ""), ["src/lib.rs:1"]);
        // What isn't docs gives none.
        assert_eq!(of("mod a;\n", "#![cfg_attr(feature = \"on\", doc(alias = \"b\"))]\n", "\"on\""), ["src/lib.rs:1"]);
    }

    #[test]
    fn the_options_on_docs_are_read() {
        let text = [("src/lib.rs", "/// Docs.\nstruct A {\n _a: u8,\n b: u8,\n}\n")];
        let of = |options: &str| with(&text, options, Lint::MissingDocsInPrivateItems);
        assert_eq!(of(""), ["src/lib.rs:3", "src/lib.rs:4"]);
        assert_eq!(of("missing-docs-allow-unused = true"), ["src/lib.rs:4"]);
        // `Lint::gap`.
        assert_eq!(of("missing-docs-in-crate-items = true"), [""; 0]);
    }

    #[test]
    fn an_item_of_a_private_module_needs_no_pub_crate() {
        let of = |text: &str| lines(text, Lint::RedundantPubCrate);
        assert_eq!(of("pub(crate) fn a() {}\nmod m {\n pub(crate) fn b() {}\n pub fn c() {}\n}\n"), [3]);
        assert_eq!(
            of("pub mod m {\n pub(crate) fn b() {}\n}\nmod n {\n pub mod o {\n  pub(crate) fn b() {}\n }\n}\npub use n::o;\n"),
            [0; 0]
        );
        // What names the crate's root in another way.
        let named = "mod m {\n pub(super) fn a() {}\n pub(in super) fn b() {}\n pub(self) fn c() {}\n mod n {\n  pub(super) fn a() {}\n  pub(in super::super) fn b() {}\n  pub(in crate::m) fn c() {}\n  pub(in crate) fn d() {}\n }\n}\n";
        assert_eq!(of(named), [2, 3, 7, 9]);
    }

    #[test]
    fn an_import_that_may_give_a_macro_is_left_alone() {
        let of = |text: &str| {
            lines(&format!("mod m {{\n{text}\n}}\nmod o {{ pub struct A; pub fn b() {{}} }}\n"), Lint::RedundantPubCrate).len()
        };
        for (import, count) in [
            ("pub(crate) use crate::o::A;", 1),
            ("pub(crate) use crate::o::{A, b as c};", 1),
            ("pub(crate) use crate::o::*;", 1),
            ("pub(crate) use std::collections::BTreeMap;", 1),
            ("pub(crate) use std::fmt::{self, Display};", 1),
            // A derive has the name of its trait, and a macro that of a module.
            ("pub(crate) use std::fmt::Debug;", 0),
            ("pub(crate) use std::{env, io};", 0),
            ("pub(crate) use std::arch::is_aarch64_feature_detected;", 0),
            ("macro_rules! x { () => {}; } pub(crate) use x;", 0),
            // `Lint::gap`: what another crate's is can't be told.
            ("pub(crate) use other::Thing;", 0),
        ] {
            assert_eq!(of(import), count, "{import}");
        }
    }

    #[test]
    fn a_name_repeats_that_of_its_module() {
        let lint = Lint::ModuleNameRepetitions;
        let of = |module: &str, item: &str| lines(&format!("pub mod {module} {{\n {item}\n}}\n"), lint).len();
        for (item, count) in [
            ("pub fn foo_a() {}", 1),
            ("pub struct AFoo;", 1),
            ("pub struct ToFoo;", 0),
            ("pub struct Foo;", 0),
            ("pub struct Food;", 0),
            ("fn foo_a() {}", 0),
            ("pub(crate) fn foo_a() {}", 0),
            ("pub use std::mem::swap as foo_swap;", 1),
            ("pub use std::mem::{swap as foo_swap};", 1),
            ("pub use std::{mem::{swap as foo_swap, take as my_foo, replace as _, *}, fmt::{self as foo_fmt, Debug}};", 3),
            ("pub use crate::foo_a::{self};", 0),
            ("pub(crate) use std::mem::{swap as foo_swap};", 0),
        ] {
            assert_eq!(of("foo", item), count, "{item}");
        }
        assert_eq!(lines("mod foo {\n pub fn foo_a() {}\n}\n", lint), [0; 0]);
        // In files, and with the options.
        let files = [("src/lib.rs", "pub mod foo;\n"), ("src/foo.rs", "pub struct Foo;\npub struct ToFoo;\npub struct MyFoo;\n")];
        assert_eq!(with(&files, "", lint), ["src/foo.rs:3"]);
        assert_eq!(with(&files, "allow-exact-repetitions = false", lint), ["src/foo.rs:1", "src/foo.rs:3"]);
        assert_eq!(with(&files, "allowed-prefixes = [\"my\"]", lint), ["src/foo.rs:2"]);
        assert_eq!(with(&files, "allowed-prefixes = [\"my\", \"..\"]", lint), [""; 0]);
    }

    #[test]
    fn the_impls_of_a_type_are_told_apart_by_its_arguments_and_their_bounds() {
        let of = |impls: &str| lines(&format!("struct A<T: ?Sized>(Box<T>);\n{impls}\n"), Lint::MultipleInherentImpl).len();
        for (impls, count) in [
            ("impl A<u8> {} impl A<u8> {}", 1),
            ("impl A<u8> {} impl A<u16> {}", 0),
            ("impl<T> A<T> {} impl<T> A<T> {}", 1),
            ("impl<T> A<T> {} impl<U> A<U> {}", 0),
            ("impl<T: Clone> A<T> {} impl<T> A<T> where T: Clone {}", 1),
            ("impl<T: Sized> A<T> {} impl<T> A<T> {}", 1),
            ("impl<T: ?Sized> A<T> {} impl<T> A<T> {}", 0),
            // A lifetime that a bound has for itself is another one in each.
            ("impl<T: Fn(u8)> A<T> {} impl<T: Fn(u8)> A<T> {}", 1),
            ("impl<T: Fn(&u8)> A<T> {} impl<T: Fn(&u8)> A<T> {}", 0),
            ("impl<T: for<'a> Fn(&'a u8)> A<T> {} impl<T: for<'a> Fn(&'a u8)> A<T> {}", 0),
            ("impl A<dyn Fn(&u8)> {} impl A<dyn Fn(&u8)> {}", 0),
            ("type B = A<u8>; type C = A<u16>; impl B {} impl C {}", 0),
            ("type B = A<u8>; type C = B; impl B {} impl C {}", 1),
            ("struct D; type B = D; impl B {} impl D {}", 1),
            ("mod m { use super::{A, E}; impl A<E> {} } struct E; impl A<E> {}", 1),
            ("mod m { use super::A; struct E; impl A<E> {} } struct E; impl A<E> {}", 0),
            // A name of the prelude's is that in each module that has none of its own.
            ("mod m { impl super::A<String> {} } mod n { impl super::A<String> {} }", 1),
            ("mod m { pub struct String; impl super::A<String> {} } mod n { impl super::A<String> {} }", 0),
            ("mod m { use std::fmt::Result; impl super::A<Result> {} } mod n { type Result = u8; impl super::A<Result> {} }", 0),
            ("mod m { use super::o::*; impl super::A<String> {} } mod n { impl super::A<String> {} } mod o { pub struct String; }", 0),
            // So may a glob of another crate's, where the crate has nothing by the name, and a macro.
            ("mod m { use std::io::*; impl super::A<Result<u8>> {} } mod n { use std::thread::*; impl super::A<Result<u8>> {} }", 0),
            ("mod m { use std::io::*; impl super::A<Result<u8>> {} impl super::A<Result<u8>> {} }", 1),
            ("mod m { use super::o::*; impl super::A<String> {} } mod n { impl super::A<String> {} } mod o { pub use std::io::*; }", 0),
            ("mod m { use super::o::*; impl super::A<String> {} } mod n { impl super::A<String> {} } mod o { pub struct B; }", 1),
            // One of std's gives no other type by a primitive one's name, also where the crate has one elsewhere.
            ("mod m { use std::collections::*; impl super::A<u8> {} } mod n { impl super::A<u8> {} }", 1),
            ("mod m { use std::*; impl super::A<char> {} } mod n { impl super::A<char> {} }", 1),
            ("mod m { use super::o::*; impl super::A<u8> {} } mod n { impl super::A<u8> {} } mod o { pub use std::io::*; }", 1),
            ("mod m { use std::io::*; impl super::A<u8> {} } mod n { impl super::A<u8> {} } mod o { pub struct u8; }", 1),
            ("mod m { use std::io::*; pub struct u8; impl super::A<u8> {} } mod n { impl super::A<u8> {} }", 0),
            ("mod m { use std::io::*; use super::o::*; impl super::A<u8> {} } mod n { impl super::A<u8> {} } mod o { pub struct u8; }", 0),
            ("mod m { use other::*; impl super::A<u8> {} } mod n { impl super::A<u8> {} }", 0),
            ("mod m { other::types!(); impl super::A<String> {} } mod n { impl super::A<String> {} }", 0),
            ("mod m { trait Copy {} impl<T: Copy> super::A<T> {} } mod n { impl<T: Copy> super::A<T> {} }", 0),
            ("impl<T> Clone for A<T> { fn clone(&self) -> A<T> { loop {} } } impl<T> A<T> {}", 0),
        ] {
            assert_eq!(of(impls), count, "{impls}");
        }
    }

    #[test]
    fn the_impls_of_each_build_count_together() {
        let of = |text: &str| lines(text, Lint::MultipleInherentImpl);
        assert_eq!(of("struct A;\nimpl A {}\n#[cfg(test)]\nimpl A {}\n#[cfg(test)]\nimpl A {}\n"), [6]);
        assert_eq!(of("struct A;\n#[cfg(debug_assertions)]\nimpl A {}\n#[cfg(not(debug_assertions))]\nimpl A {}\n"), [0; 0]);
        // Under a predicate that is off, only a run that looks at such code has one (`found` does).
        let off = "#[cfg(not(debug_assertions))]\nmod m {\n pub struct A;\n impl A {}\n impl A {}\n}\n";
        assert_eq!(of(off), [0; 0]);
        let root = format!("#![warn(clippy::multiple_inherent_impl)]\n{off}");
        assert_eq!(found(&[("src/lib.rs", root.as_str())], Lint::MultipleInherentImpl), ["src/lib.rs:6"]);
        // One that is allowed doesn't count, and one of a type that is has no finding.
        let quiet = "#[allow(clippy::multiple_inherent_impl)]";
        assert_eq!(of(&format!("struct A;\n{quiet}\nimpl A {{}}\nimpl A {{}}\n")), [0; 0]);
        assert_eq!(of(&format!("{quiet}\nstruct A;\nimpl A {{}}\nimpl A {{}}\n")), [0; 0]);
    }

    #[test]
    fn the_scope_of_the_impls_is_read() {
        let files = [
            ("src/lib.rs", "mod a;\npub struct A;\nimpl A {}\nmod b {\n impl super::A {}\n}\n"),
            ("src/a.rs", "impl crate::A {}\nimpl crate::A {}\n"),
        ];
        let of = |scope: &str| with(&files, scope, Lint::MultipleInherentImpl);
        // The `mod a;` comes before the rest of its file.
        assert_eq!(of(""), ["src/a.rs:2", "src/lib.rs:3", "src/lib.rs:5"]);
        assert_eq!(of("inherent-impl-lint-scope = \"file\""), ["src/a.rs:2", "src/lib.rs:5"]);
        assert_eq!(of("inherent-impl-lint-scope = \"module\""), ["src/a.rs:2"]);
    }
}
