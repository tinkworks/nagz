//! `deprecated_cfg_attr`, `deprecated_clippy_cfg_attr`, `non_minimal_cfg` and `unnecessary_clippy_cfg`, ported from
//! clippy 1.100.1's `attrs/deprecated_cfg_attr.rs`, `attrs/non_minimal_cfg.rs` and `attrs/unnecessary_clippy_cfg.rs`.
//!
//! clippy runs these before macros are expanded, on every attribute that is written: a `cfg` that turns code off, and a
//! `cfg_attr`, are still what they were written as.

use super::meta::{Args, Attr, Inner, Meta};
use crate::syntax::Sink;
use crate::{Config, Lint};
use ra_ap_syntax::{SyntaxNode, TextSize};

/// The lint levels, as `Level::from_symbol` knows them.
pub(super) fn is_lint_level(name: &str) -> bool {
    matches!(name, "allow" | "expect" | "warn" | "deny" | "forbid")
}

/// The lints on one attribute. `owner` is the node it is an attribute of.
pub(super) fn check(attr: &Attr, owner: &SyntaxNode, config: &Config, sink: &mut Sink<'_>) {
    let Some(meta) = &attr.meta else { return };
    if meta.has_name("cfg_attr") {
        cfg_attr(attr, meta, owner, config, sink);
    } else if meta.has_name("cfg")
        && let Some(items) = meta.list()
    {
        for item in items.iter().filter_map(Inner::meta) {
            deprecated_cfg_recursively(item, owner, sink);
        }
        non_minimal(items, owner, sink);
    }
}

fn cfg_attr(attr: &Attr, meta: &Meta, owner: &SyntaxNode, config: &Config, sink: &mut Sink<'_>) {
    let Some([first, second]) = meta.list() else { return };
    let Inner::Meta(feature) = first else { return };
    let skip = match second {
        Inner::Meta(skip) => Some(skip),
        Inner::Lit(_) => None,
    };
    if feature.has_name("rustfmt")
        // Tool attributes are from Rust 1.30.
        && !super::msrv_before(owner, config, 30)
        && let Some(skip) = skip
        && (skip.has_name("rustfmt_skip") || skip.path.last().is_some_and(|last| last == "skip"))
        // Only outer attributes: custom inner ones are unstable.
        && !attr.inner
    {
        sink(
            Lint::DeprecatedCfgAttr,
            owner,
            attr.range.start(),
            "`cfg_attr` is deprecated for rustfmt and got replaced by tool attributes".into(),
        );
    } else {
        deprecated_cfg_recursively(feature, owner, sink);
        if let Some(behind) = skip {
            unnecessary_clippy_cfg(attr, feature, behind, owner, sink);
        }
    }
}

fn deprecated_cfg_recursively(meta: &Meta, owner: &SyntaxNode, sink: &mut Sink<'_>) {
    let Some(name) = meta.ident() else { return };
    if matches!(name, "any" | "all" | "not") {
        for item in meta.list().into_iter().flatten().filter_map(Inner::meta) {
            deprecated_cfg_recursively(item, owner, sink);
        }
    } else if name == "feature" && meta.value_str().as_deref() == Some("cargo-clippy") {
        sink(Lint::DeprecatedClippyCfgAttr, owner, meta.range.start(), "`feature = \"cargo-clippy\"` was replaced by `clippy`".into());
    }
}

fn non_minimal(items: &[Inner], owner: &SyntaxNode, sink: &mut Sink<'_>) {
    for meta in items.iter().filter_map(Inner::meta) {
        if !(meta.has_name("any") || meta.has_name("all")) {
            continue;
        }
        let Args::List(list) = &meta.args else { continue };
        non_minimal(list, owner, sink);
        let at: TextSize = meta.range.start();
        if list.len() == 1 {
            sink(Lint::NonMinimalCfg, owner, at, "unneeded sub `cfg` when there is only one condition".into());
        } else if list.is_empty() && meta.has_name("all") {
            sink(Lint::NonMinimalCfg, owner, at, "unneeded sub `cfg` when there is no condition".into());
        }
    }
}

fn unnecessary_clippy_cfg(attr: &Attr, cfg: &Meta, behind: &Meta, owner: &SyntaxNode, sink: &mut Sink<'_>) {
    if !cfg.has_name("clippy") || !behind.ident().is_some_and(is_lint_level) {
        return;
    }
    let Some(items) = behind.list() else { return };
    let clippy_lints: Vec<TextSize> = items
        .iter()
        .filter_map(Inner::meta)
        .filter(|item| matches!(item.path.as_slice(), [part, _] if part == "clippy"))
        .map(|item| item.range.start())
        .collect();
    let message = "no need to put clippy lints behind a `clippy` cfg";
    if let Some(&first) = clippy_lints.first() {
        let at = if clippy_lints.len() == items.len() { attr.range.start() } else { first };
        sink(Lint::UnnecessaryClippyCfg, owner, at, message.into());
    }
}
