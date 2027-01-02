//! `rest_pattern_accessible_field` and `unnecessary_rest_pattern` of clippy's `restriction` group: a `..` in the pattern of a struct that stands for fields
//! which the pattern could name, and one that stands for nothing.
//!
//! Ported from clippy's `rest_when_destructuring_struct.rs` (rust-clippy at `rust-1.100.0`), a late pass that asks for the fields of the type. They are
//! known here where the file has the type.

use super::constructs::is_checked;
use super::definitions::{is_module, type_at, variant};
use super::idioms::around;
use super::restrictions::may_leave_out;
use super::scan::Demand;
use super::{Place, Sink, bare, segments};
use crate::source::own_attrs;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, HasName, HasVisibility, VisibilityKind};
use ra_ap_syntax::{NodeOrToken, SyntaxKind, SyntaxNode};

/// The lints of this module.
pub(super) const LINTS: &[Lint] = &[Lint::RestPatternAccessibleField, Lint::UnnecessaryRestPattern];

const ANY: Demand = Demand::of(LINTS);

/// The kinds of node that [`check`] is for.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    kind == SyntaxKind::RECORD_PAT
}

/// Is one of the lints on?
pub(super) fn is_on() -> bool {
    ANY.is_there()
}

/// Can there be a finding in `tree`, the arguments of a macro: has it a `..` at the end of braces?
pub(super) fn may_find(tree: &SyntaxNode) -> bool {
    use SyntaxKind as K;
    if !is_on() {
        return false;
    }
    let tokens = tree.descendants_with_tokens().filter_map(NodeOrToken::into_token).filter(|t| !t.kind().is_trivia());
    let mut last = [K::EOF; 2];
    for token in tokens {
        if token.kind() == K::R_CURLY && (last == [K::DOT; 2] || last[1] == K::DOT2) {
            return true;
        }
        last = [last[1], token.kind()];
    }
    false
}

/// Run the lints on `node`.
pub(super) fn check(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    if !wants(node.kind()) || !is_on() {
        return;
    }
    let Some(pattern) = ast::RecordPat::cast(node.clone()) else { return };
    let Some(list) = pattern.record_pat_field_list().filter(|l| l.rest_pat().is_some()) else { return };
    let Some(definition) = pattern.path().and_then(|path| definition_of(&path, outside)) else { return };
    let mut named = Vec::new();
    for field in list.fields() {
        // One under a `cfg` may not be there.
        if own_attrs(field.syntax()).any(|a| may_leave_out(&a)) {
            return;
        }
        let Some(name) = name_of(&field) else { return };
        named.push(name);
    }
    let Some(fields) = fields_of(&definition) else { return };
    let at = outside.map_or(node, |p| p.outermost());
    let (mut is_left, mut is_hidden) = (false, false);
    for (name, field) in &fields {
        match is_seen(field, &definition, at) {
            Some(true) => is_left |= !named.contains(name),
            Some(false) => is_hidden = true,
            None => return,
        }
    }
    let (lint, message) = if is_left {
        (Lint::RestPatternAccessibleField, "struct destructuring with rest (`..`)")
    } else if is_hidden {
        return;
    } else {
        (Lint::UnnecessaryRestPattern, "unnecessary rest pattern (`..`)")
    };
    if is_checked(node, config, outside) {
        sink(lint, node, node.text_range().start(), message.into());
    }
}

/// The name of the field that `field` of a pattern is for.
fn name_of(field: &ast::RecordPatField) -> Option<String> {
    if let Some(name) = field.name_ref() {
        return Some(bare(name.text()).to_string());
    }
    match field.pat()? {
        ast::Pat::IdentPat(pattern) => Some(bare(pattern.name()?.text()).to_string()),
        ast::Pat::BoxPat(pattern) => match pattern.pat()? {
            ast::Pat::IdentPat(pattern) => Some(bare(pattern.name()?.text()).to_string()),
            _ => None,
        },
        _ => None,
    }
}

/// The struct, the union or the variant that `path`, that of a pattern, names, where the file has it.
pub(super) fn definition_of(path: &ast::Path, outside: Option<&Place<'_>>) -> Option<SyntaxNode> {
    let node = path.syntax();
    let at = outside.map_or(node, |p| p.outermost());
    let names = segments(path)?;
    let type_of = |names: &[String]| {
        if names != ["Self"] {
            return type_at(names, at);
        }
        let around = around(node, outside);
        let item =
            around.iter().find(|n| matches!(n.kind(), SyntaxKind::ENUM | SyntaxKind::IMPL | SyntaxKind::STRUCT | SyntaxKind::TRAIT))?;
        let ast::Type::PathType(ty) = ast::Impl::cast(item.clone())?.self_ty()? else { return None };
        type_at(&segments(&ty.path()?)?, item)
    };
    if let Some(found) = type_of(&names) {
        return (found.kind() != SyntaxKind::ENUM).then_some(found);
    }
    let (name, of) = names.split_last()?;
    variant(&type_of(of)?, name)
}

/// The fields of `definition` by their names. None where a `cfg` or a macro may change them.
fn fields_of(definition: &SyntaxNode) -> Option<Vec<(String, SyntaxNode)>> {
    let mut out = Vec::new();
    for list in definition.children() {
        for (i, field) in list.children().filter(|n| matches!(n.kind(), SyntaxKind::RECORD_FIELD | SyntaxKind::TUPLE_FIELD)).enumerate() {
            if own_attrs(&field).any(|a| may_leave_out(&a)) {
                return None;
            }
            let name = match ast::RecordField::cast(field.clone()) {
                Some(named) => bare(named.name()?.text()).to_string(),
                None => i.to_string(),
            };
            out.push((name, field));
        }
    }
    Some(out)
}

/// The module of the file that `node` is in: the file, or the braces of a `mod`.
fn module_of(node: &SyntaxNode) -> Option<SyntaxNode> {
    node.ancestors().skip(1).find(is_module)
}

/// Does the code at `at` see `field` of `definition`? None where the file doesn't say.
fn is_seen(field: &SyntaxNode, definition: &SyntaxNode, at: &SyntaxNode) -> Option<bool> {
    // A variant's are seen where the variant is.
    if definition.kind() == SyntaxKind::VARIANT {
        return Some(true);
    }
    let is_within = |module: SyntaxNode| at.ancestors().any(|n| n == module);
    let Some(visibility) = ast::AnyHasVisibility::cast(field.clone()).and_then(|f| f.visibility()) else {
        return module_of(definition).map(is_within);
    };
    match visibility.kind() {
        // The code is of the crate too, as the file has both.
        VisibilityKind::Pub | VisibilityKind::PubCrate => Some(true),
        VisibilityKind::PubSelf => module_of(definition).map(is_within),
        // All of the file is in the module around it.
        VisibilityKind::PubSuper => match definition.ancestors().skip(1).filter(is_module).nth(1) {
            Some(module) => Some(is_within(module)),
            None => Some(true),
        },
        VisibilityKind::In(path) => (path.syntax().text() == "crate" || module_of(definition).is_some_and(is_within)).then_some(true),
    }
}

/// What the lints get wrong, which [`Lint::gap`] says.
pub(crate) const GAP: &str = "a pattern of a type that the file doesn't define, or whose name two items of it have; of a variant or a type that a glob brings in; of a \
     type or a pattern with a field under a `cfg`; and a field that is `pub(in ..)` for another module than the crate's root. Nothing is said in what a macro writes, and code \
     under a `cfg` that isn't known to be on or off here is left alone";

#[cfg(test)]
mod tests {
    use super::super::tests::places;
    use crate::Lint;

    /// How many findings each of the two lints has in `text`: fields that are left, and none.
    fn count(text: &str) -> (usize, usize) {
        (places(Lint::RestPatternAccessibleField, text).len(), places(Lint::UnnecessaryRestPattern, text).len())
    }

    #[test]
    fn what_the_rest_stands_for_says_which_lint_it_is() {
        let of = |pattern: &str| count(&format!("struct A {{ a: u8, b: u8 }} fn f(c: A) {{ let {pattern} = c; }}"));
        assert_eq!(of("A { .. }"), (1, 0));
        assert_eq!(of("A { a, .. }"), (1, 0));
        assert_eq!(of("A { a, b: _, .. }"), (0, 1));
        assert_eq!(of("A { ref a, mut b, .. }"), (0, 1));
        assert_eq!(of("A { a, b }"), (0, 0));
        assert_eq!(of("B { a, .. }"), (0, 0));
        assert_eq!(of("A { a, #[cfg(a)] b, .. }"), (0, 0));
    }

    #[test]
    fn a_field_is_seen_where_its_visibility_says() {
        let of = |field: &str, at: &str| {
            let here = |module: &str| if at == module { "fn f(m::n::A { a, .. }: A) {}" } else { "" };
            count(&format!("{} mod m {{ pub mod n {{ pub struct A {{ pub a: u8, {field} }} {} }} }}", here("top"), at.replace("top", "")))
        };
        assert_eq!(of("b: u8", "top"), (0, 0));
        assert_eq!(of("pub b: u8", "top"), (1, 0));
        assert_eq!(of("pub(crate) b: u8", "top"), (1, 0));
        assert_eq!(of("pub(super) b: u8", "top"), (0, 0));
        assert_eq!(of("pub(self) b: u8", "top"), (0, 0));
        assert_eq!(of("", "top"), (0, 1));
        assert_eq!(of("b: u8", "fn f(A { a, .. }: A) {}"), (1, 0));
        assert_eq!(of("#[cfg(a)] b: u8", "top"), (0, 0));
        // The module of the type sees it, and where else the path leads isn't followed.
        assert_eq!(of("pub(in crate::m) b: u8", "fn f(A { a, .. }: A) {}"), (1, 0));
        assert_eq!(of("pub(in crate::m) b: u8", "top"), (0, 0));
    }

    #[test]
    fn a_variant_has_the_fields_of_its_own() {
        let of = |pattern: &str| {
            count(&format!("enum E {{ A {{ a: u8 }}, B(u8, u8), C }} impl E {{ fn f(self) {{ match self {{ {pattern} => {{}} }} }} }}"))
        };
        assert_eq!(of("E::A { .. }"), (1, 0));
        assert_eq!(of("Self::A { a, .. }"), (0, 1));
        assert_eq!(of("E::B { 0: a, .. }"), (1, 0));
        assert_eq!(of("E::B(..)"), (0, 0));
        assert_eq!(of("E::C { .. }"), (0, 1));
        assert_eq!(of("E::D { .. }"), (0, 0));
    }

    #[test]
    fn a_pattern_in_a_macro_s_arguments_is_read() {
        let text = "struct A { a: u8 } fn f(b: A) { assert!(matches!(b, A { .. })); c!(A { .. }); }";
        assert_eq!(places(Lint::RestPatternAccessibleField, text), [(1, 53)]);
    }
}
