//! `duplicated_attributes` and `mixed_attributes_style`, ported from clippy 1.100.1's `attrs/duplicated_attributes.rs`
//! and `attrs/mixed_attributes_style.rs`: both read the list of attributes of one node after macros are expanded.

use super::list::{Class, Entry, List};
use super::meta::Meta;
use crate::Lint;
use crate::builds::Features;
use crate::syntax::Sink;
use ra_ap_syntax::{SyntaxNode, TextSize};
use std::collections::HashSet;

/// An attribute that a second one of the same text repeats.
pub(super) fn duplicated(list: &List, owner: &SyntaxNode, sink: &mut Sink<'_>) {
    let mut seen = HashSet::new();
    let mut found = Vec::new();
    for entry in &list.entries {
        // What a macro may be isn't known, and a derive's helper is the same text again for a reason clippy sees.
        if let Entry::Attr { start, meta, class: Class::Kept, .. } = entry {
            check(meta, *start, &mut Vec::new(), &mut seen, &mut found);
        }
    }
    for at in found {
        sink(Lint::DuplicatedAttributes, owner, at, "duplicated attribute".into());
    }
}

fn check(meta: &Meta, at: TextSize, parent: &mut Vec<String>, seen: &mut HashSet<String>, found: &mut Vec<TextSize>) {
    let name = meta.path.join("::");
    if matches!(meta.ident(), Some("doc" | "rustc_on_unimplemented" | "reason")) {
        return;
    }
    let mut emit = |key: String| {
        if !seen.insert(key) {
            found.push(at);
        }
    };
    if let Some(value) = meta.value_str() {
        emit(format!("{}:{name}={value}", parent.join(":")));
    } else if let Some(items) = meta.list() {
        parent.push(name);
        for item in items.iter().filter_map(super::meta::Inner::meta) {
            check(item, item.range.start(), parent, seen, found);
        }
        parent.pop();
    } else {
        emit(format!("{}:{name}", parent.join(":")));
    }
}

/// The levels that the inner attributes of the whole file `file` set in the build that `test` says, as `allow:dead_code`, each with its place.
pub(crate) fn levels_of_file(file: &SyntaxNode, test: bool, on: &Features) -> Vec<(String, TextSize)> {
    let list = super::list::in_build(file, test, on);
    let mut out = Vec::new();
    for entry in &list.entries {
        if let Entry::Attr { meta, class: Class::Kept, .. } = entry
            && let (Some(name), Some(items)) = (meta.ident(), meta.list())
        {
            let lints = items.iter().filter_map(super::meta::Inner::meta).filter(|item| item.is_word());
            out.extend(lints.map(|lint| (format!("{name}:{}", lint.path.join("::")), lint.range.start())));
        }
    }
    out
}

/// What kind an attribute is when clippy compares inner and outer ones.
#[derive(PartialEq, Eq, Hash)]
enum Simple<'a> {
    Doc,
    Normal(&'a [String]),
    CfgTrace,
    CfgAttrTrace,
}

/// An item with an inner attribute and an outer one of the same kind.
pub(super) fn mixed(list: &List, owner: &SyntaxNode, sink: &mut Sink<'_>) {
    // An attribute that may be a macro may rewrite the item, and the attributes with it.
    if list.entries.iter().any(|e| matches!(e, Entry::Attr { class: Class::Unknown, .. })) {
        return;
    }
    let (mut inner, mut outer) = (HashSet::new(), HashSet::new());
    for entry in &list.entries {
        let kind = match entry {
            Entry::Doc { .. } => Simple::Doc,
            Entry::Attr { class: Class::Gone, .. } => continue,
            Entry::Attr { meta, .. } => Simple::Normal(&meta.path),
            Entry::CfgTrace { .. } => Simple::CfgTrace,
            Entry::CfgAttrTrace { .. } => Simple::CfgAttrTrace,
        };
        let (own, other) = if entry.inner() { (&mut inner, &outer) } else { (&mut outer, &inner) };
        if other.contains(&kind) {
            if let Some(first) = list.first() {
                sink(Lint::MixedAttributesStyle, owner, first, "item has both inner and outer attributes".into());
            }
            return;
        }
        own.insert(kind);
    }
}
