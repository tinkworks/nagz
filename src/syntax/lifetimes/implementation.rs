//! `extra_unused_lifetimes` and `elidable_lifetime_names` (or `needless_lifetimes`) on an `impl`'s lifetimes: how often each
//! is used in the impl, and where.

use super::elision;
use super::refs::Scope;
use super::{Sink, is_item};
use crate::Lint;
use ra_ap_syntax::ast::{self, AstNode, HasGenericParams};
use ra_ap_syntax::{NodeOrToken, SyntaxKind, SyntaxNode, TextSize};

struct Usage {
    in_where: bool,
    in_bounded: bool,
    in_args: bool,
    /// In the signature of a function that can't have it elided.
    impossible: bool,
    in_ref: bool,
}

struct Walker<'a> {
    declared: &'a [(String, TextSize)],
    scope: &'a Scope,
    usages: Vec<Vec<Usage>>,
    in_where: u32,
    in_bounded: u32,
    in_args: u32,
    impossible: bool,
    /// In the type of a parameter, where an `impl Trait` makes a bound of its own.
    in_param: bool,
    uncertain: bool,
}

impl Walker<'_> {
    fn lifetime(&mut self, node: &SyntaxNode) {
        let Some(parent) = node.parent() else { return };
        if matches!(parent.kind(), SyntaxKind::LIFETIME_PARAM | SyntaxKind::LABEL | SyntaxKind::BREAK_EXPR | SyntaxKind::CONTINUE_EXPR) {
            return;
        }
        let Some(text) = node.first_token().map(|t| t.text().to_string()) else { return };
        if let Some(at) = self.declared.iter().position(|(name, _)| *name == text) {
            self.usages[at].push(Usage {
                in_where: self.in_where > 0,
                in_bounded: self.in_bounded > 0,
                in_args: self.in_args > 0,
                impossible: self.impossible,
                in_ref: matches!(parent.kind(), SyntaxKind::REF_TYPE | SyntaxKind::SELF_PARAM),
            });
        }
    }

    /// A lifetime that has bounds is in a predicate that is about it.
    fn declaration_used(&mut self, param: &SyntaxNode) {
        let Some(text) = param.first_token().map(|t| t.text().to_string()) else { return };
        if let Some(at) = self.declared.iter().position(|(name, _)| *name == text) {
            let usage = Usage { in_where: true, in_bounded: false, in_args: false, impossible: self.impossible, in_ref: false };
            self.usages[at].push(usage);
        }
    }

    /// A lifetime in what a macro is given or writes: it may be used any way.
    fn unknown_use(&mut self, lifetime: &str) {
        if let Some(at) = self.declared.iter().position(|(name, _)| name == lifetime) {
            self.usages[at].push(Usage { in_where: false, in_bounded: false, in_args: true, impossible: true, in_ref: false });
        }
    }

    fn tokens(&mut self, node: &SyntaxNode) {
        for element in node.descendants_with_tokens() {
            if let NodeOrToken::Token(t) = element
                && t.kind() == SyntaxKind::LIFETIME_IDENT
            {
                self.unknown_use(t.text());
            }
        }
    }

    fn children(&mut self, node: &SyntaxNode) {
        for child in node.children() {
            self.node(&child);
        }
    }

    /// The children of `node` with `counter` raised for those of `kind`.
    fn children_in_where(&mut self, node: &SyntaxNode, kinds: &[SyntaxKind]) {
        for child in node.children() {
            let bump = kinds.contains(&child.kind());
            self.in_where += u32::from(bump);
            self.node(&child);
            self.in_where -= u32::from(bump);
        }
    }

    fn node(&mut self, node: &SyntaxNode) {
        use SyntaxKind as K;
        match node.kind() {
            K::LIFETIME => self.lifetime(node),
            K::TOKEN_TREE => self.tokens(node),
            // What a macro of this file writes may use the impl's lifetimes.
            K::MACRO_CALL => {
                let name = ast::MacroCall::cast(node.clone()).and_then(|c| c.path()?.segment()?.name_ref());
                let written = name.and_then(|n| self.scope.decls.lifetimes_written(n.text()).map(<[String]>::to_vec));
                for lifetime in written.iter().flatten() {
                    self.unknown_use(lifetime);
                }
                self.children(node);
            }
            // What an item in a body says is about its own generics.
            _ if is_item(node) && node.parent().is_some_and(|p| p.kind() == K::STMT_LIST) => {}
            K::WHERE_PRED => {
                self.in_where += 1;
                for child in node.children() {
                    let bounded = !matches!(child.kind(), K::TYPE_BOUND_LIST | K::FOR_BINDER | K::LIFETIME);
                    self.in_bounded += u32::from(bounded);
                    self.node(&child);
                    self.in_bounded -= u32::from(bounded);
                }
                self.in_where -= 1;
            }
            // The bounds of a parameter are predicates in clippy's view.
            K::TYPE_PARAM => self.children_in_where(node, &[K::TYPE_BOUND_LIST]),
            K::LIFETIME_PARAM => {
                // `'a: 'b` is a predicate on `'a`, which uses it.
                if node.children().any(|c| c.kind() == K::TYPE_BOUND_LIST) {
                    self.in_where += 1;
                    self.children(node);
                    self.in_where -= 1;
                    self.declaration_used(node);
                } else {
                    self.children(node);
                }
            }
            K::IMPL_TRAIT_TYPE if self.in_param => self.children_in_where(node, &[K::TYPE_BOUND_LIST]),
            K::PARAM => {
                let before = std::mem::replace(&mut self.in_param, true);
                self.children(node);
                self.in_param = before;
            }
            K::GENERIC_ARG_LIST => {
                self.in_args += 1;
                self.children(node);
                self.in_args -= 1;
            }
            K::PATH_SEGMENT if node.children().any(|c| c.kind() == K::PARENTHESIZED_ARG_LIST) => {
                self.in_args += 1;
                self.children(node);
                self.in_args -= 1;
            }
            K::FN | K::FN_PTR_TYPE | K::CLOSURE_EXPR => {
                let impossible = node.kind() == K::CLOSURE_EXPR || {
                    let params = node.children().find_map(ast::ParamList::cast);
                    let ret = node.children().find_map(ast::RetType::cast);
                    !elision::possible(params, ret, self.scope, &mut self.uncertain)
                };
                for child in node.children() {
                    match child.kind() {
                        K::PARAM_LIST => {
                            self.impossible = impossible;
                            self.node(&child);
                        }
                        // A function type inside has set it back, as clippy's visitor does.
                        K::RET_TYPE => {
                            self.node(&child);
                            self.impossible = false;
                        }
                        _ => {
                            self.impossible = false;
                            self.node(&child);
                        }
                    }
                }
                self.impossible = false;
            }
            _ => self.children(node),
        }
    }
}

/// What clippy says of an impl's lifetimes, by their places in the list.
#[derive(Default, PartialEq)]
struct Report {
    unused: Vec<usize>,
    elide: Vec<usize>,
    /// Whether one of those is used other than as a `&'a`.
    other: bool,
    uncertain: bool,
}

fn analyze(imp: &SyntaxNode, declared: &[(String, TextSize)], scope: &Scope, written: &[&str]) -> Report {
    let mut walker = Walker {
        declared,
        scope,
        usages: declared.iter().map(|_| Vec::new()).collect(),
        in_where: 0,
        in_bounded: 0,
        in_args: 0,
        impossible: false,
        in_param: false,
        uncertain: false,
    };
    for lifetime in written {
        walker.unknown_use(lifetime);
    }
    walker.children(imp);
    let mut report = Report { uncertain: walker.uncertain, ..Report::default() };
    for (at, usages) in walker.usages.iter().enumerate() {
        if usages.iter().all(|u| u.in_where && !u.in_bounded && !u.in_args) {
            report.unused.push(at);
        }
        if let [usage] = usages.as_slice()
            && !usage.in_where
            && !usage.impossible
        {
            report.elide.push(at);
            report.other |= !usage.in_ref;
        }
    }
    report
}

pub(super) fn check(node: &SyntaxNode, sink: &mut Sink<'_>) {
    let Some(imp) = ast::Impl::cast(node.clone()) else { return };
    let declared: Vec<(String, TextSize)> = imp
        .generic_param_list()
        .iter()
        .flat_map(ast::GenericParamList::lifetime_params)
        .filter_map(|p| p.lifetime())
        .map(|l| (l.text().to_string(), l.syntax().text_range().start()))
        .collect();
    if declared.is_empty() {
        return;
    }
    let scope = Scope::new(node, false);
    // Items that a macro writes may use them: a macro of another file may, and one of this file does if it says so.
    let mut written: Vec<&str> = Vec::new();
    for call in imp.assoc_item_list().iter().flat_map(|l| l.syntax().children()).filter_map(ast::MacroCall::cast) {
        let name = call.path().and_then(|p| p.segment()).and_then(|s| s.name_ref());
        let Some(lifetimes) = name.and_then(|n| scope.decls.lifetimes_written(n.text())) else { return };
        written.extend(lifetimes.iter().map(String::as_str));
    }
    let first = analyze(node, &declared, &scope, &written);
    let report = if first.uncertain {
        // What hides lifetimes decides how elision goes: only what both ways say is said.
        let second = analyze(node, &declared, &Scope::new(node, true), &written);
        Report {
            unused: if first.unused == second.unused { first.unused } else { Vec::new() },
            elide: if first.elide == second.elide && first.other == second.other { first.elide } else { Vec::new() },
            other: first.other,
            uncertain: false,
        }
    } else {
        first
    };
    for &at in &report.unused {
        sink(Lint::ExtraUnusedLifetimes, node, declared[at].1, "this lifetime isn't used in the impl".into());
    }
    if let Some(&first) = report.elide.first() {
        let names: Vec<&str> = report.elide.iter().map(|&at| declared[at].0.as_str()).collect();
        let lint = if report.other { Lint::ElidableLifetimeNames } else { Lint::NeedlessLifetimes };
        sink(lint, node, declared[first].1, format!("the following explicit lifetimes could be elided: {}", names.join(", ")).into());
    }
}
