//! Lints of clippy's `restriction` group that forbid a way to write something: [`LINTS`]. `precedence_bits` is with
//! `precedence`, in [`super::expressions`].
//!
//! Each is an early pass in clippy, ported from its file (rust-clippy at `rust-1.100.0`): what is written decides it. They look
//! at what every file has and are off unless something turns them on, so they first ask whether anything does ([`Demand`]).

use super::attributes::is_item_kind;
use super::items::{is_no_item, visibility};
use super::literals::{is_expression, suffix};
use super::scan::{Demand, wanted};
use super::{Place, Sink, leading};
use crate::source::{cfg_attr, head_start, own_attrs, predicate};
use crate::work::counted;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode};
use ra_ap_syntax::{GreenNode, NodeOrToken, SyntaxKind, SyntaxNode};
use std::ops::Deref;

/// The lints of this module.
pub(super) const LINTS: &[Lint] = &[
    Lint::ElseIfWithoutElse,
    Lint::FieldScopedVisibilityModifiers,
    Lint::PartialPubFields,
    Lint::PubUse,
    Lint::PubWithShorthand,
    Lint::PubWithoutShorthand,
    Lint::SeparatedLiteralSuffix,
    Lint::SingleCharLifetimeNames,
    Lint::UnnecessarySelfImports,
    Lint::UnneededFieldPattern,
    Lint::UnseparatedLiteralSuffix,
];

const ANY: Demand = Demand::of(LINTS);
const ON_FIELDS: Demand = Demand::of(&[Lint::FieldScopedVisibilityModifiers, Lint::PartialPubFields]);
const ON_ITEMS: Demand = Demand::of(&[Lint::PubWithShorthand, Lint::PubWithoutShorthand]);
const ON_PUB: Demand = Demand::of(&[
    Lint::FieldScopedVisibilityModifiers,
    Lint::PartialPubFields,
    Lint::PubUse,
    Lint::PubWithShorthand,
    Lint::PubWithoutShorthand,
]);
const ON_SUFFIXES: Demand = Demand::of(&[Lint::SeparatedLiteralSuffix, Lint::UnseparatedLiteralSuffix]);
/// Those whose findings in a macro's arguments [`may_matter`] looks for.
const IN_ARGUMENTS: Demand = Demand::of(&[
    Lint::ElseIfWithoutElse,
    Lint::FieldScopedVisibilityModifiers,
    Lint::PartialPubFields,
    Lint::PrecedenceBits,
    Lint::PubUse,
    Lint::PubWithShorthand,
    Lint::PubWithoutShorthand,
    Lint::SeparatedLiteralSuffix,
    Lint::SingleCharLifetimeNames,
    Lint::UnneededFieldPattern,
    Lint::UnseparatedLiteralSuffix,
]);

/// The kinds of node that [`check`] is for.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    use SyntaxKind as K;
    matches!(kind, K::IF_EXPR | K::LIFETIME_PARAM | K::LITERAL | K::RECORD_PAT) || is_item_kind(kind)
}

/// Run the lints of this module on `node`.
pub(super) fn check(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    use SyntaxKind as K;
    if !ANY.is_there() {
        return;
    }
    let sink: &mut Sink<'_> = &mut |lint, at: &SyntaxNode, start, message| {
        if is_built(at, config, outside) {
            sink(lint, at, start, message);
        }
    };
    match node.kind() {
        K::IF_EXPR if wanted(Lint::ElseIfWithoutElse) => else_if(node, sink),
        K::LIFETIME_PARAM if wanted(Lint::SingleCharLifetimeNames) => lifetime(node, sink),
        K::LITERAL if ON_SUFFIXES.is_there() => number(node, sink),
        K::RECORD_PAT if wanted(Lint::UnneededFieldPattern) => fields_of_pattern(node, config, sink),
        kind if is_item_kind(kind) => {
            if ON_ITEMS.is_there() {
                restricted(node, sink);
            }
            if kind == K::STRUCT && ON_FIELDS.is_there() {
                fields(node, config, sink);
            }
            if kind == K::USE {
                import(node, sink);
            }
        }
        _ => {}
    }
}

/// Is `node` known to be in a build here, with the macro calls that it is in the arguments of?
/// Not when a `cfg_attr` on it or around it gives a `cfg`: whether that one is on isn't asked.
pub(super) fn is_built(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>) -> bool {
    let calls = std::iter::successors(outside, |p| p.outside).map(|p| p.call);
    std::iter::once(node).chain(calls).all(|n| {
        let mut predicates = Vec::new();
        for attribute in n.ancestors().flat_map(|a| own_attrs(&a)) {
            if gives_a_cfg(&attribute) {
                return false;
            }
            predicates.extend(predicate(&attribute).map(str::to_string));
        }
        config.surely_built(predicates.iter())
    })
}

/// Does a `cfg` on `node` itself leave it out of the build here with `cfg(test)`, or without it, as `test` says? Where that isn't known, no.
pub(super) fn is_left_out(node: &SyntaxNode, config: &Config, test: bool) -> bool {
    // Nearly none has an attribute: the green tree says so without a node made.
    leading(node).next().is_some() && own_attrs(node).any(|a| predicate(&a).is_some_and(|p| config.surely_here(p, test) == Some(false)))
}

/// Is `node` known to be in no build here, by a `cfg` on itself?
pub(super) fn is_in_no_build(node: &SyntaxNode, config: &Config) -> bool {
    [false, true].iter().all(|&test| is_left_out(node, config, test))
}

/// Has `node` an attribute or a doc comment before it? Those of a statement that is an expression are the expression's.
pub(super) fn has_attributes(node: &SyntaxNode) -> bool {
    leading(node).next().is_some() || inner_of_a_statement(node).is_some_and(|e| leading(&e).next().is_some())
}

/// As [`is_left_out`], for a statement, or the value at the end of a block.
pub(super) fn is_statement_left_out(node: &SyntaxNode, config: &Config, test: bool) -> bool {
    is_left_out(node, config, test) || inner_of_a_statement(node).is_some_and(|e| is_left_out(&e, config, test))
}

fn inner_of_a_statement(node: &SyntaxNode) -> Option<SyntaxNode> {
    node.first_child().filter(|_| node.kind() == SyntaxKind::EXPR_STMT)
}

/// Is the attribute `cfg_attr(a, cfg(b))`? `cfg_attr(a, doc(cfg(b)))` isn't.
pub(super) fn gives_a_cfg(attribute: &str) -> bool {
    cfg_attr(attribute).is_some_and(|(_, given)| given.into_iter().any(|a| predicate(a).is_some() || gives_a_cfg(a)))
}

/// Can the token have one of these lints find something in the arguments of a macro of std's? `last` is the kind of the token
/// before it, and `solid` that of the one before that is no space.
pub(super) fn may_matter(kind: SyntaxKind, text: &str, last: SyntaxKind, solid: SyntaxKind) -> bool {
    use SyntaxKind as K;
    match kind {
        K::IF_KW => solid == K::ELSE_KW && wanted(Lint::ElseIfWithoutElse),
        K::INT_NUMBER | K::FLOAT_NUMBER => ON_SUFFIXES.is_there() && suffix(text).is_some(),
        K::L_ANGLE | K::R_ANGLE => kind == last && wanted(Lint::PrecedenceBits),
        K::LIFETIME_IDENT => is_short(text) && wanted(Lint::SingleCharLifetimeNames),
        K::PUB_KW => ON_PUB.is_there(),
        K::UNDERSCORE => solid == K::COLON && wanted(Lint::UnneededFieldPattern),
        _ => false,
    }
}

/// Is one of the lints that [`may_matter`] is for on?
pub(super) fn is_on() -> bool {
    IN_ARGUMENTS.is_there()
}

/// `if a {} else if b {}`, reported at the last `if`.
fn else_if(node: &SyntaxNode, sink: &mut Sink<'_>) {
    let Some(ast::ElseBranch::IfExpr(last)) = ast::IfExpr::cast(node.clone()).and_then(|e| e.else_branch()) else { return };
    if last.else_token().is_none() {
        let message = "`if` expression with an `else if`, but without a final `else`";
        sink(Lint::ElseIfWithoutElse, node, head_start(last.syntax()), message.into());
    }
}

/// Is `'a` a name of one byte? `'r#a` is the name `'a`.
fn is_short(lifetime: &str) -> bool {
    lifetime.strip_prefix("'r#").or_else(|| lifetime.strip_prefix('\'')).is_some_and(|name| name.len() <= 1)
}

fn lifetime(node: &SyntaxNode, sink: &mut Sink<'_>) {
    let Some(name) = ast::LifetimeParam::cast(node.clone()).and_then(|p| p.lifetime()) else { return };
    if is_short(name.text()) {
        let message = "single-character lifetime names are likely uninformative";
        sink(Lint::SingleCharLifetimeNames, node, name.syntax().text_range().start(), message.into());
    }
}

/// `1u8` and `1_u8`.
fn number(node: &SyntaxNode, sink: &mut Sink<'_>) {
    let Some(token) = node.first_token().filter(|t| matches!(t.kind(), SyntaxKind::INT_NUMBER | SyntaxKind::FLOAT_NUMBER)) else { return };
    let Some((suffix, separated)) = suffix(token.text()) else { return };
    if !is_expression(node) {
        return;
    }
    let ty = if suffix.starts_with('f') { "float" } else { "integer" };
    let (lint, message) = if separated {
        (Lint::SeparatedLiteralSuffix, format!("{ty} type suffix should not be separated by an underscore"))
    } else {
        (Lint::UnseparatedLiteralSuffix, format!("{ty} type suffix should be separated by an underscore"))
    };
    sink(lint, node, token.text_range().start(), message.into());
}

/// Is a field of `node` always there when `node` is? A `cfg_attr` may give it a `cfg`.
pub(super) fn is_kept(field: &SyntaxNode, node: &SyntaxNode, config: &Config) -> bool {
    let mut has_cfg = false;
    for attribute in own_attrs(field) {
        if gives_a_cfg(&attribute) {
            return false;
        }
        has_cfg |= attribute.starts_with("cfg(");
    }
    !has_cfg || super::impls::is_there_with(field, node, config)
}

/// `S { a: _, b }`, reported at each `a: _`, and `S { a: _ }`, reported at the whole pattern.
fn fields_of_pattern(node: &SyntaxNode, config: &Config, sink: &mut Sink<'_>) {
    let Some(list) = ast::RecordPat::cast(node.clone()).and_then(|p| p.record_pat_field_list()) else { return };
    let fields: Vec<_> = counted(list.fields()).collect();
    let is_wild = |f: &&ast::RecordPatField| matches!(f.pat(), Some(ast::Pat::WildcardPat(_)));
    let wild: Vec<_> = fields.iter().filter(is_wild).collect();
    if wild.is_empty() || !fields.iter().all(|f| is_kept(f.syntax(), node, config)) {
        return;
    }
    if wild.len() == fields.len() {
        let message = "all the struct fields are matched to a wildcard pattern, consider using `..`";
        sink(Lint::UnneededFieldPattern, node, head_start(node), message.into());
        return;
    }
    for field in wild {
        let message = "you matched a field with a wildcard pattern, consider using `..` instead";
        sink(Lint::UnneededFieldPattern, node, head_start(field.syntax()), message.into());
    }
}

/// `pub(crate)` and `pub(in crate)` on an item.
fn restricted(node: &SyntaxNode, sink: &mut Sink<'_>) {
    let Some((vis, inner)) = visibility(node).and_then(|v| v.visibility_inner().map(|i| (v, i))) else { return };
    if is_no_item(node) {
        return;
    }
    let (lint, message) = if inner.in_token().is_none() {
        (Lint::PubWithShorthand, "usage of `pub` without `in`")
    } else if inner.path().is_some_and(|p| matches!(p.syntax().text().to_string().as_str(), "crate" | "self" | "super")) {
        (Lint::PubWithoutShorthand, "usage of `pub` with `in`")
    } else {
        // `pub(in crate::a)` has no other form.
        return;
    };
    sink(lint, node, head_start(vis.syntax()), message.into());
}

/// The visibilities of a struct's fields. An attribute on a field sets no level here: clippy looks at the struct.
fn fields(node: &SyntaxNode, config: &Config, sink: &mut Sink<'_>) {
    let list = node.children().find(|n| matches!(n.kind(), SyntaxKind::RECORD_FIELD_LIST | SyntaxKind::TUPLE_FIELD_LIST));
    let Some(list) = list else { return };
    let fields: Vec<_> =
        counted(list.children()).filter(|n| matches!(n.kind(), SyntaxKind::RECORD_FIELD | SyntaxKind::TUPLE_FIELD)).collect();
    let kept: Vec<_> = fields.iter().map(|f| is_kept(f, node, config)).collect();
    // Whether the first field is `pub`: a `pub(crate)` counts as one that isn't.
    let mut first = None;
    let mut mixed = !kept.iter().all(|k| *k);
    for (field, is_kept) in fields.iter().zip(kept) {
        let vis = visibility(field);
        let inner = vis.as_ref().and_then(ast::Visibility::visibility_inner);
        let is_pub = vis.is_some() && inner.is_none();
        if !mixed && is_pub != *first.get_or_insert(is_pub) {
            mixed = true;
            sink(Lint::PartialPubFields, node, head_start(field), "mixed usage of pub and non-pub fields".into());
        }
        if is_kept
            && let Some(path) = inner.and_then(|i| i.path())
            && path.syntax().first_token().is_some_and(|t| t.kind() != SyntaxKind::SELF_KW)
        {
            sink(Lint::FieldScopedVisibilityModifiers, node, head_start(field), "scoped visibility modifier on a field".into());
        }
    }
}

fn import(node: &SyntaxNode, sink: &mut Sink<'_>) {
    if wanted(Lint::PubUse) && visibility(node).is_some_and(|v| v.visibility_inner().is_none()) {
        sink(Lint::PubUse, node, head_start(node), "using `pub use`".into());
    }
    if wanted(Lint::UnnecessarySelfImports)
        && let Some(tree) = ast::Use::cast(node.clone()).and_then(|u| u.use_tree())
    {
        self_import(node, &tree, true, sink);
    }
}

/// `a::{self}` or `a::self` in `tree`, reported at the whole `use` when that is all there is in it.
fn self_import(node: &SyntaxNode, tree: &ast::UseTree, is_all: bool, sink: &mut Sink<'_>) {
    let start = || if is_all { head_start(node) } else { tree.syntax().text_range().start() };
    let Some(list) = tree.use_tree_list() else {
        // Read off the green tree first: most imports have no `self`, and then no node is made.
        if !says_self(tree.syntax().green()) {
            return;
        }
        let path = tree.path().filter(|_| tree.star_token().is_none());
        if path.is_some_and(|p| p.qualifier().is_some() && p.segment().is_some_and(|s| s.syntax().text() == "self")) {
            sink(Lint::UnnecessarySelfImports, node, start(), "import ending with `::self`".into());
        }
        return;
    };
    let mut trees = counted(list.use_trees());
    if let (Some(one), None) = (trees.next(), trees.next())
        && one.use_tree_list().is_none()
        && one.star_token().is_none()
        && one.path().is_some_and(|p| p.syntax().text() == "self")
    {
        if tree.path().is_some() {
            sink(Lint::UnnecessarySelfImports, node, start(), "import ending with `::{self}`".into());
        }
        return;
    }
    for tree in list.use_trees() {
        self_import(node, &tree, false, sink);
    }
}

/// Is there a `self` in the tokens of `green`?
fn says_self(green: &<GreenNode as Deref>::Target) -> bool {
    green.children().any(|child| match child {
        NodeOrToken::Node(node) => says_self(node),
        NodeOrToken::Token(token) => SyntaxKind::from(token.kind().0) == SyntaxKind::SELF_KW,
    })
}

/// What the lints of this module and `precedence_bits` get wrong, which [`Lint::gap`] says.
pub(crate) fn gap(lint: Lint) -> &'static str {
    match lint {
        Lint::PrecedenceBits => {
            "code that a macro writes, and that in the arguments of a macro that isn't std's; code under a `cfg` that nagz can't tell to be off here, which is reported"
        }
        Lint::FieldScopedVisibilityModifiers => {
            "a field or a struct under a `cfg` in its file that isn't known to be on here, or that a `cfg_attr` gives, and a \
             field under one that `test` decides, which are left alone; a struct in a file whose `mod` has a `cfg` that nagz can't tell to be off here, which is reported; one that a macro writes or that is in the arguments of a macro that isn't std's; one that an attribute macro \
             rewrites, which is reported as it is written"
        }
        Lint::PartialPubFields => {
            "a struct that is under a `cfg` in its file that isn't known to be on here, or that a `cfg_attr` gives, or that has \
             a field under one of those or under one that `test` decides, which is left alone; one in a file whose `mod` has a `cfg` that nagz can't tell to be off here, which is reported; one that a macro writes or that is in the arguments of a macro that isn't std's; one that an \
             attribute macro rewrites, which is reported as it is written"
        }
        Lint::UnneededFieldPattern => {
            "a pattern that is under a `cfg` in its file that isn't known to be on here, or that a `cfg_attr` gives, or that has \
             a field under one of those or under one that `test` decides, which is left alone; one in a file whose `mod` has a `cfg` that nagz can't tell to be off here, which is reported; one that a macro writes or that is in the arguments of a macro that isn't std's"
        }
        _ => {
            "code under a `cfg` in its file that isn't known to be on here, or that a `cfg_attr` gives, which is left alone; code \
             in a file whose `mod` has a `cfg` that nagz can't tell to be off here, which is reported; code that a macro writes, which clippy reports where it is \
             written, and that in the arguments of a macro that isn't std's; code that an attribute macro rewrites, which is reported as \
             it is written"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{found, places};
    use crate::{Config, Level, Lint, lint_source};

    // The places and the answers in these tests are clippy 1.100.1's (2026-12-23), by the fixtures of each lint.

    #[test]
    fn the_last_if_without_an_else_is_the_place() {
        let at = |text: &str| places(Lint::ElseIfWithoutElse, &format!("fn f() {{ {text} }}"));
        assert_eq!(at("if a {} else if b {}"), [(1, 23)]);
        assert_eq!(at("if a {} else if b {} else if let C = c {}"), [(1, 36)]);
        assert_eq!(at("if a {} else if b {} else {}"), []);
        assert_eq!(at("if a {} else { if b {} }"), []);
        assert_eq!(at("dbg!({ if a {} else if b {} })"), [(1, 30)]);
    }

    #[test]
    fn an_item_s_visibility_and_not_a_member_s() {
        let text =
            "pub(crate) fn f() {}\nimpl S { pub(crate) fn g() {} }\nextern \"C\" { pub(crate) fn h(); }\n#[inline]\npub(super) fn i() {}\n";
        assert_eq!(places(Lint::PubWithShorthand, text), [(1, 1), (5, 1)]);
        let text = "pub(in crate) fn f() {}\npub(in crate::a) fn g() {}\npub(in super) use a::b;\npub fn h() {}\n";
        assert_eq!(places(Lint::PubWithoutShorthand, text), [(1, 1), (3, 1)]);
        assert_eq!(places(Lint::PubWithShorthand, text), []);
    }

    #[test]
    fn the_first_field_that_differs_is_the_place() {
        assert_eq!(places(Lint::PartialPubFields, "struct S {\n a: u8,\n b: u8,\n /// d\n pub c: u8,\n pub d: u8 }"), [(5, 2)]);
        assert_eq!(places(Lint::PartialPubFields, "struct S(pub u8, pub(crate) u8, u8);"), [(1, 18)]);
        assert_eq!(places(Lint::PartialPubFields, "struct S(u8, pub(crate) u8);\nunion U { a: u8, pub b: u8 }"), []);
        assert_eq!(places(Lint::PartialPubFields, "struct S { a: u8, #[cfg(target_feature = \"neon\")] pub b: u8 }"), []);
        assert_eq!(places(Lint::PartialPubFields, "struct S { a: u8, #[cfg(any(unix, windows))] pub b: u8 }"), [(1, 46)]);
        assert_eq!(places(Lint::PartialPubFields, "struct S { a: u8, #[cfg(not(any()))] pub b: u8 }"), [(1, 38)]);
    }

    #[test]
    fn a_field_that_is_pub_in_itself_is_private() {
        let text = "struct S { pub(crate) a: u8, pub(self) b: u8, pub(in crate::x) c: u8, pub d: u8 }";
        assert_eq!(places(Lint::FieldScopedVisibilityModifiers, text), [(1, 12), (1, 47)]);
        assert_eq!(places(Lint::FieldScopedVisibilityModifiers, "enum E { A { a: u8 } }\nstruct S(pub (crate::T));"), []);
        // What a `cfg` says of one field says nothing of the others.
        let text = "struct S { #[cfg(x)] pub(crate) a: u8, pub(crate) b: u8, #[cfg_attr(x, cfg(y))] pub(crate) c: u8, #[cfg_attr(x, allow(y))] pub(crate) d: u8 }";
        assert_eq!(places(Lint::FieldScopedVisibilityModifiers, text), [(1, 40), (1, 124)]);
    }

    #[test]
    fn a_suffix_is_an_integer_s_or_a_float_s() {
        let text = "const A: [f32; 3] = [1f32, 1.0_f32, 0x1f32];";
        let said = |which: &str| format!("float type suffix should {which}be separated by an underscore");
        assert_eq!(found(Lint::UnseparatedLiteralSuffix, text), [(1, 22, said(""))]);
        assert_eq!(found(Lint::SeparatedLiteralSuffix, text), [(1, 28, said("not "))]);
        assert_eq!(places(Lint::UnseparatedLiteralSuffix, "fn f() { let a = vec![0u8; 0x4_usize]; b(1, 1_0) }"), [(1, 23)]);
        assert_eq!(places(Lint::SeparatedLiteralSuffix, "fn f() { let a = vec![0u8; 0x4_usize]; }"), [(1, 28)]);
    }

    #[test]
    fn a_lifetime_is_short_where_it_is_declared() {
        let text = "struct S<'a, 'long>(&'a &'long u8);\nfn f(g: impl for<'b> Fn(&'b u8)) {}\nfn g<'é>(a: &'é u8) {}\nfn h<'r#c>(a: &'r#c u8) {}\n";
        assert_eq!(places(Lint::SingleCharLifetimeNames, text), [(1, 10), (2, 18), (4, 6)]);
    }

    #[test]
    fn a_self_alone_in_braces_is_found_at_the_use_or_at_its_tree() {
        let text = "pub use a::{self};\nuse a::{b::{self as c}, d};\nuse a::{self, b};\nuse a::{b::{c, d::{self}}};\n";
        assert_eq!(places(Lint::UnnecessarySelfImports, text), [(1, 1), (2, 9), (4, 16)]);
        let bare = "use a::self;\nuse a::{b::self, c::self as d};\nuse a::{self};\nuse self::b;\n";
        assert_eq!(places(Lint::UnnecessarySelfImports, bare), [(1, 1), (2, 9), (2, 18), (3, 1)]);
        assert_eq!(places(Lint::PubUse, "#[doc(hidden)]\npub use a::b;\npub(crate) use c;\nuse d;\npub extern crate e;\n"), [(2, 1)]);
    }

    #[test]
    fn a_wildcard_is_found_at_its_field_or_at_the_pattern() {
        let at = |pattern: &str| found(Lint::UnneededFieldPattern, &format!("fn f() {{ let {pattern} = s; }}"));
        let all = "all the struct fields are matched to a wildcard pattern, consider using `..`".to_string();
        let one = "you matched a field with a wildcard pattern, consider using `..` instead".to_string();
        assert_eq!(at("S { a: _, .. }"), [(1, 14, all)]);
        assert_eq!(at("S { a: _, b, c: _ }"), [(1, 18, one.clone()), (1, 27, one)]);
        assert_eq!(at("S { a, .. }"), []);
        assert_eq!(at("S { a: (_), b }"), []);
        assert_eq!(at("S { a: _, #[cfg(target_feature = \"neon\")] b }"), []);
        assert_eq!(places(Lint::UnneededFieldPattern, "fn f() { matches!(s, S { a: _, .. }) }"), [(1, 22)]);
    }

    #[test]
    fn code_that_the_build_may_not_have_is_left_alone() {
        let count = |text: &str| places(Lint::PubUse, text).len();
        assert_eq!(count("#[cfg(target_feature = \"neon\")]\npub use a::b;"), 0);
        assert_eq!(count("#[cfg(unix)]\npub use a::b;"), usize::from(cfg!(unix)));
        assert_eq!(count("#[cfg(all(any(unix, windows), feature = \"x\"))]\npub use a::b;"), 0);
        assert_eq!(count("#[cfg(feature = \"x\")]\nmod m { pub use a::b; }"), 0);
        assert_eq!(count("#[cfg(test)]\nmod m { pub use a::b; }"), 1);
        assert_eq!(count("#[cfg_attr(not(any()), cfg(feature = \"x\"))]\npub use a::b;"), 0);
        assert_eq!(count("#[cfg_attr(not(any()), cfg(feature = \"x\"))]\nmod m { pub use a::b; }"), 0);
        assert_eq!(count("#[cfg_attr(not(any()), doc(hidden))]\npub use a::b;"), 1);
        assert_eq!(count("#[cfg_attr(docsrs, doc(cfg(feature = \"x\")))]\npub use a::b;"), 1);
        assert_eq!(places(Lint::UnseparatedLiteralSuffix, "#[cfg(target_os = \"none\")]\nfn f() { vec![1u8]; }"), []);
    }

    /// Nothing turns them on: an attribute in the file does, and so does one for their group.
    #[test]
    fn an_attribute_in_the_file_turns_one_on() {
        let lines = |text: &str| {
            lint_source(text, &Config::default()).iter().filter(|f| f.lint == Lint::PubUse).map(|f| f.line).collect::<Vec<_>>()
        };
        let code = "pub use a::b;\n";
        assert_eq!(lines(code), Vec::<u32>::new());
        assert_eq!(lines(&format!("#![warn(clippy::pub_use)]\n{code}")), [2]);
        assert_eq!(lines(&format!("#![warn(clippy::restriction)]\n{code}")), [2]);
        assert_eq!(lines(&format!("mod m {{\n#![warn(clippy::pub_use)]\n{code}}}\n{code}")), [3]);
        let mut config = Config::default();
        config.set(Lint::PubUse, Level::Warn);
        assert_eq!(lint_source(code, &config).len(), 1);
    }
}
