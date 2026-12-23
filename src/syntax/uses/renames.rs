//! `missing_enforced_import_renames`: a `use` of a path that clippy.toml's `enforced-import-renames` names, without the name
//! that it says. And what the path of a `use` is, for the other lists of clippy.toml.

use super::super::idioms::resolve::hides_a_crate;
use super::super::{Place, Sink, bare};
use super::paths::same_import;
use crate::{Config, Lint};
use ra_ap_syntax::SyntaxNode;
use ra_ap_syntax::ast::{self, AstNode};

/// The names of the path of `tree`, a `use` tree of one item, from the crate's: `None` for one of the crate itself, or that a
/// name in scope may give another meaning. `crates` are the crates that a path may start in beside std's.
pub(super) fn imported(tree: &ast::UseTree, outside: Option<&Place<'_>>, crates: &[&str]) -> Option<Vec<String>> {
    let mut names = Vec::new();
    let mut global = false;
    for tree in tree.syntax().ancestors().filter_map(ast::UseTree::cast) {
        for part in std::iter::successors(tree.path(), ast::Path::qualifier) {
            let segment = part.segment()?;
            global = segment.coloncolon_token().is_some() && part.qualifier().is_none();
            names.push(bare(segment.name_ref()?.text()).to_string());
        }
    }
    names.reverse();
    if names.last().is_some_and(|l| l == "self") {
        names.pop();
    }
    let first = names.first()?;
    let known = matches!(first.as_str(), "std" | "core" | "alloc") || crates.contains(&first.as_str());
    (known && (global || !hides_a_crate(tree.syntax(), outside, first))).then_some(names)
}

/// The last name of the path of `tree`, that of what it imports.
pub(super) fn last_name(tree: &ast::UseTree) -> Option<String> {
    let name = |path: ast::Path| Some(bare(path.segment()?.name_ref()?.text()).to_string());
    let own = name(tree.path()?)?;
    if own != "self" {
        return Some(own);
    }
    tree.path()?.qualifier().or_else(|| tree.syntax().ancestors().skip(1).find_map(ast::UseTree::cast)?.path()).and_then(name)
}

/// Run the lint on `node`, a `use` tree.
pub(super) fn check(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    if config.enforced_import_renames.is_empty() {
        return;
    }
    let Some(tree) = ast::UseTree::cast(node.clone()) else { return };
    if tree.use_tree_list().is_some() || tree.star_token().is_some() {
        return;
    }
    let Some(last) = last_name(&tree) else { return };
    if !config.enforced_import_renames.iter().any(|r| r.path.rsplit("::").next() == Some(last.as_str())) {
        return;
    }
    let crates: Vec<&str> = config.enforced_import_renames.iter().filter_map(|r| r.path.split("::").next()).collect();
    let Some(path) = imported(&tree, outside, &crates) else { return };
    // The last of several entries of one item counts, as in clippy's map. One of a crate alone names nothing.
    let gone = |path: &str| config.no_std && path.starts_with("std::");
    let entry =
        config.enforced_import_renames.iter().rev().find(|r| r.path.contains("::") && !gone(&r.path) && same_import(&r.path, &path));
    let Some(entry) = entry else { return };
    // clippy compares the text: ` as ` with a space on both sides, and the name as it is written.
    let text = node.text().to_string();
    let import = match text.split_once(" as ") {
        None => text.as_str(),
        Some((_, name)) if matches!(name.trim(), "_") || name.trim() == entry.rename => return,
        Some((import, _)) => import.trim(),
    };
    let message = format!("this import should be renamed\n  = help: try: `{import} as {}`", entry.rename);
    sink(Lint::MissingEnforcedImportRenames, node, node.text_range().start(), message.into());
}

#[cfg(test)]
mod tests {
    use super::super::tests::with;
    use crate::Lint;
    use crate::config::ImportRename;

    fn found(text: &str) -> Vec<(u32, u32)> {
        let rename = |path: &str, rename: &str| ImportRename { path: path.into(), rename: rename.into() };
        with(Lint::MissingEnforcedImportRenames, text, |c| {
            c.enforced_import_renames = vec![rename("std::fmt", "f"), rename("serde::de", "sde"), rename("std", "s")];
        })
    }

    #[test]
    fn an_import_without_its_name_is_found() {
        assert_eq!(found("use std::fmt;\n"), [(1, 5)]);
        assert_eq!(found("pub use alloc::fmt as g;\n"), [(1, 9)]);
        assert_eq!(found("use std::{io,\n    fmt::{self, Debug}};\n"), [(2, 11)]);
        assert_eq!(found("use ::serde::de;\n"), [(1, 5)]);
        // The text is what clippy compares.
        assert_eq!(found("use std::fmt as\n    f;\n"), [(1, 5)]);
    }

    #[test]
    fn another_import_is_not() {
        for text in [
            "use std::fmt as f;",
            "use std::fmt as _;",
            // Another module than `std::fmt`, which is `alloc::fmt`.
            "use core::fmt;",
            "use std::fmt::*;",
            "use std::fmt::Debug;",
            "use crate::fmt;",
            "use other::fmt;",
            "use std;",
            "mod std { pub mod fmt {} }\nuse std::fmt;",
            "use other as serde;\nuse serde::de;",
            "#[allow(clippy::missing_enforced_import_renames)]\nuse std::fmt;",
        ] {
            assert_eq!(found(text), [], "{text}");
        }
    }
}
