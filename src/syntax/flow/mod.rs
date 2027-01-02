//! The lints of control flow and matches that clippy runs after expansion, on what HIR has of the code: `if`s,
//! loops, `match`es, patterns and assignments. Each family is in its own file, ported from clippy 1.100.1's.
//!
//! The syntax tree has parentheses where HIR has none, and a macro call where HIR has what it expanded to: the
//! helpers here make the first away, and the lints look at the second as far as the tokens of the call tell.

mod assignments;
mod branches;
mod calls;
mod imports;
pub(crate) mod loops;
mod matches;
mod nesting;
pub(crate) mod options;
pub(crate) mod patterns;
mod pure_macros;
pub(in crate::syntax) mod spanless;
mod units;

pub(crate) use assignments::{last_reserve, repeated_operand};
pub(crate) use branches::peel_blocks_with_stmt;
pub(crate) use options::Flow;
pub(crate) use patterns::peel_blocks;

use super::{OneBuild, Place, Sink};
use crate::Config;
use ra_ap_syntax::ast::{self, AstNode};
use ra_ap_syntax::{SyntaxKind, SyntaxNode};

/// The kinds of node that [`check`] is for.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::SOURCE_FILE
            | SyntaxKind::REF_PAT
            | SyntaxKind::OR_PAT
            | SyntaxKind::LET_STMT
            | SyntaxKind::BIN_EXPR
            | SyntaxKind::STMT_LIST
            | SyntaxKind::IF_EXPR
            | SyntaxKind::EXPR_STMT
            | SyntaxKind::IMPL
            | SyntaxKind::METHOD_CALL_EXPR
            | SyntaxKind::MATCH_EXPR
            | SyntaxKind::LET_EXPR
            | SyntaxKind::LOOP_EXPR
            | SyntaxKind::FOR_EXPR
            | SyntaxKind::FN
            | SyntaxKind::RETURN_EXPR
            | SyntaxKind::BREAK_EXPR
            | SyntaxKind::PARENTHESIZED_ARG_LIST
    )
}

/// Run the lints of this module on `node` itself.
pub(super) fn check(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, one_build: &OneBuild, sink: &mut Sink<'_>) {
    use SyntaxKind as K;
    match node.kind() {
        K::SOURCE_FILE if outside.is_none() => crate::work::metered("excessive_nesting", || nesting::check(node, config, sink)),
        K::REF_PAT => patterns::needless_borrowed_reference(node, sink),
        K::OR_PAT => patterns::manual_range_patterns(node, sink),
        K::LET_STMT => patterns::infallible_destructuring_match(node, sink),
        K::BIN_EXPR => {
            // `name = value` in the arguments of a format isn't an assignment.
            if !super::arguments::is_named(node, outside) {
                assignments::self_assignment(node, sink);
                assignments::misrefactored_assign_op(node, sink);
            }
        }
        K::STMT_LIST => {
            if let Some(place) = outside {
                crate::work::metered("excessive_nesting", || nesting::in_arguments(node, place, config, sink));
            }
            assignments::reserve_after_initialization(node, sink);
            units::final_unit(node, sink);
        }
        K::IF_EXPR => {
            assignments::manual_take(node, config, sink);
            branches::if_same_then_else(node, sink);
            branches::blocks_in_conditions(node, sink);
            branches::needless_bool_assign(node, sink);
            branches::collapsible_if(node, config, sink);
        }
        K::EXPR_STMT => branches::needless_ifs(node, sink),
        K::IMPL => calls::manual_noop_waker(node, config, sink),
        K::METHOD_CALL_EXPR => calls::some_filter(node, config, sink),
        K::MATCH_EXPR => {
            matches::match_single_binding(node, sink);
            // The `match` that the arguments of `matches!` are parsed as is the macro's: its scrutinee has a span of the
            // expansion, which clippy leaves alone.
            if !(outside.is_some() && is_root_of_arguments(node)) {
                branches::blocks_in_conditions(node, sink);
            }
            branches::block_scrutinee(node, config, outside, sink);
        }
        K::LET_EXPR => branches::block_scrutinee(node, config, outside, sink),
        K::LOOP_EXPR => loops::empty_loop(node, config, one_build, sink),
        K::FOR_EXPR => loops::single_element_loop(node, config, sink),
        K::FN => units::return_type(node, config, sink),
        K::RETURN_EXPR | K::BREAK_EXPR => units::returned_unit(node, sink),
        K::PARENTHESIZED_ARG_LIST => units::closure_bound(node, sink),
        _ => {}
    }
}

/// How deep into an expression the lints look, in levels of expressions: a thread's stack is small, and no one writes code
/// nested so deep. Beyond it two expressions are not the same, and a value may have a side effect.
pub(super) const DEEPEST: usize = 160;

/// HIR has no parentheses.
pub(super) fn peel_parens(mut e: ast::Expr) -> ast::Expr {
    while let ast::Expr::ParenExpr(p) = &e {
        let Some(inner) = p.expr() else { break };
        e = inner;
    }
    e
}

/// Is `node` the whole of what the arguments of a call are parsed as: the body of a function that is made for them?
fn is_root_of_arguments(node: &SyntaxNode) -> bool {
    node.parent().filter(|p| p.kind() == SyntaxKind::STMT_LIST).and_then(|list| list.parent()).is_some_and(|block| {
        block.parent().is_some_and(|f| f.kind() == SyntaxKind::FN && f.parent().is_some_and(|r| r.kind() == SyntaxKind::SOURCE_FILE))
    })
}

/// A block that HIR calls a plain one: not `unsafe`, `async`, `const`, `gen` or `try`.
pub(super) fn is_plain(b: &ast::BlockExpr) -> bool {
    b.unsafe_token().is_none()
        && b.async_token().is_none()
        && b.const_token().is_none()
        && b.gen_token().is_none()
        && b.try_block_modifier().is_none()
}

/// Can there be a finding of this module in the arguments of the macro `name`, whose tokens are `tree`? The arguments
/// are parsed when there can, and most have none.
pub(super) fn may_find(name: &str, tree: &SyntaxNode, config: &Config) -> bool {
    use SyntaxKind as K;
    let pattern_macro = |name: &str| matches!(name, "assert_matches" | "debug_assert_matches" | "matches");
    // A pattern is in a macro that takes one, which may be in the arguments of another.
    let (mut patterns, mut in_pattern) = (pattern_macro(name), false);
    // The two tokens before, for a `()` that ends a block.
    let mut before = [K::EOF; 2];
    for t in tree.descendants_with_tokens().filter_map(ra_ap_syntax::NodeOrToken::into_token).filter(|t| !t.kind().is_trivia()) {
        match t.kind() {
            K::IF_KW | K::LOOP_KW | K::FOR_KW | K::MATCH_KW | K::RETURN_KW | K::BREAK_KW => return true,
            // An assignment: `=`, as the named arguments of a format also have, and `+=` and the others.
            K::EQ
            | K::PLUSEQ
            | K::MINUSEQ
            | K::STAREQ
            | K::SLASHEQ
            | K::PERCENTEQ
            | K::AMPEQ
            | K::PIPEEQ
            | K::CARETEQ
            | K::SHLEQ
            | K::SHREQ => {
                return true;
            }
            K::R_CURLY if before == [K::L_PAREN, K::R_PAREN] => return true,
            // A block is as deep as the call is, which a threshold may find too deep.
            K::L_CURLY if config.flow.nesting_threshold > 0 => return true,
            K::PIPE | K::REF_KW => in_pattern = true,
            K::IDENT if t.text() == "filter" => return true,
            K::IDENT => patterns |= pattern_macro(t.text()),
            _ => {}
        }
        before = [before[1], t.kind()];
    }
    patterns && in_pattern
}

/// The name without the `r#` of a raw identifier.
pub(super) fn bare(name: &str) -> &str {
    super::bare(name)
}

/// A block with nothing in it: no statement, and no expression at the end. A comment is nothing.
pub(super) fn is_empty_block(b: &ast::BlockExpr) -> bool {
    b.stmt_list().is_some_and(|list| {
        list.tail_expr().is_none() && list.statements().all(|s| matches!(&s, ast::Stmt::ExprStmt(e) if e.expr().is_none()))
    })
}

/// The node of a statement that its attributes are on: the statement itself for a `let`, and for an expression the
/// first node, from the left, that has them.
pub(super) fn attribute_holder(stmt: &SyntaxNode) -> SyntaxNode {
    let mut node = stmt.clone();
    loop {
        if node.children().next().is_some_and(|c| c.kind() == SyntaxKind::ATTR) {
            return node;
        }
        match node.children().find(|c| ast::Expr::can_cast(c.kind())) {
            Some(inner) if node.kind() != SyntaxKind::LET_STMT => node = inner,
            _ => return stmt.clone(),
        }
    }
}

/// The lints of this module in the tests of its files.
#[cfg(test)]
mod tests {
    use crate::{Config, Level, Lint, lint_source, work};

    /// The places (line and column, from 1) of what `lint` finds in `text` when `set` has changed the configuration.
    fn places_with(lint: Lint, text: &str, set: impl FnOnce(&mut Config)) -> Vec<(u32, u32)> {
        let mut config = Config::default();
        for &other in Lint::ALL {
            config.set(other, Level::Allow);
        }
        config.set(lint, Level::Warn);
        set(&mut config);
        lint_source(text, &config).into_iter().map(|f| (f.line, f.column)).collect()
    }

    fn places(lint: Lint, text: &str) -> Vec<(u32, u32)> {
        places_with(lint, text, |_| {})
    }

    // Each answer below is real clippy 1.100.1's (2026-12-20), by `scripts/scoreboard.py fixtures` or by hand.

    // Real clippy 1.101.0 (2027-01-02), by hand, on each body, except where silence is said to be ours.
    #[test]
    fn a_mutable_reference_is_needless_where_it_may_move() {
        let found = |body: &str| {
            let text = format!("fn f(v: Option<&mut u8>, w: (u8, Option<&mut u8>), go: bool) {{ {body} }}\n");
            places(Lint::NeedlessBorrowedReference, &text).len()
        };
        for body in [
            "if let Some(&mut ref mut x) = v { *x = 1; } else { drop(v); }",
            "if go && let Some(&mut ref mut x) = (v) { *x = 1; }",
            "let n = match v { Some(&mut ref mut x) if *x == 1 => *x, _ => 0 };",
            "for u in [v] { if let Some(&mut ref mut x) = u { *x = 1; } }",
            "let mut all = vec![v]; while let Some(u) = all.pop() { match u { Some(&mut ref mut x) => *x = 1, None => {} } }",
            "loop { let u = Some(&mut *Box::new(1)); if let Some(&mut ref mut x) = u { *x = 1; } }",
        ] {
            assert_eq!(found(body), 1, "{body}");
        }
        for body in [
            "if let Some(&mut ref mut x) = v { *x = 1; } drop(v);",
            "if let Some(&mut ref mut x) = v { *x = 1; } println!(\"{v:?}\");",
            "loop { if let Some(&mut ref mut x) = v { *x = 1; } break; }",
            "while let Some(&mut ref mut x) = v { *x = 1; }",
            "if let Some(&mut ref mut x) = w.1 { *x = 1; }",
            "let Some(&mut ref mut x) = v else { return };",
            "if let Some(&mut ref mut x @ _) = v { *x = 1; }",
            "if let Some(&mut ref x) = v {}",
            "match v { Some(&mut ref mut x) | Some(&mut ref mut x) => {} None => {} }",
            "let u = &mut { v }; match u { &mut Some(&mut ref mut x) => {} _ => {} }",
            "let mut g = move || { if let Some(&mut ref mut x) = v { *x = 1; } }; g();",
            // Ours: another variable, the arguments of a macro, and a closure that is called once.
            "if let Some(&mut ref mut x) = v { *x = 1; } let v = 1;",
            "assert!(match v { Some(&mut ref mut x) => *x == 1, None => true });",
            "std::thread::spawn(move || { if let Some(&mut ref mut x) = v { *x = 1; } });",
        ] {
            assert_eq!(found(body), 0, "{body}");
        }
    }

    #[test]
    fn a_cfg_attr_may_give_the_panic_handler_attribute() {
        // Real clippy, with the condition on, reports none; a function with no such attribute has the finding.
        let handler = "#[cfg_attr(not(test), panic_handler)]\nfn p() -> ! { loop {} }\n";
        assert_eq!(places(Lint::EmptyLoop, handler), []);
        assert_eq!(places(Lint::EmptyLoop, "#[cfg_attr(not(test), inline)]\nfn p() -> ! { loop {} }\n"), [(2, 15)]);
    }

    #[test]
    fn a_loop_is_empty_where_a_build_has_nothing_of_it() {
        let count = |body: &str| places(Lint::EmptyLoop, &format!("fn f() {{ loop {{ {body} }} }}\n")).len();
        for body in [
            "",
            ";",
            "#[cfg(target_os = \"none\")] a();",
            "#[cfg(target_os = \"none\")] a()",
            "#[cfg(test)] a();",
            "#[cfg(not(test))] let _a = 1;",
            "; #[cfg(test)] println!(); /* a */ #[cfg(target_os = \"none\")] fn b() {}",
        ] {
            assert_eq!(count(body), 1, "{body}");
        }
        for body in [
            "a();",
            "#[allow(unused)] a();",
            "#[cfg(not(target_os = \"none\"))] a();",
            "#[cfg(test)] a(); #[cfg(not(test))] b();",
            "#[cfg(target_os = \"none\")] a(); b();",
            // A build may have it.
            "#[cfg(target_feature = \"avx\")] a();",
        ] {
            assert_eq!(count(body), 0, "{body}");
        }
        // In a macro's arguments too, unless the build that has the finding hasn't the macro's call.
        for (around, cfg, want) in
            [("", "target_os = \"none\"", 1), ("", "test", 1), ("#[cfg(test)]", "test", 0), ("#[cfg(test)]", "not(test)", 1)]
        {
            let text = format!("fn f() {{ {around} println!(\"{{}}\", {{ loop {{ #[cfg({cfg})] a(); }} }}); }}\n");
            assert_eq!(places(Lint::EmptyLoop, &text).len(), want, "{around} {cfg}");
        }
    }

    /// clippy 1.100.1 has the `cfg` that a `cfg_attr` gives a macro's call, and no level that it gives (`cargo clippy --all-targets`, 2027-01-01).
    #[test]
    fn a_cfg_that_a_cfg_attr_gives_a_macro_s_call_leaves_it_out() {
        let count = |attribute: &str| {
            let text = format!("fn f() {{ #[cfg_attr(not(any()), {attribute})] println!(\"{{}}\", {{ loop {{}} }}); }}\n");
            places_with(Lint::EmptyLoop, &text, |c| c.only_built = true).len()
        };
        for (attribute, want) in [
            ("cfg(any())", 0),
            ("cfg(target_os = \"none\")", 0),
            ("cfg_attr(not(any()), cfg(any()))", 0),
            ("allow(clippy::empty_loop), cfg(any())", 0),
            ("cfg(test)", 1),
            ("allow(clippy::empty_loop)", 1),
            ("allow(clippy::empty_loop), cfg(test)", 1),
        ] {
            assert_eq!(count(attribute), want, "{attribute}");
        }
    }

    #[test]
    fn the_edition_and_the_msrv_say_whether_an_if_let_is_joined() {
        let text = "fn f(a: bool, o: Option<u8>) {\n    if a {\n        if let Some(x) = o { g(x); }\n    }\n}\n";
        assert_eq!(places(Lint::CollapsibleIf, text), [(2, 5)]);
        assert_eq!(places_with(Lint::CollapsibleIf, text, |c| c.flow.edition = 2021), []);
        assert_eq!(places_with(Lint::CollapsibleIf, text, |c| c.flow.msrv = Some((1, 87, 0))), []);
        assert_eq!(places_with(Lint::CollapsibleIf, text, |c| c.flow.msrv = Some((1, 88, 0))), [(2, 5)]);
        // A `#[clippy::msrv]` is nearer than the package's.
        let attr = format!("#[clippy::msrv = \"1.70\"]\n{text}");
        assert_eq!(places_with(Lint::CollapsibleIf, &attr, |c| c.flow.msrv = Some((1, 88, 0))), []);
        let attr = format!("#[clippy::msrv = \"1.70\"]\nmod m {{\n{text}}}\n");
        assert_eq!(places_with(Lint::CollapsibleIf, &attr, |c| c.flow.msrv = Some((1, 88, 0))), []);
        let newer = format!("#[clippy::msrv = \"1.88\"]\n{text}");
        assert_eq!(places_with(Lint::CollapsibleIf, &newer, |c| c.flow.msrv = Some((1, 70, 0))), [(3, 5)]);
        // Two conditions that are not `let`s need none of that.
        let plain = "fn f(a: bool, b: bool) {\n    if a {\n        if b { g(); }\n    }\n}\n";
        assert_eq!(places_with(Lint::CollapsibleIf, plain, |c| c.flow.edition = 2015), [(2, 5)]);
    }

    #[test]
    fn a_comment_between_the_ifs_is_something_unless_the_option_says_it_isnt() {
        let text = "fn f(a: bool, b: bool) {\n    if a {\n        // why\n        if b { g(); }\n    }\n}\n";
        assert_eq!(places(Lint::CollapsibleIf, text), []);
        assert_eq!(places_with(Lint::CollapsibleIf, text, |c| c.flow.commented_code = true), [(2, 5)]);
    }

    #[test]
    fn the_scrutinee_in_braces_is_for_editions_before_2024() {
        let text = "fn f(o: Option<u8>) {\n    match { o } { _ => {} }\n    if let Some(x) = { o } {}\n}\n";
        assert_eq!(places(Lint::BlockScrutinee, text), []);
        assert_eq!(places_with(Lint::BlockScrutinee, text, |c| c.flow.edition = 2021), [(2, 11), (3, 22)]);
        assert_eq!(places_with(Lint::BlockScrutinee, text, |c| c.flow.edition = 2015), [(2, 11), (3, 22)]);
        // The `match` that a macro makes is none of the file's.
        let made = "fn f(o: Option<u8>) { matches!({ o }, Some(a) if { let b = 1; b > a }); }";
        assert_eq!(places_with(Lint::BlockScrutinee, made, |c| c.flow.edition = 2021), []);
    }

    #[test]
    fn a_single_element_array_is_looked_at_from_edition_2021() {
        let text = "fn f(a: u8) {\n    for x in [a] { g(x); }\n    for x in &[a] { g(*x); }\n}\n";
        assert_eq!(places_with(Lint::SingleElementLoop, text, |c| c.flow.edition = 2018), [(3, 5)]);
        assert_eq!(places_with(Lint::SingleElementLoop, text, |c| c.flow.edition = 2021), [(2, 5), (3, 5)]);
    }

    #[test]
    fn a_lint_that_needs_a_newer_rust_waits_for_it() {
        let take = "fn f(mut a: bool) -> bool {\n    if a { a = false; true } else { false }\n}\n";
        assert_eq!(places(Lint::ManualTake, take), [(2, 5)]);
        assert_eq!(places_with(Lint::ManualTake, take, |c| c.flow.msrv = Some((1, 39, 0))), []);
        let filter = "fn f(a: u8, b: bool) { let _ = Some(a).filter(|_| b); }\n";
        assert_eq!(places_with(Lint::SomeFilter, filter, |c| c.flow.msrv = Some((1, 61, 0))), []);
        assert_eq!(places_with(Lint::SomeFilter, filter, |c| c.flow.msrv = Some((1, 62, 0))), [(1, 32)]);
        let waker = "use std::sync::Arc;\nuse std::task::Wake;\nstruct A;\nimpl Wake for A { fn wake(self: Arc<Self>) {} }\n";
        assert_eq!(places(Lint::ManualNoopWaker, waker), [(4, 6)]);
        assert_eq!(places_with(Lint::ManualNoopWaker, waker, |c| c.flow.msrv = Some((1, 84, 0))), []);
    }

    #[test]
    fn nesting_is_counted_from_the_threshold_and_not_looked_for_without_one() {
        let text = "fn f(a: bool) {\n    if a {\n        if a {\n            g();\n        }\n    }\n}\n";
        assert_eq!(places(Lint::ExcessiveNesting, text), []);
        assert_eq!(places_with(Lint::ExcessiveNesting, text, |c| c.flow.nesting_threshold = 1), [(2, 10)]);
        assert_eq!(places_with(Lint::ExcessiveNesting, text, |c| c.flow.nesting_threshold = 2), [(3, 14)]);
        assert_eq!(places_with(Lint::ExcessiveNesting, text, |c| c.flow.nesting_threshold = 3), []);
    }

    #[test]
    fn what_only_types_or_names_would_tell_is_left_alone() {
        // Two equal blocks that a literal's suffix or the operands of `+` tell apart in clippy's eyes only by types.
        let ifs = "fn f(c: bool, a: u8, b: u8) {\n    if c { g(1u8); } else { g(1); }\n    if c { g(a + b); } else { g(b + a); }\n}\n";
        assert_eq!(places(Lint::IfSameThenElse, ifs), []);
        // A literal on the left says the type is a primitive one, and a name doesn't.
        let swapped = "fn f(c: bool, a: u8) {\n    if c { g(1 + a); } else { g(a + 1); }\n    if c { g(a + 1); } else { g(1 + a); }\n}\n";
        assert_eq!(places(Lint::IfSameThenElse, swapped), [(2, 10)]);
        // In edition 2024 a function that ends in a call may end in one that never returns.
        let unit = "fn f() -> () { g() }\nfn h() -> () { 1 + 1; }\n";
        assert_eq!(places(Lint::UnusedUnit, unit), [(2, 7)]);
        assert_eq!(places_with(Lint::UnusedUnit, unit, |c| c.flow.edition = 2021), [(1, 7), (2, 7)]);
        // So may a macro in a loop's head, unless it is one of std's that return (#63).
        let heads = "fn a() -> () { while { todo!() } {} }\nfn b(n: u8) -> () { while n > { unreachable!() } {} }\n\
                     fn c() -> () { for _ in once({ panic!() as u8 }) {} }\nfn d() -> () { while matches!(1, 2) {} }\n\
                     fn e() -> () { for _ in once(|| -> u8 { todo!() }) {} }\nfn f() -> () { while ::std::matches!(cfg!(x), true) {} }\n\
                     fn g() -> () { while { let _ = async { todo!() }; false } {} }\nfn h() -> () { while std::todo!() {} }\n\
                     fn i() -> () { while matches!(todo!(), 1) {} }\nfn j() -> () { for _ in vec![line!()] {} }\n";
        assert_eq!(places(Lint::UnusedUnit, heads), [(4, 7), (5, 7), (6, 7), (7, 7), (10, 7)]);
    }

    #[test]
    fn a_name_that_the_file_gives_to_another_thing_is_not_std_s() {
        let own = "struct Vec;\nimpl Vec { fn new() -> Vec { Vec } fn reserve(&mut self, n: u8) {} }\nfn f() {\n    let mut v = Vec::new();\n    v.reserve(1);\n    v.reserve(2);\n}\n";
        assert_eq!(places(Lint::ReserveAfterInitialization, own), []);
        let std = "use std::vec::Vec;\nfn f() {\n    let mut v: Vec<u8> = Vec::new();\n    v.reserve(1);\n    g();\n}\n";
        assert_eq!(places(Lint::ReserveAfterInitialization, std), [(3, 5)]);
        let other = "use other::Wake;\nstruct A;\nimpl Wake for A { fn wake(self: u8) {} }\n";
        assert_eq!(places(Lint::ManualNoopWaker, other), []);
        // A glob of the parent module, as a `mod tests` has.
        let glob = "use std::sync::Arc;\nuse std::task::Wake;\nmod tests {\n    use super::*;\n    struct A;\n    impl Wake for A { fn wake(self: Arc<Self>) {} }\n}\n";
        assert_eq!(places(Lint::ManualNoopWaker, glob), [(6, 10)]);
    }

    #[test]
    fn a_macro_that_the_file_defines_may_jump_out_of_a_loop() {
        let text = "macro_rules! skip { () => { continue }; }\nfn f(a: u8) {\n    for x in [a] { skip!(); }\n    for x in [a] { println!(\"{x}\"); }\n}\n";
        assert_eq!(places(Lint::SingleElementLoop, text), [(4, 5)]);
    }

    // Real clippy 1.99.1 and 1.100.1 (2026-12-23), by hand, on each body here and in the next test.
    #[test]
    fn a_for_a_while_or_an_await_in_the_body_of_a_loop_is_a_jump() {
        let macros = "macro_rules! each { ($n:expr) => { for y in 0..$n { g(y); } }; }\n\
                      macro_rules! until { ($n:expr) => { while $n > 200 {} }; }\n";
        for body in [
            "for y in 0..x { g(y); }",
            "'l: for y in 0..x { g(y); }",
            "while x > 200 {}",
            "while let Some(1) = Some(x) {}",
            "if x > 1 { let z = { for y in 0..x {} }; }",
            "std::future::ready(x).await;",
            "each!(x);",
            "until!(x);",
            "dbg!({ for y in 0..x {} 1 });",
            "dbg!({ for P { y } in [P { y: x }] {} 1 });",
        ] {
            let text = format!("{macros}struct P {{ y: u8 }}\nasync fn f(a: u8) {{\n    for x in [a] {{ {body} }}\n}}\n");
            assert_eq!(places(Lint::SingleElementLoop, &text), [], "{body}");
        }
        // The loop in the body has a body of its own.
        let nested = "fn f(a: u8) {\n    for x in [a] {\n        for y in [x] { g(y); }\n    }\n}\n";
        assert_eq!(places(Lint::SingleElementLoop, nested), [(3, 9)]);
    }

    #[test]
    fn a_for_that_is_no_loop_of_the_body_is_no_jump() {
        let macros = "macro_rules! copy { ($t:ident) => { struct $t; impl Clone for $t { fn clone(&self) -> $t { $t } } }; }\n\
                      macro_rules! any { () => { let _h: Option<for<'a> fn(&'a u8)> = None; }; }\n";
        for body in [
            "loop {}",
            "loop { return; }",
            "let c = || for y in 0..x { g(y); };",
            "let c = || { while x > 200 {} };",
            "let c = async { for y in 0..x { g(y); } };",
            "let c = async { std::future::ready(x).await };",
            "let c = const { while false {} 1 };",
            "fn i() { for y in 0..3 { g(y); } while false {} }",
            "struct Z; impl Clone for Z { fn clone(&self) -> Z { Z } }",
            "let c: Option<for<'a> fn(&'a u8)> = None;",
            "copy!(Q);",
            "any!();",
            "dbg!({ struct T; impl Clone for T { fn clone(&self) -> T { T } } 1 });",
        ] {
            let text = format!("{macros}async fn f(a: u8) {{\n    for x in [a] {{ {body} }}\n}}\n");
            assert_eq!(places(Lint::SingleElementLoop, &text), [(4, 5)], "{body}");
        }
    }

    #[test]
    fn nothing_here_is_found_in_the_code_of_a_macro_call_that_isnt_a_std_one() {
        let text = "fn f(a: bool) { my::m!(if a { if a { g(); } } else { g(); }); }\n";
        assert_eq!(places(Lint::CollapsibleIf, text), []);
        let std = "fn f(a: bool) { println!(\"{}\", if a { 1 } else { 1 }); }\n";
        assert_eq!(places(Lint::IfSameThenElse, std), [(1, 37)]);
    }

    /// Each input has one thing `n` times. With four times as many, the steps grow by about four: by sixteen if each
    /// looks at all the others.
    #[test]
    fn the_steps_grow_with_the_size() {
        type Input = fn(usize) -> String;
        let inputs: [(&str, Input); 12] = [
            ("else ifs in a chain of equal blocks", |n| {
                format!("fn f(a: bool) {{ if a {{ g(); }} {} }}\n", "else if a { g(); } ".repeat(n))
            }),
            ("statements in two equal blocks", |n| format!("fn f(a: bool) {{ if a {{ {0} }} else {{ {0} }} }}\n", "g(1); ".repeat(n))),
            ("comments between statements of two blocks", |n| {
                format!("fn f(a: bool) {{ if a {{ {0} }} else {{ {0} }} }}\n", "g(1); // c\n".repeat(n))
            }),
            ("reserves after creations", |n| format!("fn f() {{ {} }}\n", "let mut v: Vec<u8> = Vec::new(); v.reserve(1); ".repeat(n))),
            ("one vector and many reserves", |n| format!("fn f() {{ let mut v: Vec<u8> = Vec::new(); {} }}\n", "v.reserve(1); ".repeat(n))),
            // A quarter as deep: 400 levels are past the limit on nesting, and the file isn't checked then.
            ("nested blocks that are not too nested", |n| {
                format!("fn f(a: bool) {{ {}{} }}\n", "if a { ".repeat(n / 4), "} ".repeat(n / 4))
            }),
            ("single element loops, one in another", |n| {
                format!("fn f(a: u8) {{ {} g(a); {} }}\n", "for _ in [a] { ".repeat(n / 4), "} ".repeat(n / 4))
            }),
            ("single element loops that call macros", |n| {
                let loops: String = (0..n).map(|i| format!("for _ in [a] {{ m{i}!(a); }} ")).collect();
                format!("fn f(a: u8) {{ {loops} }}\n")
            }),
            ("single element loops that call macros, one in another", |n| {
                format!("fn f(a: u8) {{ {} g(a); {} }}\n", "for _ in [a] { m!(a); ".repeat(n / 4), "} ".repeat(n / 4))
            }),
            ("the word `for` in the tokens of a macro in a single element loop", |n| {
                format!("fn f(a: u8) {{ for _ in [a] {{ m!({}); }} }}\n", "for ".repeat(n))
            }),
            ("matches of one arm", |n| format!("fn f(x: u8) {{ {} }}\n", "match x { y => g(y) } ".repeat(n))),
            ("or-patterns of many numbers", |n| {
                let alternatives: Vec<String> = (0..n).map(|i| (i * 2).to_string()).collect();
                format!("fn f(x: u64) {{ match x {{ {} => {{}} _ => {{}} }} }}\n", alternatives.join(" | "))
            }),
        ];
        let mut config = Config::default();
        for &lint in Lint::ALL {
            config.set(lint, Level::Warn);
        }
        config.flow.nesting_threshold = 1_000_000;
        for (name, input) in inputs {
            let [small, large] = [100, 400].map(|n| {
                let text = input(n);
                work::steps(|| drop(lint_source(&text, &config)))
            });
            assert!(small > 0, "{name}: nothing is counted");
            assert!(large < small * 6, "{name}: {small} steps, then {large}");
        }
    }

    #[test]
    fn code_nested_far_deeper_than_it_is_written_overflows_nothing() {
        // On a thread with the stack that the workers have.
        let run = |text: String| {
            std::thread::Builder::new()
                .stack_size(2 << 20)
                .spawn(move || {
                    let mut config = Config::default();
                    for &lint in Lint::ALL {
                        config.set(lint, Level::Warn);
                    }
                    config.flow.nesting_threshold = 3;
                    // Past the limit on nesting the file is refused, which is an answer: it isn't checked.
                    let (found, refused) = crate::nesting::watch(|| crate::nesting::tree(&text).map(|_| lint_source(&text, &config).len()));
                    assert_eq!(found.is_none(), refused);
                    found
                })
                .expect("a thread")
                .join()
                .expect("no overflow")
        };
        let n = 240;
        run(format!("fn f(a: bool) {{ {}g(){} }}\n", "if a { ".repeat(n), " }".repeat(n)));
        run(format!("fn f(a: bool) {{ g({}1{}); }}\n", "(".repeat(n), ")".repeat(n)));
        run(format!("fn f(a: bool) {{ if a {{ g({0}1{1}); }} else {{ g({0}1{1}); }} }}\n", "(".repeat(n), ")".repeat(n)));
        run(format!("fn f(a: bool) {{ if a {{ {0} }} else {{ {0} }} }}\n", "{ ".repeat(n) + &"}".repeat(n)));
        run(format!("fn f(a: u8) {{ {}g(a){} }}\n", "g(".repeat(n), ")".repeat(n)));
        run(format!("fn f(a: u8) {{ let b = {}a{}; }}\n", "&".repeat(n), "".repeat(n)));
        run(format!("fn f(a: u8) {{ match a {{ {}1{} => {{}} _ => {{}} }} }}\n", "(".repeat(n), ")".repeat(n)));
        // A chain of `else if`s is a tree as deep as it is long.
        run(format!("fn f(a: bool) {{ if a {{ 1 }} {} else {{ 1 }} }}\n", "else if a { 1 } ".repeat(1000)));
        run(format!("fn f(a: bool) {{ if a {{ g(); }} {} else {{ g(); }} }}\n", "else if a { g(); } ".repeat(1000)));
    }

    #[test]
    fn no_cut_of_a_file_makes_it_panic() {
        let src = "#![clippy::msrv = \"1.60\"]\nuse std::sync::Arc; use std::task::Wake;\nstruct W; impl Wake for W { fn wake(self: Arc<Self>) {} }\nfn f(a: bool, o: Option<u8>, mut v: Vec<u8>) -> () {\n    if a { if a { g(); } } else { g(); }\n    if a {}\n    if { a } { g(); }\n    loop {}\n    for x in [1] { g(x); }\n    let mut w: Vec<u8> = Vec::new(); w.reserve(1);\n    let y = match o { Some(n) => n, None => return () };\n    match o { z => g(z) }\n    match 1 { 1 | 2 | 3 => {} _ => {} }\n    let &ref r = &1; let mut t = true; if a { t = false; true } else { false };\n    a = a; a += a + 1; let _ = Some(1).filter(|_| a);\n    if a { t = true } else { t = false }\n    match { o } { _ => {} }\n    unsafe { if a { if a { g(); } } }\n}\n";
        let mut config = Config::default();
        for &lint in Lint::ALL {
            config.set(lint, Level::Warn);
        }
        config.flow.edition = 2021;
        config.flow.nesting_threshold = 1;
        assert!(lint_source(src, &config).len() > 15);
        for (end, _) in src.char_indices() {
            let _ = lint_source(&src[..end], &config);
            let _ = lint_source(&src[end..], &config);
        }
    }
}
