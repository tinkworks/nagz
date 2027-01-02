//! `mixed_read_write_in_expression` of clippy's `restriction` group: a variable that one part of an expression reads and another sets, so that what is read
//! hangs on the order of the two.
//!
//! Ported from the file of its name in clippy (rust-clippy at `rust-1.100.0`), a late pass. It goes up from each assignment to a variable, through the expressions that
//! evaluate all of their parts, and looks for the variable in the other parts.

use super::constructs::is_checked;
use super::handling::{Names, Use, names_of};
use super::idioms::peel_parens;
use super::scan::wanted;
use super::usages::with_parentheses;
use super::{Place, Sink, bare};
use crate::work::{counted, step};
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, BinaryOp, HasArgList, HasName};
use ra_ap_syntax::{NodeOrToken, SyntaxKind, SyntaxNode, TextRange, TextSize};

/// The lints of this module.
pub(super) const LINTS: &[Lint] = &[Lint::MixedReadWriteInExpression];

const LINT: Lint = Lint::MixedReadWriteInExpression;

/// The kinds of node that [`check`] is for.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    kind == SyntaxKind::BIN_EXPR
}

/// Run the lint on `node`. In a macro's arguments what is around it isn't known, and it isn't looked at.
pub(super) fn check(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    if !wants(node.kind()) || !wanted(LINT) || outside.is_some() {
        return;
    }
    // Its green tree first: most operators set nothing.
    let sets = |kind: u16| SyntaxKind::from(kind).is_punct() && !matches!(SyntaxKind::from(kind), SyntaxKind::EQ2 | SyntaxKind::NEQ);
    if !node.green().children().filter_map(NodeOrToken::into_token).any(|t| sets(t.kind().0) && t.text().ends_with('=')) {
        return;
    }
    let Some(set) = ast::BinExpr::cast(node.clone()) else { return };
    if !matches!(set.op_kind(), Some(BinaryOp::Assignment { .. })) {
        return;
    }
    // `(a, b) = c` sets each of them.
    let mut set = set.lhs().into_iter().collect::<Vec<_>>();
    while let Some(target) = set.pop() {
        step(1);
        match target {
            ast::Expr::PathExpr(variable) => variable_is_set(node, &variable, config, sink),
            ast::Expr::ParenExpr(p) => set.extend(p.expr()),
            ast::Expr::TupleExpr(t) => set.extend(t.fields()),
            ast::Expr::ArrayExpr(a) => set.extend(a.syntax().children().filter_map(ast::Expr::cast)),
            ast::Expr::CallExpr(c) => set.extend(c.arg_list().into_iter().flat_map(|l| l.args())),
            ast::Expr::RecordExpr(r) => {
                set.extend(r.record_expr_field_list().into_iter().flat_map(|l| l.fields()).filter_map(|f| f.expr()));
            }
            _ => {}
        }
    }
}

/// The innermost statement that has both the assignment `set` and the read of its variable at `read`.
pub(crate) fn statement(set: &SyntaxNode, read: TextSize) -> Option<SyntaxNode> {
    let is_statement = |n: &SyntaxNode| n.parent().is_some_and(|around| around.kind() == SyntaxKind::STMT_LIST);
    counted(set.ancestors()).find(|n| is_statement(n) && n.text_range().contains(read))
}

/// `variable` is set by the assignment `node`: what reads it beside that?
fn variable_is_set(node: &SyntaxNode, variable: &ast::PathExpr, config: &Config, sink: &mut Sink<'_>) {
    let Some(name) = variable.path().and_then(|p| p.as_single_name_ref()) else { return };
    let name = bare(name.text()).to_string();
    let mut found = Vec::new();
    let mut names = None;
    // What is around the part that has the assignment, and is evaluated with it.
    let mut part = node.clone();
    for around in counted(node.ancestors().skip(1)) {
        if is_evaluated_later(&around) || ast::Item::can_cast(around.kind()) {
            break;
        }
        if evaluates_all(&around) {
            let names = names.get_or_insert_with(|| names_of(node, false));
            found.extend(reads(&name, &around, part.text_range(), names));
        }
        // Clippy takes the `else` of a `let` for something beside its value.
        if around.kind() == SyntaxKind::LET_ELSE
            && let Some(value) = around.parent().and_then(ast::LetStmt::cast).and_then(|l| l.initializer()).and_then(peel_parens)
            && evaluates_all(value.syntax())
        {
            let names = names.get_or_insert_with(|| names_of(node, false));
            found.extend(reads(&name, value.syntax(), TextRange::default(), names));
        }
        // The arguments of a call and the fields of a struct are in a list, with the others beside them.
        if ast::Expr::can_cast(around.kind()) {
            part = around;
        }
    }
    let Some(names) = names.filter(|_| !found.is_empty()) else { return };
    let Some(binding) = binding_of(variable.syntax(), &name, &names) else { return };
    if !is_checked(node, config, None) {
        return;
    }
    for read in found {
        if binding_of(&read, &name, &names) == Some(binding) {
            sink(LINT, node, with_parentheses(&read).text_range().start(), format!("unsequenced read of `{name}`").into());
        }
    }
}

/// Is what is in `node` evaluated at another time, or never: is it a closure or an `async` block?
fn is_evaluated_later(node: &SyntaxNode) -> bool {
    match node.kind() {
        SyntaxKind::CLOSURE_EXPR => true,
        SyntaxKind::BLOCK_EXPR => ast::BlockExpr::cast(node.clone())
            .is_some_and(|b| b.async_token().is_some() || b.const_token().is_some() || b.gen_token().is_some()),
        _ => false,
    }
}

/// Does `node` evaluate each of its parts, one after the other?
fn evaluates_all(node: &SyntaxNode) -> bool {
    use SyntaxKind as K;
    match node.kind() {
        K::ARRAY_EXPR | K::CALL_EXPR | K::INDEX_EXPR | K::METHOD_CALL_EXPR | K::RANGE_EXPR | K::RECORD_EXPR | K::TUPLE_EXPR => true,
        K::BIN_EXPR => ast::BinExpr::cast(node.clone()).is_some_and(|b| match b.op_kind() {
            Some(BinaryOp::LogicOp(_)) | None => false,
            // `(a, b) = c` is a `let` and a statement for each.
            Some(BinaryOp::Assignment { op: None }) => !b.lhs().and_then(peel_parens).is_some_and(|l| takes_apart(l.syntax().kind())),
            Some(_) => true,
        }),
        _ => false,
    }
}

/// Does an expression of this kind take a value apart where it is assigned to?
fn takes_apart(kind: SyntaxKind) -> bool {
    use SyntaxKind as K;
    matches!(kind, K::ARRAY_EXPR | K::CALL_EXPR | K::RECORD_EXPR | K::TUPLE_EXPR | K::UNDERSCORE_EXPR)
}

/// Where `around` reads `name`, but for `part` of it.
fn reads(name: &str, around: &SyntaxNode, part: TextRange, names: &Names) -> Vec<SyntaxNode> {
    let whole = around.text_range();
    names
        .from(name, whole.start())
        .take_while(|(at, _)| *at < whole.end())
        .filter(|(at, used)| !part.contains(*at) && matches!(used, Use::Read | Use::Write))
        .filter_map(|(at, _)| path_at(around, at))
        .filter(|path| is_a_read(path, around))
        .collect()
}

/// The path that starts at `at` in `node` and is a value.
fn path_at(node: &SyntaxNode, at: TextSize) -> Option<SyntaxNode> {
    let mut inner = node.clone();
    while let NodeOrToken::Node(next) = inner.child_or_token_at_range(TextRange::at(at, 1.into()))? {
        step(1);
        inner = next;
    }
    inner.ancestors().find(|n| n.kind() == SyntaxKind::PATH_EXPR)
}

/// Does `around`, which evaluates all of its parts, read the variable `path`: isn't it only set there or lent, or in what is evaluated later?
fn is_a_read(path: &SyntaxNode, around: &SyntaxNode) -> bool {
    let is_a_part = |kind| {
        takes_apart(kind)
            || matches!(
                kind,
                SyntaxKind::ARG_LIST | SyntaxKind::PAREN_EXPR | SyntaxKind::RECORD_EXPR_FIELD | SyntaxKind::RECORD_EXPR_FIELD_LIST
            )
    };
    // `a` in `a = b` and in `(a, _) = b`.
    let target = counted(path.ancestors().skip(1)).take_while(|n| is_a_part(n.kind())).last();
    let whole = target.unwrap_or_else(|| path.clone());
    let is_set = whole
        .parent()
        .and_then(ast::BinExpr::cast)
        .is_some_and(|b| b.op_kind() == Some(BinaryOp::Assignment { op: None }) && b.lhs().is_some_and(|l| *l.syntax() == whole));
    let is_apart = |n: SyntaxNode| n.kind() == SyntaxKind::REF_EXPR || is_evaluated_later(&n) || ast::Item::can_cast(n.kind());
    !is_set && !counted(path.ancestors()).take_while(|n| n != around).any(is_apart)
}

/// Where the binding is that `name` means at `node`: by the kind of what has it, and its place. `None` where it is no variable of the function.
fn binding_of(node: &SyntaxNode, name: &str, names: &Names) -> Option<(SyntaxKind, TextSize)> {
    use SyntaxKind as K;
    let binds =
        |n: &SyntaxNode| counted(n.descendants()).filter_map(ast::IdentPat::cast).any(|i| i.name().is_some_and(|n| bare(n.text()) == name));
    let at = node.text_range().start();
    // The last `let` in the condition `of` that binds it before `node`.
    let in_a_condition = |of: &SyntaxNode| {
        let lets = counted(of.descendants()).filter_map(ast::LetExpr::cast).filter(|l| l.syntax().text_range().end() <= at);
        lets.filter(|l| l.pat().is_some_and(|p| binds(p.syntax()))).last().map(|l| l.syntax().text_range().start())
    };
    let mut child = node.clone();
    for scope in counted(node.ancestors().skip(1)) {
        let kind = scope.kind();
        let start = scope.text_range().start();
        let found = match kind {
            K::STMT_LIST => names.last_let(name, start, child.text_range().start()),
            K::CLOSURE_EXPR | K::FN => {
                let list = scope.children().find(|c| c.kind() == K::PARAM_LIST).filter(|l| *l != child);
                let has_self = |l: &SyntaxNode| name == "self" && l.children().any(|c| c.kind() == K::SELF_PARAM);
                list.filter(|l| has_self(l) || binds(l)).map(|_| start)
            }
            K::MATCH_ARM => {
                let arm = ast::MatchArm::cast(scope.clone())?;
                let of_pattern = || arm.pat().filter(|p| *p.syntax() != child && binds(p.syntax())).map(|_| start);
                arm.guard().and_then(|g| in_a_condition(g.syntax())).or_else(of_pattern)
            }
            K::FOR_EXPR => {
                let pattern = ast::ForExpr::cast(scope.clone())?.pat().filter(|_| child.kind() == K::BLOCK_EXPR);
                pattern.filter(|p| binds(p.syntax())).map(|_| start)
            }
            K::IF_EXPR | K::WHILE_EXPR => {
                let is_in_else = ast::IfExpr::cast(scope.clone()).and_then(|i| i.else_branch()).is_some_and(|e| match e {
                    ast::ElseBranch::Block(b) => *b.syntax() == child,
                    ast::ElseBranch::IfExpr(i) => *i.syntax() == child,
                });
                let condition = scope.children().find(|c| ast::Expr::can_cast(c.kind())).filter(|_| !is_in_else);
                condition.and_then(|c| in_a_condition(&c))
            }
            kind if ast::Item::can_cast(kind) => return None,
            _ => None,
        };
        if let Some(place) = found {
            return Some((kind, place));
        }
        if kind == K::FN {
            return None;
        }
        child = scope;
    }
    None
}

/// What the lint gets wrong ([`Lint::gap`]).
pub(crate) const GAP: &str = "a read or an assignment in the arguments of a macro is missed, such as those in `vec![a, { a = 1; 1 }]`, and so is one of a variable that a macro binds, one that a macro \
     writes, and code under a `cfg` that nagz can't tell to be on here";

#[cfg(test)]
mod tests {
    use super::super::tests::{found, places};
    use crate::Lint;
    use crate::work::steps;
    use crate::{Config, Level, lint_source};

    const LINT: Lint = Lint::MixedReadWriteInExpression;

    // The answers in these tests are clippy 1.100.1's (2026-12-31).

    /// The columns of the findings in the value `text` of a `let` in a function that has an `x`.
    fn columns(text: &str) -> Vec<u32> {
        places(LINT, &format!("fn f(c: bool) {{ let mut x = 0; let _ =\n{text}\n}}\n")).into_iter().map(|(_, column)| column).collect()
    }

    #[test]
    fn a_read_beside_an_assignment_is_found() {
        for (text, want) in [
            ("{ x = 1; 1 } + x;", vec![16]),
            ("x + { x = 1; 1 };", vec![1]),
            ("x + { x += 1; 1 };", vec![1]),
            ("(x) + ({ x = 1; 1 });", vec![1]),
            ("(x == 1) | { x = 1; c };", vec![2]),
            ("g(x, { x = 1; 1 });", vec![3]),
            ("x.max({ x = 1; 1 });", vec![1]),
            ("(x, { x = 1; 1 });", vec![2]),
            ("[x, { x = 1; 1 }];", vec![2]),
            ("S { a: x, b: { x = 1; 1 } };", vec![8]),
            ("x..{ x = 1; 1 };", vec![1]),
            ("v[x] = { x = 1; 1 };", vec![3]),
            ("x += { x = 1; 1 };", vec![1]),
            ("{ x = 1; 1 } + { x += 2; 2 };", vec![18]),
            ("{ x = 1; 1 } + { let b = x; b };", vec![26]),
            ("{ x = 1; 1 } + match a { Some(x) => x, None => x };", vec![48]),
            ("{ if c { x = 1; } 1 } + x;", vec![25]),
            ("g(&{ x = 1; x }, x);", vec![18]),
            ("{ (x, _) = (1, 2); 1 } + x;", vec![26]),
        ] {
            assert_eq!(columns(text), want, "{text}");
        }
    }

    #[test]
    fn what_has_an_order_or_no_read_is_left_alone() {
        for text in [
            "x = x + 1;",
            "x = 2 + { x = 1; 1 };",
            "(x == 1) && { x = 1; c };",
            "{ x = 1; x };",
            "1 + { x = 1; x };",
            "g(&x, { x = 1; 1 });",
            "{ x = 1; 1 } + *&x;",
            "{ x = 1; 1 } + (|| x)();",
            "(|| x = 1, x);",
            "(async { x = 1 }, x);",
            "{ x = 1; 1 } + { x = 2; 2 };",
            "{ x = 1; 1 } + { let x = 3; x };",
            "{ let mut x = 1; x = 2; 1 } + x;",
            "{ x = 1; 1 } + if let Some(x) = a { x } else { 1 };",
            "{ x = 1; 1 } + { (x, _) = (1, 2); 1 };",
            "if { x = 1; c } { x } else { 1 };",
            "{ for i in 0..x { x = 1; } };",
            "{ y = 1; 1 } + y;",
            "{ x.a = 1; 1 } + x.a;",
        ] {
            assert_eq!(columns(text), Vec::<u32>::new(), "{text}");
        }
        assert_eq!(places(LINT, "static mut X: u8 = 1;\nfn f() { unsafe { X + { X = 1; 1 } } }\n"), []);
    }

    #[test]
    fn what_a_let_takes_apart_is_beside_its_else() {
        let of = |value: &str| {
            places(LINT, &format!("fn f(mut x: X) {{ loop {{\nlet Some(a) = {value} else {{ x = b; continue; }};\n}} }}")).len()
        };
        assert_eq!((of("x.next()"), of("g(1, x)"), of("(x.next())")), (1, 1, 1));
        assert_eq!((of("x"), of("g(&x)"), of("y.next()"), of("*x")), (0, 0, 0, 0));
    }

    #[test]
    fn a_parameter_is_a_variable() {
        assert_eq!(places(LINT, "fn f(mut x: u8) -> u8 { x + { x = 1; 1 } }"), [(1, 25)]);
        assert_eq!(places(LINT, "fn f() { |mut x: u8| x + { x = 1; 1 }; }"), [(1, 22)]);
        let text = "impl T { fn f(mut self) -> u8 { self.a + { self = b; 1 } } }";
        assert_eq!(found(LINT, text), [(1, 33, "unsequenced read of `self`".to_string())]);
    }

    #[test]
    fn the_steps_grow_with_the_size() {
        type Input = fn(usize) -> String;
        let mut config = Config::default();
        config.set(LINT, Level::Warn);
        let inputs: [(&str, Input); 3] = [
            ("assignments", |n| format!("fn f() {{ let mut x = 0;\n{}}}\n", "    x = x + 1;\n".repeat(n))),
            ("expressions", |n| format!("fn f() {{ let mut x = 0;\n{}}}\n", "    g(x, { x = 1; 1 });\n".repeat(n))),
            ("variables", |n| format!("fn f() {{\n{}}}\n", "    let mut x = 0; g(x, { x = 1; 1 });\n".repeat(n))),
        ];
        for (name, input) in inputs {
            let [small, large] = [100, 400].map(|n| {
                let text = input(n);
                steps(|| drop(lint_source(&text, &config)))
            });
            assert!(small > 0 && large < small * 6, "{name}: {small} steps, then {large}");
        }
    }
}
