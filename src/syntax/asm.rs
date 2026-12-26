//! `inline_asm_x86_att_syntax` and `inline_asm_x86_intel_syntax` of clippy's `restriction` group: how the assembly of an `asm!` is written.
//!
//! Ported from clippy's `asm_syntax.rs` (rust-clippy at `rust-1.100.0`), an early pass that sees what the macro makes. It has findings only in a
//! build for x86, and so does this where the run is for the builds of this machine; else code that asks for another processor is left alone.

use super::arguments::OwnMacros;
use super::{Sink, bare};
use crate::source::{head_start, own_attrs, predicate};
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode};
use ra_ap_syntax::{NodeOrToken, SyntaxKind, SyntaxNode, SyntaxToken};

/// Run the lints on `call`, of a macro whose name is `name` and whose arguments are `tree`.
pub(super) fn check(call: &SyntaxNode, name: &SyntaxToken, tree: &SyntaxNode, config: &Config, own: &OwnMacros<'_>, sink: &mut Sink<'_>) {
    if !matches!(bare(name.text()), "asm" | "global_asm" | "naked_asm") {
        return;
    }
    let Some(call_of) = ast::MacroCall::cast(call.clone()) else { return };
    let of = call_of.path().and_then(|p| p.qualifier()).map(|q| q.to_string());
    let is_std = matches!(of.as_deref().map(|q| q.trim_start_matches("::")), None | Some("arch" | "core::arch" | "std::arch"));
    if !is_std || own.defines(&call_of) || !is_for_x86(call, config) {
        return;
    }
    let (lint, message) = if is_att(tree) {
        (Lint::InlineAsmX86AttSyntax, "AT&T x86 assembly syntax used")
    } else {
        (Lint::InlineAsmX86IntelSyntax, "Intel x86 assembly syntax used")
    };
    sink(lint, call, head_start(call), message.into());
}

/// Is there an `options(att_syntax)` among the arguments?
fn is_att(tree: &SyntaxNode) -> bool {
    let has = |node: &SyntaxNode| {
        node.descendants_with_tokens().any(|e| e.as_token().is_some_and(|t| t.kind() == SyntaxKind::IDENT && t.text() == "att_syntax"))
    };
    let after =
        |node: &SyntaxNode| node.prev_sibling_or_token().is_some_and(|t| matches!(&t, NodeOrToken::Token(t) if t.text() == "options"));
    tree.children().any(|inner| inner.kind() == SyntaxKind::TOKEN_TREE && after(&inner) && has(&inner))
}

/// Is `node` in a build for x86, as far as what is around it in the file says?
fn is_for_x86(node: &SyntaxNode, config: &Config) -> bool {
    const X86: &str = "any(target_arch=\"x86\",target_arch=\"x86_64\")";
    let attrs: Vec<String> = node.ancestors().flat_map(|a| own_attrs(&a)).collect();
    let mut cfgs = attrs.iter().filter_map(|a| predicate(a));
    if config.only_built {
        let here = |p: &str, test| crate::cfg::surely_here(p, test, &config.features, config.build_target.as_deref());
        let cfgs: Vec<&str> = cfgs.collect();
        // What can't be told, such as a name that a build script sets, may be on.
        return here(X86, false) == Some(true) && [false, true].iter().any(|&test| cfgs.iter().all(|p| here(p, test) != Some(false)));
    }
    cfgs.all(|p| !p.contains("target_arch") || (p.contains("\"x86") && !p.contains("not(")))
}

/// What the lints get wrong, which [`Lint::gap`] says.
pub(crate) const GAP: &str = "a call that a macro writes or that is in the arguments of one; a macro of another crate's that is named as one of std's and that a glob \
     brings in, which is taken for std's; a run with `check-cfg-off` or on one file, in which a file that only another processor's builds load is taken for one of x86";

#[cfg(test)]
mod tests {
    use super::super::tests::found;
    use crate::Lint;

    #[test]
    fn each_syntax_has_its_lint() {
        let text = "use std::arch::{asm, global_asm};\nglobal_asm!(\"nop\");\nfn f() {\n    unsafe { asm!(\"nop\", options(nomem, att_syntax)) };\n    unsafe { core::arch::asm!(\"\") }\n}\n";
        let att = "AT&T x86 assembly syntax used".to_string();
        let intel = "Intel x86 assembly syntax used".to_string();
        assert_eq!(found(Lint::InlineAsmX86AttSyntax, text), [(4, 14, att)]);
        assert_eq!(found(Lint::InlineAsmX86IntelSyntax, text), [(2, 1, intel.clone()), (5, 14, intel)]);
    }

    #[test]
    fn another_macro_and_another_processor_are_left_alone() {
        let lint = Lint::InlineAsmX86IntelSyntax;
        assert_eq!(found(lint, "macro_rules! asm { () => {} }\nfn f() { asm!(); }"), []);
        assert_eq!(found(lint, "fn f() { other::asm!(\"\"); }"), []);
        assert_eq!(found(lint, "#[cfg(target_arch = \"aarch64\")]\nfn f() { std::arch::asm!(\"\"); }"), []);
        assert_eq!(found(lint, "#[cfg(not(target_arch = \"x86\"))]\nfn f() { std::arch::asm!(\"\"); }"), []);
    }
}
