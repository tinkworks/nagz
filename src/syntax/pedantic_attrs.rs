//! Lints on attributes: `allow_attributes`, `allow_attributes_without_reason`, `ignore_without_reason`,
//! `should_panic_without_expect`, and `inline_always` on the functions that carry it.
//!
//! Ported from `attrs/` in clippy's source (1.100.1). The first four look at one attribute, as clippy's early pass does
//! after `cfg_attr` is applied: one in a `cfg_attr` is looked at where the predicate is settled, in the builds it holds
//! in, and not at all where a feature or a target decides it.

use super::Sink;
use crate::config::{Version, parse_version};
use crate::modtree::squeeze as meta_text;
use crate::source::own_attrs;
use crate::work::counted;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, HasAttrs, HasName};
use ra_ap_syntax::{NodeOrToken, SyntaxKind, SyntaxNode, SyntaxToken, TextSize};

/// The first Rust that has `reason` in lint attributes.
const LINT_REASONS_STABILIZATION: Version = (1, 81, 0);

/// How many attributes of an item are read for a `clippy::msrv`: one with more has the cost of each attribute grow with them.
const MOST_ATTRIBUTES: usize = 64;

/// What the lints of an attribute take: the lint, where, and what it says.
type Found<'a> = dyn FnMut(Lint, TextSize, String) + 'a;

/// An attribute that isn't in a `cfg_attr`.
pub(super) fn check(node: &SyntaxNode, config: &Config, sink: &mut Sink<'_>) {
    let Some(attr) = ast::Attr::cast(node.clone()) else { return };
    // The attributes of a macro call go with the call when it expands.
    if on_a_call(node) {
        return;
    }
    if let Some(meta) = attr.meta().filter(|m| !matches!(m, ast::Meta::CfgAttrMeta(_))) {
        let mut found = Vec::new();
        judge(&meta, attr.excl_token().is_none(), node.text_range().start(), node, config, &mut |lint, start, message| {
            found.push((lint, start, message));
        });
        // clippy looks after `cfg`s are applied: what one takes away has no finding. Asked only for a finding.
        if !found.is_empty() && !removed(node) {
            for (lint, start, message) in found {
                sink(lint, node, start, message.into());
            }
        }
    }
}

thread_local! {
    /// The last item asked of by [`removed`], and the answer: the attributes of one item are looked at one after another,
    /// and each would read all of them again.
    static LAST: std::cell::RefCell<Option<(SyntaxNode, bool)>> = const { std::cell::RefCell::new(None) };
}

/// Whether a `cfg` that doesn't hold in a clippy run is on `node` (an attribute's item, or a function) or on what is around
/// it.
fn removed(node: &SyntaxNode) -> bool {
    let item = if node.kind() == SyntaxKind::ATTR { node.parent() } else { Some(node.clone()) };
    let Some(item) = item else { return false };
    LAST.with_borrow_mut(|last| match last {
        Some((known, answer)) if *known == item => *answer,
        _ => {
            let answer = super::attributes::list::is_removed(&item);
            *last = Some((item, answer));
            answer
        }
    })
}

/// Is the attribute `node` on a macro call, which takes it along?
fn on_a_call(node: &SyntaxNode) -> bool {
    node.parent().is_some_and(|p| matches!(p.kind(), SyntaxKind::MACRO_EXPR | SyntaxKind::MACRO_CALL))
}

/// The lints of what a `cfg_attr` says, and `inline_always`, which reads the attributes of a function together. The
/// last argument is the `cfg` that the finding is under, when it is in only one of the two builds.
pub(super) fn conditional(node: &SyntaxNode, config: &Config, report: &mut dyn FnMut(Lint, TextSize, String, Option<&'static str>)) {
    if let Some(attr) = ast::Attr::cast(node.clone()) {
        if on_a_call(node) || !matches!(attr.meta(), Some(ast::Meta::CfgAttrMeta(_))) {
            return;
        }
        let outer = attr.excl_token().is_none();
        let mut found = Vec::new();
        for leaf in leaves(attr.meta(), None) {
            let Some(cfg) = builds(&leaf.when, &config.features) else { continue };
            let cfg = cfg.cfg();
            judge(&leaf.meta, outer, leaf.start, node, config, &mut |lint, start, message| found.push((lint, start, message, cfg)));
        }
        if !found.is_empty() && !removed(node) {
            for (lint, start, message, cfg) in found {
                report(lint, start, message, cfg);
            }
        }
    } else if let Some(function) = ast::Fn::cast(node.clone()) {
        let mut found = Vec::new();
        inline_always(&function, &mut |lint, start, message, cfg| found.push((lint, start, message, cfg)));
        if !found.is_empty() && !removed(node) {
            for (lint, start, message, cfg) in found {
                report(lint, start, message, cfg);
            }
        }
    }
}

/// An attribute under the predicates of the `cfg_attr`s around it.
struct Leaf {
    meta: ast::Meta,
    when: Vec<String>,
    /// Where rustc says it starts: the attribute's `#`, or for one in a `cfg_attr` its own start.
    start: TextSize,
}

/// The attributes that `meta` is or holds, in order. `start` is where the attribute they are in starts, if they are all of
/// it. A loop and not a recursion: `cfg_attr`s in each other may be as deep as the parser lets them.
fn leaves(meta: Option<ast::Meta>, start: Option<TextSize>) -> Vec<Leaf> {
    let mut out = Vec::new();
    // The predicates of the `cfg_attr`s around what is looked at, outermost first.
    let mut when: Vec<String> = Vec::new();
    // What is left to look at, the next last: a meta and how many `cfg_attr`s are around it.
    let mut left: Vec<(ast::Meta, usize)> = meta.into_iter().map(|m| (m, 0)).collect();
    while let Some((meta, depth)) = left.pop() {
        when.truncate(depth);
        if let ast::Meta::CfgAttrMeta(m) = &meta {
            when.push(m.cfg_predicate().map_or_default(|p| p.syntax().text().to_string().split_whitespace().collect()));
            let inner: Vec<ast::Meta> = counted(m.metas()).collect();
            left.extend(inner.into_iter().rev().map(|i| (i, depth + 1)));
        } else {
            let start = start.filter(|_| depth == 0).unwrap_or_else(|| meta.syntax().text_range().start());
            out.push(Leaf { meta, when: when.clone(), start });
        }
    }
    out
}

/// The builds that an attribute is in.
enum In {
    Both,
    /// Only one, which this `cfg` is true of.
    Only(&'static str),
}

impl In {
    /// What to put around a finding in them.
    fn cfg(self) -> Option<&'static str> {
        match self {
            In::Both => None,
            In::Only(cfg) => Some(cfg),
        }
    }
}

/// Where the predicates all hold, with the features `on` and on this machine; `None` in neither or where something else
/// decides, such as a build script.
fn builds(when: &[String], on: &crate::builds::Features) -> Option<In> {
    let mut in_build = [false; 2];
    for (test, here) in in_build.iter_mut().enumerate() {
        *here = all_hold(when, test == 1, Some(on))?;
    }
    match in_build {
        [true, true] => Some(In::Both),
        [false, true] => Some(In::Only("cfg(test)")),
        [true, false] => Some(In::Only("cfg(not(test))")),
        [false, false] => None,
    }
}

/// Do all the predicates hold in the build with or without `cfg(test)`, as `test` says? `None` where neither the features
/// `on` (`None` when they aren't known) nor this machine decide.
fn all_hold(when: &[String], test: bool, on: Option<&crate::builds::Features>) -> Option<bool> {
    let held: Option<Vec<bool>> = when.iter().map(|p| crate::cfg::holds_here_with(p, test, on)).collect();
    held.map(|held| held.into_iter().all(|h| h))
}

/// What the lints on one attribute `meta` say. `start` is where rustc says the attribute starts.
fn judge(meta: &ast::Meta, outer: bool, start: TextSize, node: &SyntaxNode, config: &Config, found: &mut Found<'_>) {
    let Some(name) = name(meta) else { return };
    let text = meta_text(meta.syntax());
    let rest = text.strip_prefix(name.text()).unwrap_or_default();
    // rustc takes `r#should_panic` and `r#ignore` for the attributes, and `r#allow` for nothing.
    match super::bare(name.text()) {
        "allow" | "expect"
            if name.text() == super::bare(name.text()) && rest.starts_with('(') && meets(node, config, LINT_REASONS_STABILIZATION) =>
        {
            if name.text() == "allow" && outer {
                found(Lint::AllowAttributes, name.text_range().start(), "#[allow] attribute found".into());
            }
            if !last_is_reason(rest) {
                found(Lint::AllowAttributesWithoutReason, start, format!("`{}` attribute without specifying a reason", name.text()));
            }
        }
        "should_panic" if !is_expected(meta, rest) => {
            found(Lint::ShouldPanicWithoutExpect, start, "#[should_panic] attribute without a reason".into());
        }
        "ignore" if !rest.starts_with('=') => found(Lint::IgnoreWithoutReason, start, "`#[ignore]` without reason".into()),
        _ => {}
    }
}

/// The attribute's name: its path, when that is one word.
fn name(meta: &ast::Meta) -> Option<SyntaxToken> {
    let path = match meta {
        ast::Meta::PathMeta(m) => m.path()?,
        ast::Meta::KeyValueMeta(m) => m.path()?,
        ast::Meta::TokenTreeMeta(m) => m.path()?,
        _ => return None,
    };
    if path.qualifier().is_some() {
        return None;
    }
    path.segment()?.name_ref()?.ident_token()
}

/// Does the list `(a, b, reason = "..")`, as [`attr_text`] gives it, end with a reason?
fn last_is_reason(list: &str) -> bool {
    let inside = list.strip_prefix('(').and_then(|l| l.strip_suffix(')')).unwrap_or(list).trim_end_matches(',');
    inside.rsplit(',').next() == Some("reason=\"\"")
}

/// Is the attribute `should_panic = ".."` or `should_panic(expected = ..` and a literal)?
fn is_expected(meta: &ast::Meta, rest: &str) -> bool {
    if rest.starts_with('=') {
        return true;
    }
    let ast::Meta::TokenTreeMeta(meta) = meta else { return false };
    let Some(tree) = meta.token_tree() else { return false };
    let mut tokens = tree.syntax().children_with_tokens().filter_map(NodeOrToken::into_token).filter(|t| !t.kind().is_trivia()).skip(1);
    let expected = tokens.next().is_some_and(|t| t.kind() == SyntaxKind::IDENT && t.text() == "expected");
    expected && tokens.next().is_some_and(|t| t.kind() == SyntaxKind::EQ) && tokens.next().is_some_and(|t| t.kind().is_literal())
}

/// Does the Rust version that the code is to build with, here, have what `required` has?
fn meets(node: &SyntaxNode, config: &Config, required: Version) -> bool {
    let from_attribute = node
        .ancestors()
        .skip(1)
        .flat_map(|n| own_attrs(&n).take(MOST_ATTRIBUTES))
        .find_map(|a| parse_version(a.strip_prefix("clippy::msrv=")?.trim_matches('"')));
    from_attribute.or_else(|| config.msrv()).is_none_or(|msrv| msrv >= required)
}

/// `#[inline(always)]` on a function, which is a bad idea unless the function is trivial. The first `inline` attribute is
/// the one that rustc reads, in each build.
fn inline_always(function: &ast::Fn, report: &mut dyn FnMut(Lint, TextSize, String, Option<&'static str>)) {
    if !function.attrs().any(|a| meta_text(a.syntax()).contains("inline")) {
        return;
    }
    let leaves: Vec<Leaf> =
        function.attrs().flat_map(|a| leaves(a.meta(), Some(a.syntax().text_range().start()))).filter(|l| is_inline(&l.meta)).collect();
    // The first `inline` that holds in a build is the one it has.
    let mut always = [None; 2];
    for (test, hit) in always.iter_mut().enumerate() {
        let mut first = None;
        for leaf in &leaves {
            // A predicate that a feature decides may bring an `inline` before it: nothing is said.
            match all_hold(&leaf.when, test == 1, None) {
                Some(true) => {
                    first = Some(leaf);
                    break;
                }
                Some(false) => {}
                None => return,
            }
        }
        *hit = first.filter(|l| meta_text(l.meta.syntax()) == "inline(always)").map(|l| l.start);
    }
    // A body that only panics is no work, and one that a macro of the crate's writes may be.
    if function.body().is_some_and(|b| is_relevant(&ast::Expr::BlockExpr(b)) != Some(true)) {
        return;
    }
    let Some(name) = function.name() else { return };
    let message = format!("you have declared `#[inline(always)]` on `{name}`. This is usually a bad idea");
    match always {
        [Some(a), Some(b)] if a == b => report(Lint::InlineAlways, a, message, None),
        [plain, test] => {
            for (start, cfg) in [(plain, "cfg(not(test))"), (test, "cfg(test)")] {
                if let Some(start) = start {
                    report(Lint::InlineAlways, start, message.clone(), Some(cfg));
                }
            }
        }
    }
}

fn is_inline(meta: &ast::Meta) -> bool {
    name(meta).is_some_and(|n| n.text() == "inline")
}

/// Does the body do something, or does it only panic, return nothing or break? `None` when a macro of the crate's own
/// decides: what it expands to is not known here.
fn is_relevant(body: &ast::Expr) -> Option<bool> {
    match body {
        ast::Expr::ParenExpr(e) => e.expr().map_or(Some(true), |e| is_relevant(&e)),
        // An `async` block is a closure to clippy.
        ast::Expr::BlockExpr(block) if block.async_token().is_some() || block.const_token().is_some() => Some(true),
        ast::Expr::BlockExpr(block) => {
            let Some(list) = block.stmt_list() else { return Some(true) };
            match list.statements().next() {
                None => list.tail_expr().map_or(Some(false), |e| is_relevant(&e)),
                Some(ast::Stmt::LetStmt(_)) => Some(true),
                Some(ast::Stmt::ExprStmt(s)) => s.expr().map_or(Some(true), |e| is_relevant(&e)),
                Some(ast::Stmt::Item(ast::Item::MacroCall(_))) => None,
                Some(ast::Stmt::Item(_)) => Some(false),
            }
        }
        ast::Expr::ReturnExpr(r) => r.expr().map_or(Some(false), |e| is_relevant(&e)),
        ast::Expr::BreakExpr(b) => Some(b.expr().is_some()),
        ast::Expr::MacroExpr(m) => m.macro_call().map_or(Some(true), |c| macro_is_relevant(&c)),
        _ => Some(true),
    }
}

/// A call of std's `panic!` or `unreachable!` is no work, and one of another of std's is; one of another macro is not known.
fn macro_is_relevant(call: &ast::MacroCall) -> Option<bool> {
    let path = call.path()?;
    let of_std = path.qualifier().is_none_or(|q| {
        matches!(
            q.to_string().as_str(),
            "std" | "core" | "::std" | "::core" | "ptr" | "std::ptr" | "core::ptr" | "::std::ptr" | "::core::ptr"
        )
    });
    let name = path.segment()?.name_ref()?;
    let known = crate::printing::keeps_arguments(name.text())
        || matches!(
            name.text(),
            "column"
                | "compile_error"
                | "concat"
                | "env"
                | "file"
                | "include"
                | "include_bytes"
                | "include_str"
                | "line"
                | "module_path"
                | "option_env"
                | "stringify"
        );
    if !of_std || !known {
        return None;
    }
    Some(!matches!(name.text(), "panic" | "unreachable"))
}

#[cfg(test)]
mod tests {
    use super::super::tests::{found, places};
    use crate::work::steps;
    use crate::{Config, Level, Lint, lint_source};

    fn with(config: &mut Config, lints: &[Lint]) {
        for &lint in lints {
            config.set(lint, Level::Warn);
        }
    }

    #[test]
    fn an_allow_is_found_at_its_name_and_a_missing_reason_at_its_hash() {
        let text = "#![allow(dead_code)]\n#[allow(dead_code)]\nfn f() {}\n";
        assert_eq!(places(Lint::AllowAttributes, text), [(2, 3)]);
        assert_eq!(places(Lint::AllowAttributesWithoutReason, text), [(1, 1), (2, 1)]);
        let says = found(Lint::AllowAttributesWithoutReason, "#[expect(a)]\nfn f() {}\n");
        assert_eq!(says[0].2, "`expect` attribute without specifying a reason");
    }

    #[test]
    fn only_the_last_item_can_be_the_reason() {
        for (attr, without) in [
            ("allow(a, reason = \"x\")", false),
            ("allow(a, reason = \"x\",)", false),
            ("allow(a, b, /* c */ reason = r#\"x\"#)", false),
            ("allow(a)", true),
            ("allow()", true),
            ("allow(a,)", true),
            ("expect(a, b)", true),
        ] {
            let text = format!("#[{attr}]\nfn f() {{}}\n");
            assert_eq!(places(Lint::AllowAttributesWithoutReason, &text).len(), usize::from(without), "{attr}");
        }
    }

    #[test]
    fn the_msrv_of_clippy_toml_the_manifest_and_an_attribute_say_whether_reason_is_known() {
        let text = "#[allow(dead_code)]\nfn f() {}\n#[clippy::msrv = \"1.80\"]\nmod old {\n    #[allow(dead_code)]\n    fn g() {}\n}\n#[clippy::msrv = \"1.82\"]\nmod new {\n    #[allow(dead_code)]\n    fn h() {}\n}\n";
        let at = |config: &Config| {
            lint_source(text, config).iter().filter(|f| f.lint == Lint::AllowAttributes).map(|f| f.line).collect::<Vec<_>>()
        };
        let mut config = config_with(Lint::AllowAttributes);
        // The attribute's version is the one in `old` and `new`, the file's everywhere else.
        assert_eq!(at(&config), [1, 10]);
        config.apply_clippy_toml("msrv = \"1.80.1\"").expect("valid");
        assert_eq!(at(&config), [10]);
        config.apply_clippy_toml("msrv = \"1.81\"").expect("valid");
        assert_eq!(at(&config), [1, 10]);
    }

    #[test]
    fn a_cfg_attr_counts_in_the_builds_where_its_predicate_holds() {
        let at = |predicate: &str| {
            let text = format!("#[cfg_attr({predicate}, allow(dead_code))]\nfn f() {{}}\n");
            lint_source(&text, &config_with(Lint::AllowAttributes)).iter().map(|f| (f.line, f.column)).collect::<Vec<_>>()
        };
        for (predicate, found) in [
            ("test", vec![(1, 23)]),
            ("not(test)", vec![(1, 27)]),
            ("all()", vec![(1, 20)]),
            ("any(test, not(test))", vec![(1, 40)]),
            ("docsrs", vec![]),
            ("feature = \"a\"", vec![]),
            ("all(test, feature = \"a\")", vec![]),
        ] {
            assert_eq!(at(predicate).len(), found.len(), "{predicate}");
        }
        // #42 (4): what a clippy run on this machine has, and a feature of the package's that is on.
        let unix = usize::from(cfg!(unix));
        for (predicate, count) in [("unix", unix), ("not(windows)", unix), ("windows", 1 - unix), ("target_env = \"gnu\"", 0)] {
            assert_eq!(at(predicate).len(), count, "{predicate}");
        }
        let mut config = config_with(Lint::AllowAttributes);
        config.features.insert("a".to_string());
        assert_eq!(lint_source("#[cfg_attr(feature = \"a\", allow(dead_code))]\nfn f() {}\n", &config).len(), 1);
    }

    /// #42 (4): the attributes that a `cfg_attr` of this machine's platform gives are on the item, as clippy 1.100.1 on macOS
    /// and Linux has them (2026-12-21), and so are those of a feature: an outer `allow` against an inner one. One of `test`
    /// gives nothing to the list.
    #[test]
    fn a_cfg_attr_of_this_machine_gives_the_list_its_attributes() {
        let mixed = |predicate: &str| {
            let text = format!("#[cfg_attr({predicate}, allow(dead_code))]\nmod a {{\n    #![allow(unused)]\n}}\n");
            lint_source(&text, &config_with(Lint::MixedAttributesStyle)).len()
        };
        assert_eq!(mixed("unix"), usize::from(cfg!(unix)));
        assert_eq!(mixed("not(windows)"), usize::from(cfg!(unix)));
        assert_eq!(mixed("windows"), usize::from(cfg!(windows)));
        assert_eq!(mixed("all()"), 1);
        assert_eq!(mixed("target_env = \"gnu\""), 0);
        assert_eq!(mixed("not(feature = \"a\")"), 1);
        assert_eq!(mixed("test"), 0);
        let mut config = config_with(Lint::MixedAttributesStyle);
        config.features.insert("a".to_string());
        let text = "#[cfg_attr(not(feature = \"a\"), allow(dead_code))]\nmod a {\n    #![allow(unused)]\n}\n";
        assert_eq!(lint_source(text, &config).len(), 0);
    }

    fn config_with(lint: Lint) -> Config {
        let mut config = Config::default();
        config.set(lint, Level::Warn);
        config
    }

    #[test]
    fn inline_always_reads_the_first_inline_of_each_build() {
        let at = |attrs: &str| {
            let text = format!("{attrs}\nfn f() {{\n    1;\n}}\n");
            places(Lint::InlineAlways, &text)
        };
        assert_eq!(at("#[inline(always)]"), [(1, 1)]);
        assert_eq!(at("#[inline]\n#[inline(always)]"), []);
        assert_eq!(at("#[inline(always)]\n#[inline]"), [(1, 1)]);
        assert_eq!(at("#[cfg_attr(test, inline(always))]"), [(1, 18)]);
        assert_eq!(at("#[cfg_attr(test, inline)]\n#[inline(always)]").len(), 1);
        assert_eq!(at("#[cfg_attr(feature = \"a\", inline)]\n#[inline(always)]"), []);
    }

    #[test]
    fn the_work_of_a_file_grows_with_its_size() {
        type Input = fn(usize) -> String;
        let inputs: [(&str, Input); 4] = [
            ("allows on one item", |n| format!("{}fn f() {{}}\n", "#[allow(a, reason = \"x\")]\n".repeat(n))),
            ("cfg_attrs on one item", |n| format!("{}fn f() {{}}\n", "#[cfg_attr(test, allow(a))]\n".repeat(n))),
            ("inline attributes on one function", |n| format!("{}fn f() {{ 1; }}\n", "#[cfg_attr(test, inline(never))]\n".repeat(n))),
            ("functions", |n| "#[inline(always)]\nfn f() { 1; }\n".repeat(n)),
        ];
        let mut config = Config::default();
        with(&mut config, &[Lint::AllowAttributes, Lint::AllowAttributesWithoutReason, Lint::InlineAlways]);
        for (name, input) in inputs {
            let [small, large] = [100, 400].map(|n| {
                let text = input(n);
                steps(|| drop(lint_source(&text, &config)))
            });
            assert!(small > 0, "{name}: nothing is counted");
            assert!(large < small * 6, "{name}: {small} steps, then {large}");
        }
    }
}
