//! `unused_attributes`, one of rustc's own lints: an attribute that does nothing where it is.
//!
//! Ported from rustc 1.100.1: `compiler/rustc_attr_parsing/src/target_checking.rs` and the lists of targets in its `attributes/`,
//! `compiler/rustc_passes/src/check_attr.rs`, `compiler/rustc_expand/src/expand.rs` (what is on a macro's call) and `config.rs` (a `cfg_attr` that gives
//! nothing), and `compiler/rustc_lint/src/levels.rs` (a lint that only a whole crate can set). What rustc refuses to compile is left to it.

use super::attributes::list::{self, Entry, List};
use super::attributes::meta::{self, Inner, Meta};
use super::items::may_be_rewritten;
use crate::Config;
use crate::source::{own_attr_nodes, own_attrs, predicate};
use crate::work::counted;
use ra_ap_syntax::ast::{self, AstNode};
use ra_ap_syntax::{GreenNode, NodeOrToken, SyntaxKind, SyntaxNode, TextSize};
use std::borrow::Cow;
use std::collections::BTreeSet;
use std::ops::Deref;

pub(crate) const GAP: &str = "an attribute that a macro writes or that is in a macro's arguments; one of the file itself that is only of use at a crate's root, or only on a \
     module, and one that repeats another on the `mod` that loads the file; one on an item, or on what is directly in one, that has an attribute which may be a macro; \
     one that a `cfg_attr` gives for a feature or a target of which nagz can't tell whether the run here has it; a `cfg_attr` that gives nothing before a `cfg` that is off; \
     `linker_messages`, `linker_info` and `dead_code_pub_in_binary` at the root of a library";

/// What a finding is: where, what it says, and whether the crate alone sets its level.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Found {
    at: TextSize,
    message: Cow<'static, str>,
    of_crate: bool,
}

/// What takes a finding: the node that has its level, where, what it says, the `cfg` that it is under when one build alone has it, those of a call
/// that is under some, and whether the crate alone sets its level.
type Report<'a> = dyn FnMut(&SyntaxNode, TextSize, Cow<'static, str>, Option<&'static str>, &[String], bool) + 'a;

/// Can `node` have an attribute that this lint reads?
pub(super) fn wants(kind: SyntaxKind) -> bool {
    ast::AnyHasAttrs::can_cast(kind) || super::attributes::is_item_kind(kind)
}

/// Run the lint on the attributes of `node`.
pub(super) fn check(node: &SyntaxNode, config: &Config, report: &mut Report<'_>) {
    if !wants(node.kind()) {
        return;
    }
    // Where a call is an expression, that has its attributes.
    let expr = node.parent().filter(|p| node.kind() == SyntaxKind::MACRO_CALL && p.kind() == SyntaxKind::MACRO_EXPR);
    let node = expr.as_ref().unwrap_or(node);
    if !may_have_one(node.green()) || is_read_with_its_item(node) {
        return;
    }
    let on = &config.features;
    let mut found = Vec::new();
    let list = list::of(node, on);
    if list.entries.is_empty() {
        return;
    }
    // What a `cfg_attr` for a feature or a target gives counts where the run here has it.
    if list.by_build || !list.undecided.is_empty() {
        let [plain, test] = [false, true].map(|test| of_list(&list::here(node, test, config), node, config.edition));
        found.extend(plain.iter().map(|f| (f.clone(), (!test.contains(f)).then_some("cfg(not(test))"))));
        found.extend(test.into_iter().filter(|f| !plain.contains(f)).map(|f| (f, Some("cfg(test)"))));
    } else {
        found.extend(of_list(&list, node, config.edition).into_iter().map(|f| (f, None)));
    }
    if found.is_empty() || node.parent().is_some_and(|around| list::is_removed(&around, on)) || is_a_macro_s(node) {
        return;
    }
    // The attributes of a call are gone with it: what is around it has the level. A loop has those in its body too, which are above what is there.
    let at_level = match node.kind() {
        SyntaxKind::FOR_EXPR | SyntaxKind::LOOP_EXPR | SyntaxKind::WHILE_EXPR => {
            node.children().filter_map(ast::BlockExpr::cast).last().and_then(|body| body.stmt_list()).map(|list| list.syntax().clone())
        }
        _ => node.parent().filter(|_| is_call(node)),
    };
    // Its `cfg`s still say which builds have the call.
    let of_call: Vec<String> = if is_call(node) { own_attrs(node).filter(|text| predicate(text).is_some()).collect() } else { Vec::new() };
    for (Found { at, message, of_crate }, cfg) in found {
        report(at_level.as_ref().unwrap_or(node), at, message, cfg, &of_call, of_crate);
    }
}

type Green = <GreenNode as Deref>::Target;

/// Has the node `green`, or the body of what it is, an attribute that this lint may find something in? Read off the green tree: most nodes have
/// none, and then no node is made.
fn may_have_one(green: &Green) -> bool {
    use SyntaxKind as K;
    let nodes = green.children().filter_map(NodeOrToken::into_node);
    let mut kinds = nodes.map(|n| (SyntaxKind::from(n.kind().0), n));
    kinds.any(|(kind, n)| match kind {
        K::ATTR => may_matter(n),
        // Of a body only what is before all else is an attribute of the item.
        K::ASSOC_ITEM_LIST | K::EXTERN_ITEM_LIST | K::ITEM_LIST | K::STMT_LIST => {
            let first = n.children().filter_map(NodeOrToken::into_node).map(|n| (SyntaxKind::from(n.kind().0), n));
            { first }.take_while(|(kind, _)| matches!(kind, K::ATTR | K::DOC_COMMENT)).any(|(kind, n)| kind == K::ATTR && may_matter(n))
        }
        K::BLOCK_EXPR => {
            let list = n.children().filter_map(NodeOrToken::into_node).find(|n| SyntaxKind::from(n.kind().0) == K::STMT_LIST);
            let first = list.and_then(|list| list.children().find_map(NodeOrToken::into_node));
            first.is_some_and(|n| matches!(SyntaxKind::from(n.kind().0), K::ATTR | K::DOC_COMMENT))
        }
        _ => false,
    })
}

/// Is the attribute `green` one that the lint reads, by its first name? Of docs it looks at an `alias` alone.
fn may_matter(green: &Green) -> bool {
    let mut at = green.children().find_map(NodeOrToken::into_node);
    while let Some(node) = at {
        match node.children().next() {
            Some(NodeOrToken::Node(inner)) => at = Some(inner),
            Some(NodeOrToken::Token(token)) => {
                let name = super::bare(token.text());
                return is_level(name) || matches!(name, "cfg_attr" | "diagnostic" | "doc" | "unsafe") || rule(name).is_some();
            }
            None => return true,
        }
    }
    true
}

/// May an attribute of the item `node` is, or is a part of, be a macro, which may take the others for its own? The body of a function is taken to stay as it is.
fn is_a_macro_s(node: &SyntaxNode) -> bool {
    counted(node.ancestors()).take_while(|n| n.kind() != SyntaxKind::STMT_LIST).any(|n| may_be_rewritten(&n))
}

/// Is `node` the body of something that [`list::written`] gives its `#![..]`s to?
fn is_read_with_its_item(node: &SyntaxNode) -> bool {
    use SyntaxKind as K;
    match node.kind() {
        K::ASSOC_ITEM_LIST | K::EXTERN_ITEM_LIST | K::ITEM_LIST => true,
        K::STMT_LIST => {
            let of = node.parent().and_then(|block| block.parent()).map(|p| p.kind());
            matches!(of, Some(K::EXPR_STMT | K::FN | K::FOR_EXPR | K::LET_STMT | K::LOOP_EXPR | K::WHILE_EXPR))
        }
        _ => false,
    }
}

fn is_call(node: &SyntaxNode) -> bool {
    matches!(node.kind(), SyntaxKind::MACRO_CALL | SyntaxKind::MACRO_EXPR)
}

/// What the lint finds in `list`, the attributes of `node`.
fn of_list(list: &List, node: &SyntaxNode, edition: u16) -> Vec<Found> {
    let mut found = Vec::new();
    if list.removed {
        return found;
    }
    gives_nothing(node, list, &mut found);
    let mut add = |at, message: Cow<'static, str>| found.push(Found { at, message, of_crate: false });
    let attrs = list.entries.iter().enumerate().filter_map(|(i, entry)| match entry {
        Entry::Attr { inner, start, meta, .. } => {
            let name = match meta.path.as_slice() {
                [name] => name,
                [tool, name] if tool == "diagnostic" && name == "do_not_recommend" => "diagnostic::do_not_recommend",
                _ => return None,
            };
            Some(Attr { name, meta, start: *start, inner: *inner, place: i })
        }
        _ => None,
    });
    let attrs: Vec<Attr<'_>> = attrs.collect();
    if attrs.is_empty() {
        return found;
    }
    if let Some(target) = target(node) {
        for attr in &attrs {
            misplaced(attr, target, node, &mut add);
        }
    }
    if is_call(node) {
        for attr in &attrs {
            let on_docs = list.entries.get(attr.place + 1).is_some_and(is_docs);
            if is_level(attr.name) && !on_docs {
                add(attr.start, format!("unused attribute `{}`", attr.name).into());
            }
            empty(attr, node, &mut add);
            repeated_aliases(std::slice::from_ref(attr), &mut add);
        }
        return found;
    }
    for attr in &attrs {
        empty(attr, node, &mut add);
        if is_level(attr.name) && says_no_lint(attr.meta) && !is_of_no_body(node) {
            add(attr.start, "unused attribute".into());
        }
    }
    repeated(&attrs, &mut add);
    macro_uses(&attrs, &mut add);
    if node.kind() != SyntaxKind::SOURCE_FILE {
        repeated_aliases(&attrs, &mut add);
        of_a_crate(&attrs, &mut add);
    }
    on_an_item(&attrs, node, edition, &mut add);
    found
}

/// What takes a finding of a list: where and what it says.
type Add<'a> = dyn FnMut(TextSize, Cow<'static, str>) + 'a;

struct Attr<'a> {
    name: &'a str,
    meta: &'a Meta,
    start: TextSize,
    inner: bool,
    /// Which entry of the list it is.
    place: usize,
}

/// `allow` and its like.
fn is_level(name: &str) -> bool {
    matches!(name, "allow" | "deny" | "expect" | "forbid" | "warn")
}

/// Docs: a comment or `doc = ".."`.
fn is_docs(entry: &Entry) -> bool {
    match entry {
        Entry::Doc { .. } => true,
        Entry::Attr { meta, .. } => meta.has_name("doc") && meta.value_str().is_some(),
        Entry::CfgTrace { .. } | Entry::CfgAttrTrace { .. } => false,
    }
}

/// Is `node` a parameter of what has no body? rustc keeps no attribute of one.
fn is_of_no_body(node: &SyntaxNode) -> bool {
    use SyntaxKind as K;
    let is_param = matches!(node.kind(), K::PARAM | K::SELF_PARAM);
    let of = node.parent().and_then(|list| list.parent()).filter(|_| is_param);
    of.is_some_and(|of| of.kind() != K::CLOSURE_EXPR && !of.children().any(|n| n.kind() == K::BLOCK_EXPR))
}

/// `allow()`, or a reason alone.
fn says_no_lint(meta: &Meta) -> bool {
    match meta.list() {
        Some([]) => true,
        Some([Inner::Meta(one)]) => one.has_name("reason") && one.value_str().is_some(),
        _ => false,
    }
}

/// The `cfg_attr`s of `node` that give nothing: `cfg_attr(unix,)`.
fn gives_nothing(node: &SyntaxNode, list: &List, found: &mut Vec<Found>) {
    let traces = list.entries.iter().filter_map(|entry| match entry {
        Entry::CfgAttrTrace { start, .. } => Some(*start),
        _ => None,
    });
    let traces: BTreeSet<TextSize> = traces.collect();
    if traces.is_empty() {
        return;
    }
    // One in another isn't read where that is off, and has no entry then.
    let read = counted(list::written(node)).filter_map(ast::Attr::cast).filter_map(|attr| {
        let read = meta::Attr::of(&attr);
        read.meta.map(|meta| Meta { range: read.range, ..meta })
    });
    let mut todo: Vec<Meta> = read.collect();
    while let Some(meta) = todo.pop() {
        let at = meta.range.start();
        if !meta.has_name("cfg_attr") || !traces.contains(&at) {
            continue;
        }
        match meta.list() {
            Some([Inner::Meta(_)]) => {
                found.push(Found { at, message: "`#[cfg_attr]` does not expand to any attributes".into(), of_crate: true });
            }
            Some([_, given @ ..]) => todo.extend(given.iter().filter_map(Inner::meta).cloned()),
            _ => {}
        }
    }
}

/// What rustc calls that which `node` is, and `None` where nagz can't tell or no attribute but those of a level may be.
fn target(node: &SyntaxNode) -> Option<&'static str> {
    use SyntaxKind as K;
    let parent = node.parent().map(|p| p.kind());
    let is_assoc = parent == Some(K::ASSOC_ITEM_LIST);
    let is_foreign = parent == Some(K::EXTERN_ITEM_LIST);
    Some(match node.kind() {
        K::CONST if is_assoc => "associated consts",
        K::CONST => "constants",
        K::CONST_PARAM => "const parameters",
        K::ENUM => "enums",
        K::EXTERN_BLOCK => "foreign modules",
        K::EXTERN_CRATE => "extern crates",
        K::FN if is_foreign => "foreign functions",
        K::FN if is_assoc => method(node)?,
        K::FN => "functions",
        K::IMPL if is_of_a_trait(node) => "trait impl blocks",
        K::IMPL => "inherent impl blocks",
        K::LET_STMT => "statements",
        K::LIFETIME_PARAM => "lifetime parameters",
        K::MACRO_CALL | K::MACRO_EXPR => "macro calls",
        K::MACRO_DEF | K::MACRO_RULES => "macro defs",
        K::MATCH_ARM => "match arms",
        K::MODULE => "modules",
        K::RECORD_EXPR_FIELD | K::RECORD_FIELD | K::TUPLE_FIELD => "struct fields",
        K::RECORD_PAT_FIELD => "pattern fields",
        K::STATIC if is_foreign => "foreign statics",
        K::STATIC => "statics",
        K::STRUCT => "structs",
        K::TRAIT => "traits",
        K::TYPE_ALIAS if is_assoc => "associated types",
        K::TYPE_ALIAS if !is_foreign => "type aliases",
        K::TYPE_PARAM => "type parameters",
        K::UNION => "unions",
        K::USE => "use statements",
        K::VARIANT => "enum variants",
        K::BREAK_EXPR => "break expressions",
        K::CLOSURE_EXPR => "closures",
        K::FOR_EXPR => "for loops",
        K::LOOP_EXPR => "loops",
        K::WHILE_EXPR => "while loops",
        // The `#![..]`s in a `match` or in a block.
        K::MATCH_ARM_LIST | K::STMT_LIST => "expressions",
        kind if ast::Expr::can_cast(kind) => "expressions",
        _ => return None,
    })
}

/// What the function `node` of a trait or an `impl` is.
fn method(node: &SyntaxNode) -> Option<&'static str> {
    let has_a_body = || node.children().any(|n| n.kind() == SyntaxKind::BLOCK_EXPR);
    let of = node.parent()?.parent()?;
    Some(match of.kind() {
        SyntaxKind::TRAIT if has_a_body() => "provided trait methods",
        SyntaxKind::TRAIT => "required trait methods",
        _ if is_of_a_trait(&of) => "trait methods in impl blocks",
        _ => "inherent methods",
    })
}

fn is_of_a_trait(node: &SyntaxNode) -> bool {
    ast::Impl::cast(node.clone()).is_some_and(|i| i.trait_().is_some())
}

/// Where an attribute does something.
enum Rule {
    /// There alone: anywhere else rustc warns.
    On(&'static [&'static str]),
    /// rustc warns there. Where else it does nothing, that is an error.
    NotOn(&'static [&'static str]),
    /// At the root of the crate.
    Crate,
}

/// Where the attribute `name` does something, for those that rustc warns of. The lists are those of its parsers, and a test holds them to what rustc says.
fn rule(name: &str) -> Option<Rule> {
    Some(match name {
        "automatically_derived" => Rule::On(&["trait impl blocks"]),
        "cold" => Rule::On(&[
            "closures",
            "foreign functions",
            "functions",
            "inherent methods",
            "provided trait methods",
            "trait methods in impl blocks",
        ]),
        "ignore" | "should_panic" => Rule::On(&["functions"]),
        "link" => Rule::On(&["foreign modules"]),
        "link_name" => Rule::On(&["foreign functions", "foreign statics"]),
        "link_section" => Rule::On(&["functions", "inherent methods", "provided trait methods", "statics", "trait methods in impl blocks"]),
        "macro_escape" | "macro_use" => Rule::On(&["extern crates", "modules"]),
        "macro_export" => Rule::On(&["macro defs"]),
        "must_use" => Rule::On(&[
            "enums",
            "foreign functions",
            "functions",
            "inherent methods",
            "provided trait methods",
            "required trait methods",
            "structs",
            "traits",
            "unions",
        ]),
        "no_implicit_prelude" | "path" => Rule::On(&["modules"]),
        // On a constant another lint has it, and on a closure it is an error.
        "no_mangle" => Rule::On(&["closures", "constants", "functions", "inherent methods", "statics", "trait methods in impl blocks"]),

        "deprecated" => Rule::NotOn(&["closures", "expressions", "macro calls", "match arms", "statements"]),
        "export_name" | "non_exhaustive" | "track_caller" => Rule::NotOn(&["macro calls", "macro defs", "match arms", "struct fields"]),
        "inline" => Rule::NotOn(&[
            "associated consts",
            "foreign functions",
            "macro calls",
            "macro defs",
            "match arms",
            "required trait methods",
            "struct fields",
        ]),
        "link_ordinal" | "naked" | "proc_macro" | "proc_macro_attribute" | "proc_macro_derive" | "repr" | "used" => {
            Rule::NotOn(&["macro calls"])
        }
        "no_link" => Rule::NotOn(&["macro defs", "match arms", "struct fields"]),
        "target_feature" => Rule::NotOn(&["macro calls", "macro defs", "match arms", "statements", "struct fields"]),

        "crate_name" | "crate_type" | "feature" | "no_builtins" | "no_main" | "no_std" | "recursion_limit" | "type_length_limit"
        | "windows_subsystem" => Rule::Crate,
        _ => return None,
    })
}

/// An attribute on what it can't be on.
fn misplaced(attr: &Attr<'_>, target: &'static str, node: &SyntaxNode, add: &mut Add<'_>) {
    let Some(rule) = rule(attr.name) else { return };
    let name = attr.name;
    let is_wrong = match rule {
        Rule::On(places) => !places.contains(&target),
        // A field in a value is an error.
        Rule::NotOn(places) => places.contains(&target) && node.kind() != SyntaxKind::RECORD_EXPR_FIELD,
        Rule::Crate => {
            let message = if attr.inner {
                format!("the `#![{name}]` attribute can only be used at the crate root")
            } else {
                format!("crate-level attribute should be an inner attribute: add an exclamation mark: `#![{name}]`")
            };
            add(attr.start, message.into());
            return;
        }
    };
    if !is_wrong {
        return;
    }
    // rustc points at the name, and looks at each thing that a `repr` says.
    let at = attr.meta.range.start();
    let mut say = |args: &str| add(at, format!("the `{name}{args}` attribute cannot be used on {target}").into());
    match attr.meta.list().filter(|_| name == "repr") {
        None => say(""),
        Some([]) => say("()"),
        Some(all) => {
            for one in all.iter().filter_map(Inner::meta).filter_map(Meta::ident) {
                say(&if one == "align" { "(align(...))".to_string() } else { format!("({one})") });
            }
        }
    }
}

/// `repr()` and its like, with an empty list.
fn empty(attr: &Attr<'_>, node: &SyntaxNode, add: &mut Add<'_>) {
    if !matches!(attr.meta.list(), Some([])) {
        return;
    }
    match attr.name {
        "feature" | "repr" | "target_feature" => add(attr.start, "unused attribute".into()),
        // Of this one rustc points at the list.
        "macro_use" => {
            let start = attr.meta.range.start();
            let mut tokens = counted(node.descendants_with_tokens()).filter(|e| e.kind() == SyntaxKind::L_PAREN);
            if let Some(open) = tokens.find(|e| e.text_range().start() > start) {
                add(open.text_range().start(), "unused attribute".into());
            }
        }
        _ => {}
    }
}

/// Of these the first counts, and rustc says that the others do nothing.
fn repeated(attrs: &[Attr<'_>], add: &mut Add<'_>) {
    let mut seen = BTreeSet::new();
    for attr in attrs {
        let is_word = attr.meta.is_word();
        // One that rustc can't read isn't there.
        let is_read = match attr.name {
            "automatically_derived"
            | "cold"
            | "diagnostic::do_not_recommend"
            | "macro_escape"
            | "naked"
            | "no_builtins"
            | "no_implicit_prelude"
            | "no_link"
            | "no_main"
            | "no_mangle"
            | "no_std"
            | "non_exhaustive"
            | "track_caller"
            | "used" => is_word,
            "crate_name" | "export_name" | "link_name" | "link_section" | "path" | "recursion_limit" | "type_length_limit"
            | "windows_subsystem" => attr.meta.value_str().is_some(),
            "ignore" | "must_use" => is_word || attr.meta.value_str().is_some(),
            "inline" | "macro_export" => is_word || matches!(attr.meta.list(), Some([Inner::Meta(_)])),
            "should_panic" => true,
            _ => false,
        };
        if is_read && !seen.insert(attr.name) {
            add(attr.start, "unused attribute".into());
        }
    }
}

/// `macro_use` beside one that already takes every macro.
fn macro_uses(attrs: &[Attr<'_>], add: &mut Add<'_>) {
    let uses = || attrs.iter().filter(|a| a.name == "macro_use" && !matches!(a.meta.list(), Some([])));
    let Some(all) = uses().find(|a| a.meta.is_word()) else { return };
    for other in uses().filter(|a| a.place != all.place) {
        add(other.start, "unused attribute".into());
    }
}

/// `#[doc(alias = "a")]` where it has that alias already.
fn repeated_aliases(attrs: &[Attr<'_>], add: &mut Add<'_>) {
    let mut seen = BTreeSet::new();
    let docs = attrs.iter().filter(|a| a.name == "doc").filter_map(|a| a.meta.list()).flatten().filter_map(Inner::meta);
    for alias in docs.filter(|m| m.has_name("alias")) {
        let all: Vec<&meta::Lit> = match &alias.args {
            meta::Args::Word => continue,
            meta::Args::Value(one) => vec![one],
            meta::Args::List(all) => all.iter().filter_map(|i| if let Inner::Lit(one) = i { Some(one) } else { None }).collect(),
        };
        for one in all {
            if one.string().is_some_and(|text| !seen.insert(text)) {
                add(one.range.start(), "doc alias is duplicated".into());
            }
        }
    }
}

/// The lints that rustc sets for a whole crate alone (`crate_level_only`), and the groups that have some. `unused_crate_dependencies` is left out: cargo sets it
/// by `--force-warn` for its own `unused_dependencies`, and then rustc says nothing of an attribute that names it.
fn crate_lints(name: &str) -> &'static [&'static str] {
    const OF_A_CRATE: &[&str] = &[
        "confusable_idents",
        "dead_code_pub_in_binary",
        "ill_formed_attribute_input",
        "linker_info",
        "linker_messages",
        "macro_expanded_macro_exports_accessed_by_absolute_paths",
        "mixed_script_confusables",
        "non_ascii_idents",
        "rust_2021_prefixes_incompatible_syntax",
        "rust_2024_guarded_string_incompatible_syntax",
        "text_direction_codepoint_in_comment",
        "text_direction_codepoint_in_literal",
        "uncommon_codepoints",
        "unknown_crate_types",
    ];
    match name {
        "future_incompatible" => &["ill_formed_attribute_input", "macro_expanded_macro_exports_accessed_by_absolute_paths"],
        "rust_2021_compatibility" => &["rust_2021_prefixes_incompatible_syntax"],
        "rust_2024_compatibility" => &["rust_2024_guarded_string_incompatible_syntax"],
        _ => OF_A_CRATE.iter().position(|lint| *lint == name).map_or(&[], |at| &OF_A_CRATE[at..=at]),
    }
}

/// The level of a lint that only a whole crate can set. rustc says it of the first such lint alone, by the attribute that sets it last.
fn of_a_crate(attrs: &[Attr<'_>], add: &mut Add<'_>) {
    let named = attrs.iter().filter(|a| is_level(a.name)).flat_map(|attr| {
        let lints = attr.meta.list().into_iter().flatten().filter_map(Inner::meta).filter(|lint| lint.is_word());
        lints.filter_map(|lint| lint.ident().map(|name| (attr.name, name, lint.range.start())))
    });
    let mut first = None;
    let mut last = None;
    for (level, name, at) in named {
        let of = crate_lints(name);
        first = first.or(of.first());
        if first.is_some_and(|first| of.contains(first)) {
            last = Some((level, name, at));
        }
    }
    if let Some((level, name, at)) = last {
        add(at, format!("{level}({name}) is ignored unless specified at crate level").into());
    }
}

/// What an attribute does nothing for by the rest of the item.
fn on_an_item(attrs: &[Attr<'_>], node: &SyntaxNode, edition: u16, add: &mut Add<'_>) {
    use SyntaxKind as K;
    let named = |name: &'static str| attrs.iter().filter(move |a| a.name == name);
    // The name that an `export_name` gives is the one that counts.
    if named("export_name").next().is_some()
        && let Some(plain) = named("no_mangle").next()
    {
        let of = |name: &str| if edition >= 2024 { format!("`#[unsafe({name})]`") } else { format!("`#[{name}]`") };
        add(plain.start, format!("{} attribute may not be used in combination with {}", of("no_mangle"), of("export_name")).into());
    }
    match node.kind() {
        K::CONST | K::FN | K::TYPE_ALIAS => {
            let of = node.parent().filter(|p| p.kind() == K::ASSOC_ITEM_LIST).and_then(|p| p.parent());
            if of.is_some_and(|of| is_of_a_trait(&of)) {
                named("deprecated").for_each(|a| add(a.start, "this `#[deprecated]` annotation has no effect".into()));
            }
            // Of several `inline`s the first counts.
            let inline = named("inline").find(|a| matches!(a.meta.args, meta::Args::Word | meta::Args::List(_)));
            if node.kind() == K::FN
                && node.children().any(|n| n.kind() == K::BLOCK_EXPR)
                && let Some(inline) = inline
                && !matches!(inline.meta.list(), Some([Inner::Meta(how)]) if how.has_name("never"))
                && (named("no_mangle").next().is_some() || named("export_name").next().is_some())
            {
                add(inline.start, "`#[inline]` is ignored on externally exported functions".into());
            }
        }
        K::EXTERN_BLOCK => {
            let abi = ast::ExternBlock::cast(node.clone()).and_then(|b| b.abi()).and_then(|abi| abi.abi_string());
            if abi.is_some_and(|abi| ast::AstToken::text(&abi).trim_start_matches('r').trim_matches('#') == "\"Rust\"") {
                // rustc has the first alone.
                if let Some(first) = named("link").next() {
                    add(first.start, "attribute should be applied to an `extern` block with non-Rust ABI".into());
                }
            }
        }
        K::MODULE => {
            if let Some(path) = named("path").next().filter(|_| !needs_its_path(node)) {
                add(path.start, "unused attribute".into());
            }
        }
        _ => {}
    }
}

/// Is the module `node` in a file of its own, or has it one that is, or that a `#[path]` puts somewhere? A macro's call in it may write one.
fn needs_its_path(node: &SyntaxNode) -> bool {
    let mut todo = vec![node.clone()];
    while let Some(module) = todo.pop() {
        let Some(items) = module.children().find(|n| n.kind() == SyntaxKind::ITEM_LIST) else { return true };
        for item in counted(items.children()) {
            match item.kind() {
                SyntaxKind::MACRO_CALL => return true,
                SyntaxKind::MODULE => {
                    if own_attr_nodes(&item).any(|a| crate::modtree::attr_text(&a).contains("path=")) {
                        return true;
                    }
                    todo.push(item);
                }
                _ => {}
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::super::tests::{found, places, places_with};
    use crate::{Config, Lint};

    // The answers in these tests are rustc 1.100.1's (2026-12-27).

    fn of(text: &str) -> Vec<(u32, u32)> {
        places(Lint::UnusedAttributes, text)
    }

    fn messages(text: &str) -> Vec<String> {
        found(Lint::UnusedAttributes, text).into_iter().map(|(_, _, message)| message).collect()
    }

    #[test]
    fn what_it_says_has_the_name_of_what_the_attribute_is_on() {
        let on = |text: &str| messages(text).concat();
        assert_eq!(on("#[cold]\nstruct S;"), "the `cold` attribute cannot be used on structs");
        assert_eq!(on("extern \"C\" {\n#[cold]\nstatic A: u8; }"), "the `cold` attribute cannot be used on foreign statics");
        assert_eq!(on("trait T {\n#[cold]\nfn f(); }"), "the `cold` attribute cannot be used on required trait methods");
        assert_eq!(on("fn f() {\n#[cold]\nwhile g() {} }"), "the `cold` attribute cannot be used on while loops");
        assert_eq!(on("fn f() { {\n#![cold]\n1 } }"), "the `cold` attribute cannot be used on expressions");
        assert_eq!(on("fn f() { match 1 {\n#![cold]\n_ => {} } }"), "the `cold` attribute cannot be used on expressions");
        assert_eq!(on("fn f(\n#[cfg_attr(all(), allow())]\na: u8) {}"), "unused attribute");
        assert_eq!(on("#[no_std]\nfn f() {}"), "crate-level attribute should be an inner attribute: add an exclamation mark: `#![no_std]`");
        assert_eq!(on("mod m {\n#![no_std]\n}"), "the `#![no_std]` attribute can only be used at the crate root");
    }

    #[test]
    fn it_points_at_the_name_or_at_the_whole_attribute() {
        assert_eq!(of("#[cold]\n#[cold]\nstruct S;"), [(1, 3), (2, 1), (2, 3)]);
        assert_eq!(of("#[unsafe(no_mangle)]\nstruct S;"), [(1, 10)]);
        assert_eq!(of("#[cfg_attr(all(), unsafe(no_mangle), unsafe(no_mangle))]\nstruct S;"), [(1, 26), (1, 38), (1, 45)]);
        assert_eq!(of("#[macro_use]\n#[macro_use( )]\nextern crate a;"), [(2, 12)]);
        // The one that takes all has the others do nothing, before it too.
        assert_eq!(of("#[macro_use(a)]\n#[macro_use]\n#[macro_use(b)]\nextern crate c;"), [(1, 1), (3, 1)]);
        assert_eq!(of("#[doc(alias(\"a\", \"b\", \"a\"))]\nstruct S;"), [(1, 23)]);
    }

    #[test]
    fn a_macro_s_call_has_no_use_for_most() {
        assert_eq!(
            messages("#[repr(C, align(8))]\nm! {}"),
            ["the `repr(C)` attribute cannot be used on macro calls", "the `repr(align(...))` attribute cannot be used on macro calls"]
        );
        assert_eq!(messages("fn f() {\n#[allow(a)]\nm!(); }"), ["unused attribute `allow`"]);
        // The docs after it have the finding, which is another lint's.
        assert_eq!(of("#[allow(a)]\n/// b\nm! {}"), []);
        assert_eq!(of("#[allow(a)]\n#[doc = \"b\"]\nm! {}"), []);
        assert_eq!(of("#[allow(a)]\n#[doc(hidden)]\nm! {}"), [(1, 1)]);
        // Its own `allow` is gone with it.
        assert_eq!(of("#[allow(unused_attributes)]\nm! {}"), [(1, 1)]);
        assert_eq!(of("#[allow(unused_attributes)]\nmod n {\n#[allow(a)]\nm! {}\n}"), []);
    }

    /// The weekly run's, at seed 3158465886293413955 (#275).
    #[test]
    fn a_call_that_no_build_here_has_is_left_out_by_its_own_cfg() {
        let with = |text: &str, only_built: bool| {
            let mut config = Config::default();
            config.only_built = only_built;
            places_with(Lint::UnusedAttributes, text, config)
        };
        for off in ["feature = \"a\"", "target_os = \"none\"", "all(test, target_os = \"none\")"] {
            for text in [format!("#[cfg({off})]\n#[deny(a)]\nm!();"), format!("fn f() {{\n#[cfg({off})] #[deny(a)]\nm!(); }}")] {
                assert_eq!(with(&text, true), [], "{text}");
                // `check-cfg-off` asks for what such a `cfg` leaves out too.
                assert_eq!(with(&text, false).len(), 1, "{text}");
            }
        }
        for on in ["test", "not(test)", "not(target_os = \"none\")"] {
            assert_eq!(with(&format!("#[cfg({on})]\n#[deny(a)]\nm!();"), true), [(2, 1)], "{on}");
        }
        assert_eq!(with("#[cfg(test)]\n#[cfg_attr(not(test), deny(a))]\nm!();", true), []);
    }

    #[test]
    fn a_cfg_attr_that_gives_nothing_has_the_level_of_the_crate() {
        assert_eq!(of("#[allow(unused_attributes)]\n#[cfg_attr(unix,)]\nstruct S;"), [(2, 1)]);
        assert_eq!(of("#![allow(unused_attributes)]\n#[cfg_attr(unix,)]\nstruct S;"), []);
        assert_eq!(of("#[cfg(any())]\nmod m {\n#[cfg_attr(unix,)]\nstruct S;\n}"), []);
        assert_eq!(of("#[cfg_attr(all(), cfg_attr(unix,))]\n#[cfg_attr(any(), cfg_attr(unix,))]\nstruct S;"), [(1, 19)]);
    }

    #[test]
    fn a_path_is_of_use_where_a_module_in_it_has_a_file() {
        let of_module = |inside: &str| of(&format!("#[path = \"a\"]\nmod m {{ {inside} }}"));
        assert_eq!(of_module(""), [(1, 1)]);
        assert_eq!(of_module("mod b {}"), [(1, 1)]);
        assert_eq!(of_module("mod b;"), []);
        assert_eq!(of_module("mod b { mod c; }"), []);
        // One in a function isn't counted.
        assert_eq!(of_module("fn f() { mod b; }"), [(1, 1)]);
        assert_eq!(of_module("m! {}"), []);
        assert_eq!(of("#[path = \"a.rs\"]\nmod m;"), []);
    }

    #[test]
    fn a_name_is_written_as_the_edition_has_it() {
        let text = "#[unsafe(no_mangle)]\n#[unsafe(export_name = \"a\")]\nfn f() {}";
        let said = |edition| {
            let mut config = Config::default();
            config.edition = edition;
            config.set(Lint::UnusedAttributes, crate::Level::Warn);
            crate::lint_source(text, &config).into_iter().map(|f| f.message).collect::<Vec<_>>()
        };
        assert_eq!(said(2021), ["`#[no_mangle]` attribute may not be used in combination with `#[export_name]`"]);
        assert_eq!(said(2024), ["`#[unsafe(no_mangle)]` attribute may not be used in combination with `#[unsafe(export_name)]`"]);
    }

    #[test]
    fn what_a_macro_may_rewrite_is_left_alone() {
        assert_eq!(of("#[bridge]\nmod m {\n#[cold]\nstruct S;\n}"), []);
        assert_eq!(of("#[object]\nimpl S {\n#[must_use]\nconst A: u8 = 1;\n}"), []);
        // It keeps the body of a function.
        assert_eq!(of("#[tokio::main]\nasync fn main() {\n#[allow(unused)]\nprintln!();\n}"), [(3, 1)]);
    }

    #[test]
    fn in_a_file_what_the_root_alone_may_have_is_left_to_rustc() {
        assert_eq!(of("#![no_std]\n#![macro_use]\n#![allow(non_ascii_idents)]\n"), []);
        assert_eq!(of("#![no_std]\n#![no_std]\n#![allow()]\n"), [(2, 1), (3, 1)]);
    }

    #[test]
    fn one_that_a_build_alone_has_is_found_there() {
        let text = "#[inline]\n#[cfg_attr(test, inline)]\nfn f() {}\n#[cfg_attr(not(test), cold)]\nstruct S;";
        assert_eq!(places_with(Lint::UnusedAttributes, text, Config::default()), [(2, 18), (4, 23)]);
        assert_eq!(of("#[inline]\n#[cfg_attr(feature = \"a\", inline)]\nfn f() {}"), []);
    }

    /// #42: seed 1004 at 60 cases.
    #[test]
    fn one_for_a_target_is_found_where_the_run_here_has_it() {
        let here = "not(target_os = \"none\")";
        let on = |cfg: &str, given: &str, item: &str| of(&format!("#[cfg_attr({cfg}, {given})]\n{item}")).len();
        assert_eq!(on(here, "allow(a)", "m!();"), 1);
        assert_eq!(on(&format!("all(test, {here})"), "allow(a)", "m!();"), 1);
        assert_eq!(on("target_os = \"none\"", "allow(a)", "m!();"), 0);
        assert_eq!(on("feature = \"a\"", "allow(a)", "m!();"), 0);
        assert_eq!(on("not(feature = \"a\")", "allow(a)", "m!();"), 1);
        assert_eq!(on(here, "cold", "struct S;"), 1);
        assert_eq!(on(here, &format!("cfg_attr({here}, cold)"), "struct S;"), 1);
        assert_eq!(on(here, "cfg(target_os = \"none\"), cold", "struct S;"), 0);
        // Docs after it have the finding.
        assert_eq!(on(here, "allow(a), doc = \"b\"", "m!();"), 0);
        // No build here has what is around it.
        let mut built = Config::default();
        built.only_built = true;
        let off = "#[cfg(target_os = \"none\")]\nmod m {\n#[cfg_attr(not(target_os = \"none\"), cold)]\nstruct S;\n}";
        assert_eq!(places_with(Lint::UnusedAttributes, off, built), []);
        // A build script may set any name.
        let mut config = Config::default();
        config.features.insert(crate::cfg::ANY_NAME.to_string());
        assert_eq!(places_with(Lint::UnusedAttributes, "#[cfg_attr(not(a), cold)]\nstruct S;", config), []);
    }
}
