//! Lints on what a few constructs say that isn't needed or isn't meant: an empty `impl Drop`, the brackets of a struct or a variant with no fields,
//! `2 ^ 16`, a cast to `*const _`, an error that `map_err` drops, a string's characters compared one by one, an assertion with no
//! message, and where a test is and how it is named: [`LINTS`]. All are of clippy's `restriction` group.
//!
//! Ported from their files in clippy (rust-clippy at `rust-1.100.0`), where each is a late pass. What is written decides them, but for
//! `map_err_ignore`, which asks for a `Result`: [`map_err`] says what it goes by. They are off unless something turns them on, so they first
//! ask whether anything does ([`Demand`]), as those of [`super::restrictions`] do.

use super::arguments::{self, OwnMacros};
use super::bindings::names_a_constant;
use super::literals::{decimal, integer};
use super::options::facts::facts;
use super::options::ty::{Cx, Ty};
use super::restrictions::is_built;
use super::scan::{Demand, wanted};
use super::scope::{renames_one_of, resolve};
use super::std_items::{Std, which};
use super::usages::late_start;
use super::{Place, Sink, bare};
use crate::source::{cfg_attr, head_start, is_test, own_attrs, predicate};
use crate::work::counted;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, HasArgList, HasGenericArgs, HasGenericParams, HasName, HasVisibility};
use ra_ap_syntax::{NodeOrToken, SyntaxKind, SyntaxNode, SyntaxToken};

/// The lints of this module, but for [`Lint::MissingAssertMessage`], which [`assertion`] finds and no family does.
pub(super) const LINTS: &[Lint] = &[
    Lint::AsPointerUnderscore,
    Lint::EmptyDrop,
    Lint::EmptyEnumVariantsWithBrackets,
    Lint::EmptyStructsWithBrackets,
    Lint::MapErrIgnore,
    Lint::RedundantTestPrefix,
    Lint::StringLitCharsAny,
    Lint::SuspiciousXorUsedAsPow,
    Lint::TestsOutsideTestModule,
];

const ANY: Demand = Demand::of(LINTS);
const ON_CALLS: Demand = Demand::of(&[Lint::MapErrIgnore, Lint::StringLitCharsAny]);
const ON_TESTS: Demand = Demand::of(&[Lint::RedundantTestPrefix, Lint::TestsOutsideTestModule]);

/// The kinds of node that [`check`] is for.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    use SyntaxKind as K;
    matches!(kind, K::BIN_EXPR | K::CAST_EXPR | K::ENUM | K::FN | K::IMPL | K::METHOD_CALL_EXPR | K::STRUCT)
}

/// Run the lints of this module on `node`.
pub(super) fn check(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    use SyntaxKind as K;
    if !ANY.is_there() {
        return;
    }
    let sink: &mut Sink<'_> = &mut |lint, at: &SyntaxNode, start, message| {
        if is_checked(at, config, outside) {
            sink(lint, at, start, message);
        }
    };
    match node.kind() {
        K::BIN_EXPR if wanted(Lint::SuspiciousXorUsedAsPow) => power(node, sink),
        K::CAST_EXPR if wanted(Lint::AsPointerUnderscore) => pointer(node, sink),
        K::ENUM if wanted(Lint::EmptyEnumVariantsWithBrackets) => variants(node, outside, sink),
        K::FN if ON_TESTS.is_there() => test(node, sink),
        K::IMPL if wanted(Lint::EmptyDrop) => drop_of_nothing(node, sink),
        K::METHOD_CALL_EXPR if ON_CALLS.is_there() => call(node, config, outside, sink),
        K::STRUCT if wanted(Lint::EmptyStructsWithBrackets) => brackets(node, sink),
        _ => {}
    }
}

/// Is code that `node` is in checked: what a build has, and with `--check-cfg-off` what the run here is known to leave out? What nagz can't
/// tell of isn't.
pub(super) fn is_checked(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>) -> bool {
    if is_built(node, config, outside) {
        return true;
    }
    if config.only_built {
        return false;
    }
    let around = std::iter::once(node).chain(std::iter::successors(outside, |p| p.outside).map(|p| p.call));
    let attributes: Vec<String> = around.flat_map(SyntaxNode::ancestors).flat_map(|a| own_attrs(&a)).collect();
    [false, true].iter().all(|&test| {
        let is_off = |p: &str| crate::cfg::surely_here(p, test, &config.features, config.build_target.as_deref()) == Some(false);
        attributes.iter().filter_map(|a| predicate(a)).any(is_off)
    })
}

/// Can the token have one of these lints find something in the arguments of a macro of std's? `solid` is the kind of the token
/// before it that is no space. A function there, such as a `drop`, is looked at for other lints too.
pub(super) fn may_matter(kind: SyntaxKind, text: &str, solid: SyntaxKind) -> bool {
    use SyntaxKind as K;
    match kind {
        K::CARET => wanted(Lint::SuspiciousXorUsedAsPow),
        K::IDENT => match text {
            "map_err" => wanted(Lint::MapErrIgnore),
            "chars" => wanted(Lint::StringLitCharsAny),
            _ => values_compared(text).is_some() && wanted(Lint::MissingAssertMessage),
        },
        K::ENUM_KW => wanted(Lint::EmptyEnumVariantsWithBrackets),
        K::STRUCT_KW => wanted(Lint::EmptyStructsWithBrackets),
        // `*const _`, and `*const (_)`.
        K::L_PAREN | K::UNDERSCORE => matches!(solid, K::CONST_KW | K::MUT_KW) && wanted(Lint::AsPointerUnderscore),
        _ => false,
    }
}

/// Is one of the lints that [`may_matter`] is for on?
pub(super) fn is_on() -> bool {
    const IN_ARGUMENTS: Demand = Demand::of(&[
        Lint::AsPointerUnderscore,
        Lint::EmptyEnumVariantsWithBrackets,
        Lint::EmptyStructsWithBrackets,
        Lint::MapErrIgnore,
        Lint::MissingAssertMessage,
        Lint::StringLitCharsAny,
        Lint::SuspiciousXorUsedAsPow,
    ]);
    IN_ARGUMENTS.is_there()
}

/// How many values the assertion macro `name` of std's looks at: any argument after them is its message.
fn values_compared(name: &str) -> Option<usize> {
    match name.strip_prefix("debug_").unwrap_or(name) {
        "assert" => Some(1),
        "assert_eq" | "assert_ne" => Some(2),
        _ => None,
    }
}

/// `assert!(a)`: is `call`, of the macro `name` with the arguments `tree`, an assertion of std's that has no message? One in a test is asked
/// for by the levels of its finding.
pub(super) fn assertion(
    call: &SyntaxNode,
    name: &SyntaxToken,
    tree: &SyntaxNode,
    config: &Config,
    own: &OwnMacros<'_>,
    outside: Option<&Place<'_>>,
) -> bool {
    let name = bare(name.text());
    let Some(values) = values_compared(name).filter(|_| wanted(Lint::MissingAssertMessage)) else { return false };
    arguments::count(tree, own.year) == Some(values)
        && ast::MacroCall::cast(call.clone()).is_some_and(|c| arguments::is_std(&c, own))
        && !own.is_like_std(name, outside.map_or(call, |p| p.outermost()))
        && !arguments::is_whole(call, outside)
        && is_checked(call, config, outside)
}

/// What `assertion` says.
pub(super) const NO_MESSAGE: &str = "assert without any message";

/// The expression in any parentheses.
fn bared(mut e: ast::Expr) -> Option<ast::Expr> {
    while let ast::Expr::ParenExpr(p) = &e {
        e = p.expr()?;
    }
    Some(e)
}

/// `2 ^ 16`. A mask is rather written in another radix than ten, which the number on the right then is.
fn power(node: &SyntaxNode, sink: &mut Sink<'_>) {
    let Some(e) = ast::BinExpr::cast(node.clone()) else { return };
    if e.op_kind() != Some(ast::BinaryOp::ArithOp(ast::ArithOp::BitXor)) {
        return;
    }
    let number = |side: Option<ast::Expr>| match side.and_then(bared) {
        Some(ast::Expr::Literal(l)) => Some(l.token()),
        _ => None,
    };
    let (Some(left), Some(right)) = (number(e.lhs()), number(e.rhs())) else { return };
    if integer(left.text()) && decimal(right.text()).is_some() {
        sink(Lint::SuspiciousXorUsedAsPow, node, late_start(node), "`^` is not the exponentiation operator".into());
    }
}

/// The type in any parentheses.
fn bared_type(mut ty: ast::Type) -> Option<ast::Type> {
    while let ast::Type::ParenType(p) = &ty {
        ty = p.ty()?;
    }
    Some(ty)
}

/// `a as *const _`, reported at the type.
fn pointer(node: &SyntaxNode, sink: &mut Sink<'_>) {
    let ty = ast::CastExpr::cast(node.clone()).and_then(|c| c.ty()).and_then(bared_type);
    let Some(ast::Type::PtrType(ty)) = ty else { return };
    if matches!(ty.ty().and_then(bared_type), Some(ast::Type::InferType(_))) {
        sink(Lint::AsPointerUnderscore, node, head_start(ty.syntax()), "using inferred pointer cast".into());
    }
}

/// Does the attribute make a test of the function that it is on: `#[test]`, one such as `#[tokio::test]` that writes it, or a `cfg_attr` that gives one?
fn makes_a_test(attribute: &str) -> bool {
    is_test(attribute) || cfg_attr(attribute).is_some_and(|(_, given)| given.into_iter().any(makes_a_test))
}

/// `#[test] fn test_a()`, and a test that no `#[cfg(test)]` is around, with each function in it. Whether one is, the levels of the
/// finding say: it may be on the `mod` that loads the file.
fn test(node: &SyntaxNode, sink: &mut Sink<'_>) {
    let Some(function) = ast::Fn::cast(node.clone()) else { return };
    let own = own_attrs(node).find(|a| makes_a_test(a));
    if own.is_some()
        && let Some(name) = function.name().filter(|n| bare(n.text()).starts_with("test_"))
    {
        let message = "redundant `test_` prefix in test function name";
        sink(Lint::RedundantTestPrefix, node, name.syntax().text_range().start(), message.into());
    }
    if !wanted(Lint::TestsOutsideTestModule)
        || function.body().is_none()
        || (own.is_none()
            && !node.ancestors().skip(1).filter(|n| n.kind() == SyntaxKind::FN).any(|n| own_attrs(&n).any(|a| makes_a_test(&a))))
    {
        return;
    }
    // An attribute of a runtime's takes the `async` away, which the function starts at when it has no `pub`.
    let start = match function.fn_token() {
        Some(token) if function.async_token().is_some() && function.visibility().is_none() && own.is_some_and(|a| a.contains("::")) => {
            token.text_range().start()
        }
        _ => head_start(node),
    };
    let message = "this function marked with `#[test]` is outside a `#[cfg(test)]` module";
    sink(Lint::TestsOutsideTestModule, node, start, message.into());
}

/// `impl Drop for S { fn drop(&mut self) {} }`.
fn drop_of_nothing(node: &SyntaxNode, sink: &mut Sink<'_>) {
    let Some(imp) = ast::Impl::cast(node.clone()) else { return };
    let Some(ast::Type::PathType(of)) = imp.trait_() else { return };
    let Some(path) = of.path() else { return };
    let Some(name) = path.segment().and_then(|s| s.name_ref()) else { return };
    if name.text() != "Drop" && !renames_one_of(node, name.text(), &["Drop"]) {
        return;
    }
    let mut items = imp.assoc_item_list().into_iter().flat_map(|l| l.assoc_items());
    let (Some(ast::AssocItem::Fn(function)), None) = (items.next(), items.next()) else { return };
    if function.body().is_some_and(does_nothing) && which(&resolve(&path)) == Some(Std::Drop) {
        sink(Lint::EmptyDrop, node, head_start(node), "empty drop implementation".into());
    }
}

/// Is `block` empty, or is there only an empty block in it, however deep? One that is `unsafe` may be the innermost.
fn does_nothing(mut block: ast::BlockExpr) -> bool {
    loop {
        let Some(list) = block.stmt_list() else { return false };
        if list.statements().any(|s| s.syntax().first_token().is_some_and(|t| t.kind() != SyntaxKind::SEMICOLON)) {
            return false;
        }
        let Some(tail) = list.tail_expr() else { return true };
        if matches!(block.modifier(), Some(ast::BlockModifier::Unsafe(_))) {
            return false;
        }
        match bared(tail) {
            Some(ast::Expr::BlockExpr(inner)) if is_plain(&inner, true) => block = inner,
            _ => return false,
        }
    }
}

/// Is `block` one that only holds what is in it, perhaps with a label, and `unsafe` too where that `may` be?
fn is_plain(block: &ast::BlockExpr, may: bool) -> bool {
    match block.modifier() {
        None | Some(ast::BlockModifier::Label(_)) => true,
        Some(ast::BlockModifier::Unsafe(_)) => may,
        Some(_) => false,
    }
}

/// `struct S {}` and `struct S();`, reported after the name and the generics. A field that a `cfg` takes away is a field.
fn brackets(node: &SyntaxNode, sink: &mut Sink<'_>) {
    let Some(item) = ast::Struct::cast(node.clone()) else { return };
    let is_empty = match item.field_list() {
        Some(ast::FieldList::RecordFieldList(list)) => list.fields().next().is_none(),
        Some(ast::FieldList::TupleFieldList(list)) => list.fields().next().is_none(),
        None => false,
    };
    let Some(name) = item.name().filter(|_| is_empty) else { return };
    let head = item.generic_param_list().map_or_else(|| name.syntax().clone(), |g| g.syntax().clone());
    let message = "found empty brackets on struct declaration";
    sink(Lint::EmptyStructsWithBrackets, node, head.text_range().end(), message.into());
}

/// `enum E { A {}, B() }`, each reported after its name. One that has a comment in its brackets isn't, nor one with a number.
fn variants(node: &SyntaxNode, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    if !may_have_brackets(node) {
        return;
    }
    let Some(list) = ast::Enum::cast(node.clone()).and_then(|e| e.variant_list()) else { return };
    for variant in counted(list.variants()) {
        let Some(fields) = variant.field_list().filter(|_| variant.eq_token().is_none()) else { continue };
        // More than the two brackets.
        if fields.syntax().children_with_tokens().filter(|e| e.kind() != SyntaxKind::WHITESPACE).count() != 2 {
            continue;
        }
        let Some(name) = variant.name() else { continue };
        if matches!(fields, ast::FieldList::TupleFieldList(_)) && !is_only_called(node, bare(name.text()), outside) {
            continue;
        }
        let message = "enum variant has empty brackets";
        sink(Lint::EmptyEnumVariantsWithBrackets, variant.syntax(), name.syntax().text_range().end(), message.into());
    }
}

/// Has a variant of the enum `node` brackets with nothing but a space in them? Off the green tree: hardly any enum has, and this makes no node.
fn may_have_brackets(node: &SyntaxNode) -> bool {
    use SyntaxKind as K;
    let green = node.green();
    let lists = green.children().filter_map(NodeOrToken::into_node).filter(|n| SyntaxKind::from(n.kind().0) == K::VARIANT_LIST);
    let variants = lists.flat_map(|list| list.children().filter_map(NodeOrToken::into_node));
    counted(variants).flat_map(|v| v.children().filter_map(NodeOrToken::into_node)).any(|fields| {
        matches!(SyntaxKind::from(fields.kind().0), K::RECORD_FIELD_LIST | K::TUPLE_FIELD_LIST)
            && fields.children().filter(|c| SyntaxKind::from(c.kind().0) != K::WHITESPACE).count() == 2
    })
}

/// Is the variant `name` of the enum `node`, a function without parameters, never taken as a function? Only an enum that no other file can name is
/// known to have no such use.
fn is_only_called(node: &SyntaxNode, name: &str, outside: Option<&Place<'_>>) -> bool {
    let is_in_a_body = node.ancestors().skip(1).any(|n| n.kind() == SyntaxKind::STMT_LIST);
    if outside.is_some() {
        return false;
    }
    if !is_in_a_body {
        let facts = facts(node, None);
        let loads = |item: &SyntaxNode| ast::Module::cast(item.clone()).is_some_and(|m| m.item_list().is_none());
        if ast::Enum::cast(node.clone()).is_none_or(|e| e.visibility().is_some()) || counted(facts.defs.values().flatten()).any(loads) {
            return false;
        }
    }
    // The name is before a bracket wherever it is, if it isn't taken as a function: also in the arguments of a macro.
    let Some(file) = node.ancestors().last() else { return false };
    let mut is_named = false;
    !super::any_token(&file, |kind, text| {
        let kind = SyntaxKind::from(kind);
        if kind.is_trivia() {
            return false;
        }
        let is_taken = is_named && !matches!(kind, SyntaxKind::L_PAREN | SyntaxKind::L_CURLY);
        is_named = kind == SyntaxKind::IDENT && bare(text) == name;
        is_taken
    })
}

fn call(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    let Some(call) = ast::MethodCallExpr::cast(node.clone()) else { return };
    let Some(name) = call.name_ref() else { return };
    match bare(name.text()) {
        "any" if wanted(Lint::StringLitCharsAny) => any_of_a_literal(&call, config, outside, sink),
        "map_err" if wanted(Lint::MapErrIgnore) => map_err(&call, outside, sink),
        _ => {}
    }
}

/// The closure that is the one argument of `call`, and its one parameter's pattern.
fn closure(call: &ast::MethodCallExpr) -> Option<(ast::ClosureExpr, ast::Pat)> {
    let mut args = call.arg_list()?.args();
    let (Some(arg), None) = (args.next(), args.next()) else { return None };
    let ast::Expr::ClosureExpr(closure) = bared(arg)? else { return None };
    let mut params = closure.param_list()?.params();
    let (Some(param), None) = (params.next(), params.next()) else { return None };
    let mut pattern = param.pat()?;
    while let ast::Pat::ParenPat(p) = &pattern {
        pattern = p.pat()?;
    }
    (closure.async_token().is_none()).then_some((closure, pattern))
}

/// `r.map_err(|_| a)`, reported at the closure.
///
/// Only a `Result`'s is meant. Where the type of `r` isn't known, it is taken for one, but for what other types with a `map_err` show: a future or
/// a stream of the crate `futures`, which is awaited, and a `Poll`, which a method named `poll..` gives.
fn map_err(call: &ast::MethodCallExpr, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    let Some((closure, ast::Pat::WildcardPat(_))) = closure(call) else { return };
    let Some(receiver) = call.receiver().and_then(bared).filter(|_| closure.move_token().is_none()) else { return };
    let node = call.syntax();
    let is_poll = |e: &ast::Expr| matches!(e, ast::Expr::MethodCallExpr(m) if m.name_ref().is_some_and(|n| n.text().starts_with("poll")));
    // clippy leaves a receiver alone that a macro wrote, such as `write!(a, "b")`.
    if matches!(receiver, ast::Expr::MacroExpr(_)) || is_poll(&receiver) || is_awaited(node) {
        return;
    }
    let cx = Cx::new(node, outside);
    let is_result = match cx.expr(&receiver).peeled() {
        Ty::Result(_) | Ty::Sure(_) => true,
        // A method of this name in the file may be the one.
        Ty::Unknown => receiver.syntax().text() != "self" && !cx.facts.defs.contains_key("map_err"),
        _ => false,
    };
    if is_result {
        let message = "`map_err(|_|...` wildcard pattern discards the original error";
        sink(Lint::MapErrIgnore, node, head_start(closure.syntax()), message.into());
    }
}

/// Is `node`, with the parentheses around it, awaited?
fn is_awaited(node: &SyntaxNode) -> bool {
    node.ancestors().skip(1).find(|n| n.kind() != SyntaxKind::PAREN_EXPR).is_some_and(|n| n.kind() == SyntaxKind::AWAIT_EXPR)
}

/// `"abc".chars().any(|c| c == d)` where `d` is a variable.
fn any_of_a_literal(call: &ast::MethodCallExpr, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    let Some(ast::Expr::MethodCallExpr(chars)) = call.receiver().and_then(bared) else { return };
    if chars.name_ref().is_none_or(|n| n.text() != "chars") {
        return;
    }
    let Some(ast::Expr::Literal(text)) = chars.receiver().and_then(bared) else { return };
    if !matches!(text.kind(), ast::LiteralKind::String(_)) {
        return;
    }
    let Some((closure, ast::Pat::IdentPat(param))) = closure(call) else { return };
    let (Some(param), Some(body)) = (param.name(), closure.body().and_then(value)) else { return };
    let ast::Expr::BinExpr(e) = body else { return };
    if e.op_kind() != Some(ast::BinaryOp::CmpOp(ast::CmpOp::Eq { negated: false })) {
        return;
    }
    let (Some(left), Some(right)) = (e.lhs().and_then(variable), e.rhs().and_then(variable)) else { return };
    let node = call.syntax();
    let other = match (left == bare(param.text()), right == bare(param.text())) {
        (true, false) => right,
        (false, true) => left,
        _ => return,
    };
    // A constant is no variable. One that the file doesn't show is known by how it is written.
    if other.starts_with(char::is_uppercase) || names_a_constant(node, &other) || !super::idioms::msrv_allows(node, outside, config, 42) {
        return;
    }
    let message = "usage of `.chars().any(...)` to check if a char matches any from a string literal";
    sink(Lint::StringLitCharsAny, node, late_start(node), message.into());
}

/// What `e` is, out of blocks with nothing else in them.
fn value(e: ast::Expr) -> Option<ast::Expr> {
    let mut e = bared(e)?;
    while let ast::Expr::BlockExpr(block) = &e {
        let list = block.stmt_list().filter(|_| is_plain(block, false))?;
        if counted(list.statements()).any(|s| s.syntax().first_token().is_some_and(|t| t.kind() != SyntaxKind::SEMICOLON)) {
            return None;
        }
        e = bared(list.tail_expr()?)?;
    }
    Some(e)
}

/// The name that `e` is, `self` too.
fn variable(e: ast::Expr) -> Option<String> {
    let ast::Expr::PathExpr(e) = bared(e)? else { return None };
    let path = e.path()?;
    let segment = path.segment().filter(|s| path.qualifier().is_none() && s.generic_arg_list().is_none())?;
    Some(bare(segment.name_ref()?.text()).to_string())
}

/// What the lints of this module get wrong, which [`Lint::gap`] says.
pub(crate) fn gap(lint: Lint) -> &'static str {
    match lint {
        Lint::EmptyDrop => {
            "an `impl Drop` under a `cfg` in its file that is off or that the target decides, or that a `cfg_attr` gives, one whose `drop` has a \
             statement that a `cfg` takes away, and one whose `Drop` comes by a glob of the crate's own, which are left alone; one that a macro writes or \
             that is in the arguments of a macro that isn't std's"
        }
        Lint::EmptyEnumVariantsWithBrackets => {
            "a variant with `()` of an enum that another file can name, or whose name the file has for something else too, which is left alone; an enum under a `cfg` in its \
             file that is off or that the target decides, or that a `cfg_attr` gives, which is left alone; one that a macro writes or that is in the \
             arguments of a macro that isn't std's"
        }
        Lint::EmptyStructsWithBrackets => {
            "a struct under a `cfg` in its file that is off or that the target decides, or that a `cfg_attr` gives, and one whose every field a \
             `cfg_attr` takes away, which are left alone; one that a macro writes or that is in the arguments of a macro that isn't std's"
        }
        Lint::MapErrIgnore => {
            "a `map_err` of a type that isn't `Result`, such as `Poll` or a stream of the crate `futures`, which is reported where nothing in the file \
             shows the type; code under a `cfg` in its file that is off or that the target decides, or that a `cfg_attr` gives, which is left alone; \
             code that a macro writes or that is in the arguments of a macro that isn't std's"
        }
        Lint::MissingAssertMessage => {
            "an assertion that a macro writes or that is in the arguments of a macro that isn't std's; a macro of another crate that takes std's name by \
             a `#[macro_use]` or a glob, which is reported; std's under another name; code under a `cfg` in its file that is off or that the target \
             decides, or that a `cfg_attr` gives, which is left alone"
        }
        Lint::RedundantTestPrefix | Lint::TestsOutsideTestModule => {
            "a test that a macro writes, or an attribute that isn't named `test` (`#[rstest]`); a `#[test]` in a target that has `harness = false`, \
             which is reported; a function that isn't a test and has the name of one in its module; one under a `cfg` in its file that is off or that the target decides, \
             or that a `cfg_attr` gives, which is left alone"
        }
        Lint::StringLitCharsAny => {
            "a comparison with a constant that is imported and has a name in small letters, which is reported, and with a variable that has one in \
             capitals, which isn't; code under a `cfg` in its file that is off or that the target decides, or that a `cfg_attr` gives, which is left \
             alone; code that a macro writes or that is in the arguments of a macro that isn't std's"
        }
        _ => {
            "code under a `cfg` in its file that is off or that the target decides, or that a `cfg_attr` gives, which is left alone; code that a macro \
             writes, which clippy reports where it is written when the macro is the crate's own, and that in the arguments of a macro that isn't std's"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{found, places};
    use crate::{Config, Level, Lint, lint_source};

    // The places and the answers in these tests are clippy 1.100.1's (2026-12-26).

    const NONE: [u32; 0] = [];

    /// The columns of `lint` in a function's `body`, from the body's start.
    fn columns(lint: Lint, body: &str) -> Vec<u32> {
        places(lint, &format!("fn f() {{\n{body}\n}}")).into_iter().map(|(_, column)| column).collect()
    }

    #[test]
    fn a_power_of_two_numbers_is_found() {
        let columns = |body: &str| columns(Lint::SuspiciousXorUsedAsPow, body);
        for body in ["2 ^ 16;", "2i32 ^ 9;", "0x10 ^ 2;", "2 ^ 01;", "(2) ^ (3);", "(2 ^ 3u8).a();", "1 ^ 2 ^ 3;", "2 ^ /* a */ 3;"] {
            assert_eq!(columns(body), [1], "{body}");
        }
        for body in
            ["2 ^ 0x10;", "2 ^ 0b1;", "2 ^ 0o7;", "2 ^ (0x3);", "-2 ^ 3;", "2 ^ -3;", "2 ^ x;", "x ^ 2;", "y ^= 3;", "2 & 3;", "2 ^ 1f32;"]
        {
            assert_eq!(columns(body), NONE, "{body}");
        }
        assert_eq!(columns("x ^ (2 ^ 3);"), [5]);
        assert_eq!(columns("vec![0; 2 ^ 3]; println!(\"{}\", 2 ^ 3);"), [9, 32]);
    }

    #[test]
    fn an_inferred_pointer_is_found_at_the_type() {
        let columns = |body: &str| columns(Lint::AsPointerUnderscore, body);
        assert_eq!(columns("a as *const _ as *const i8; b as *mut _;"), [6, 34]);
        assert_eq!(columns("a as (*const _);"), [7]);
        assert_eq!(columns("a as *const (_); vec![a as *const _];"), [6, 28]);
        assert_eq!(columns("a as *const [_; 1]; a as _; let b: *const _ = a; a as *const T;"), NONE);
    }

    #[test]
    fn a_drop_that_does_nothing_is_found() {
        let count = |body: &str| places(Lint::EmptyDrop, &format!("impl Drop for S {{ fn drop(&mut self) {body} }}")).len();
        for body in ["{}", "{ {} }", "{ unsafe {} }", "{ ; }", "{ 'a: {} }", "{ /* a */ }", "{ { ; {} } }", "{ #![allow(a)] }", "{ ({}) }"]
        {
            assert_eq!(count(body), 1, "{body}");
        }
        for body in ["{ {}; }", "{ () }", "{ fn f() {} }", "{ unsafe { {} } }", "{ { {} } {} }", "{ const {} }", "{ return; }", "{ f() }"] {
            assert_eq!(count(body), 0, "{body}");
        }
        let empty = "{ fn drop(&mut self) {} }";
        assert_eq!(places(Lint::EmptyDrop, &format!("#[a]\nimpl<T> std::ops::Drop for S<T> {empty}")), [(2, 1)]);
        assert_eq!(places(Lint::EmptyDrop, &format!("use std::ops::Drop as D;\nimpl D for S {empty}")), [(2, 1)]);
        assert_eq!(places(Lint::EmptyDrop, &format!("trait Drop {{}}\nimpl Drop for S {empty}")), []);
        assert_eq!(places(Lint::EmptyDrop, &format!("impl Other for S {empty}\nimpl S {empty}")), []);
    }

    #[test]
    fn the_brackets_of_a_struct_are_found_after_its_generics() {
        let text = "struct A();\npub struct B {}\nstruct C<const N: usize> where [u8; N]: Sized {}\nstruct D { /* a */ }\nstruct E\n    {}";
        assert_eq!(places(Lint::EmptyStructsWithBrackets, text), [(1, 9), (2, 13), (3, 25), (4, 9), (5, 9)]);
        let text = "struct A;\nstruct B { a: u8 }\nstruct C(#[cfg(any())] u8);\nenum D { E {}, F() }\nstruct G { #[cfg(any())] a: u8 }";
        assert_eq!(places(Lint::EmptyStructsWithBrackets, text), []);
    }

    #[test]
    fn the_brackets_of_a_variant_are_found_after_its_name() {
        let found = |text: &str| places(Lint::EmptyEnumVariantsWithBrackets, text);
        assert_eq!(found("pub enum E {\n    A {},\n    #[a] B { },\n    C,\n    D(u8),\n}"), [(2, 6), (3, 11)]);
        assert_eq!(found("pub enum E { A { /* a */ }, B { #[cfg(any())] a: u8 }, C {} = 1 }"), []);
        assert_eq!(found("enum E { A(), B( ) }\nfn f() { E::A(); matches!(a, E::B()); }"), [(1, 11), (1, 16)]);
        // A function: one that something takes, or that another file may.
        for text in [
            "enum E { A() }\nfn f() { a.map(E::A); }",
            "enum E { A() }\nfn f() { println!(\"{:?}\", E::A); }",
            "pub enum E { A() }",
            "pub(crate) enum E { A() }",
            "enum E { A() }\nmod a;",
        ] {
            assert_eq!(found(text), [], "{text}");
        }
        assert_eq!(found("mod a;\nfn f() { enum E { A() } }"), [(2, 20)]);
    }

    #[test]
    fn an_error_that_is_dropped_is_found_at_the_closure() {
        let columns = |body: &str| columns(Lint::MapErrIgnore, body);
        for body in
            ["r.map_err(|_| 1);", "r.map_err(|_: u8| 1);", "r.map_err(|(_)| 1);", "(r).map_err(|_| 1);", "r?.map_err(|_| -> u8 { 1 });"]
        {
            assert_eq!(columns(body), [body.find('|').and_then(|at| u32::try_from(at + 1).ok()).unwrap_or(0)], "{body}");
        }
        assert_eq!(columns("r.map_err((|_| 1)); r.map_err(#[inline] |_| 1);"), [12, 41]);
        assert_eq!(columns("a.await.map_err(|_| 1); println!(\"{:?}\", r.map_err(|_| 1));"), [17, 52]);
        for body in [
            "r.map_err(move |_| 1);",
            "r.map_err(|_a| 1);",
            "r.map_err({ |_| 1 });",
            "r.map_err(async |_| 1);",
            "Result::map_err(r, |_| 1);",
            "r.map(|_| 1);",
            // What a macro wrote.
            "write!(w, \"a\").map_err(|_| 1);",
            "(dbg!(r)).map_err(|_| 1);",
            // No `Result`.
            "a.map_err(|_| 1).await;",
            "a.poll_ready(cx).map_err(|_| 1);",
            "Some(1).map_err(|_| 1);",
        ] {
            assert_eq!(columns(body), NONE, "{body}");
        }
        assert_eq!(places(Lint::MapErrIgnore, "impl S { fn map_err(self) {} }\nfn f() { s().map_err(|_| 1); }"), []);
    }

    #[test]
    fn a_character_of_a_literal_is_compared_with_a_variable() {
        let columns = |body: &str| columns(Lint::StringLitCharsAny, body);
        for closure in [
            "|x| x == c",
            "|x| c == x",
            "move |mut x: char| x == c",
            "|x| { ; { (x) == (c) } }",
            "(|x| x == c)",
            "|x @ _| x == c",
            "|(x)| 'a: { x == self }",
        ] {
            assert_eq!(columns(&format!("!\"abc\".chars().any({closure});")), [2], "{closure}");
        }
        for closure in [
            "|x| x != c",
            "|x| x == 'a'",
            "|x| x == C",
            "|x| x == x",
            "|x| y == c",
            "|x| x == *c",
            "|x| unsafe { x == c }",
            "{ |x| x == c }",
            "|x| x == a::c",
        ] {
            assert_eq!(columns(&format!("\"abc\".chars().any({closure});")), NONE, "{closure}");
        }
        assert_eq!(columns("(\"abc\").chars().any(|x| x == c); (r\"a\".chars()).any(|x| x == c);"), [1, 34]);
        assert_eq!(columns("s.chars().any(|x| x == c); \"a\".chars().rev().any(|x| x == c); \"a\".chars().all(|x| x == c);"), NONE);
        assert_eq!(columns("const c: char = 'a'; \"a\".chars().any(|x| x == c);"), NONE);
        assert_eq!(columns("assert!(\"a\".chars().any(|x| x == c), \"b\");"), [9]);
    }

    #[test]
    fn an_assertion_without_a_message_is_found() {
        let columns = |body: &str| columns(Lint::MissingAssertMessage, body);
        for body in [
            "assert!(a);",
            "assert!(a,);",
            "assert_eq!(a, b);",
            "assert_ne!(a, b,);",
            "assert_eq!(a, (b, c));",
            "debug_assert![a];",
            "debug_assert_eq!(a, 1);",
            "std::assert! { a }",
            "assert!(a.all(|(b, c)| b == c));",
            "assert!(a.fold(true, |b, c| b && c));",
            "assert!(A::<u8, u8>::new());",
        ] {
            assert_eq!(columns(body), [1], "{body}");
        }
        for body in [
            "assert!(a, \"b\");",
            "assert!(a, \"\");",
            "assert_eq!(a, b, \"{}\", c);",
            "other::assert!(a);",
            "assert_matches!(a, b);",
            "assert!();",
        ] {
            assert_eq!(columns(body), NONE, "{body}");
        }
        assert_eq!(columns("assert!({ assert!(a); b }); vec![{ assert!(a); 1 }]; #[allow(b)] assert!(a);"), [1, 11, 36, 66]);
        // One that is all of an argument is no node of its own to clippy.
        assert_eq!(columns("vec![assert!(a)]; dbg!(assert!(a)); println!(\"{:?}\", assert!(a)); matches!(assert!(a), ());"), NONE);
        assert_eq!(columns("vec![(assert!(a), 1)]; vec![[assert!(a)]]; Some(assert!(a));"), [7, 30, 49]);
        assert_eq!(found(Lint::MissingAssertMessage, "const A: () = assert!(B);"), [(1, 15, "assert without any message".to_string())]);
    }

    #[test]
    fn an_assertion_in_a_test_or_of_another_crate_needs_no_message() {
        let lines = |text: &str| places(Lint::MissingAssertMessage, text).into_iter().map(|(line, _)| line).collect::<Vec<_>>();
        assert_eq!(lines("#[test]\nfn a() { assert!(b); fn c() { assert!(b) } }\n#[cfg(test)]\nmod m { fn a() { assert!(b) } }"), NONE);
        assert_eq!(lines("#[cfg(all(test, unix))]\nmod m {}\nfn a() { assert!(b) }"), [3]);
        assert_eq!(lines("macro_rules! assert { () => {} }\nfn a() { assert!(b) }"), NONE);
        // The crate's own code has std's, where a module beside it has another's.
        let text = "fn a() { assert_eq!(b, c) }\nmod m { use pretty_assertions::assert_eq;\nfn a() { assert_eq!(b, c); assert!(b); vec![{ assert_eq!(b, c); 1 }]; } }";
        assert_eq!(places(Lint::MissingAssertMessage, text), [(1, 10), (3, 28)]);
        assert_eq!(lines("use pretty_assertions::{assert_eq, assert_ne};\nfn a() { assert_eq!(b, c); assert_ne!(b, c); }"), NONE);
        assert_eq!(lines("use pretty_assertions::*;\nfn a() { assert_ne!(b, c);\nassert!(b); }"), [3]);
    }

    #[test]
    fn a_test_is_named_without_the_prefix() {
        let columns = |text: &str| places(Lint::RedundantTestPrefix, text).into_iter().map(|(_, column)| column).collect::<Vec<_>>();
        assert_eq!(columns("#[test] fn test_a() {}"), [12]);
        assert_eq!(columns("#[tokio::test] async fn r#test_() {}"), [25]);
        assert_eq!(columns("#[cfg(test)] mod m { #[test] #[should_panic] pub fn test_1() {} }"), [53]);
        assert_eq!(columns("#[cfg_attr(test, test)] fn test_a() {}"), [28]);
        assert_eq!(columns("fn test_a() {} #[test] fn testing() {} #[test] fn a_test_b() {} #[cfg(test)] fn test_c() {}"), NONE);
    }

    #[test]
    fn a_test_belongs_in_a_test_module() {
        let columns = |text: &str| places(Lint::TestsOutsideTestModule, text).into_iter().map(|(_, column)| column).collect::<Vec<_>>();
        assert_eq!(columns("#[test] fn a() {} fn b() {}"), [9]);
        assert_eq!(columns("#[test] pub fn a() { fn b() {} impl S { fn c() {} } trait T { fn d(); } || 1; }"), [9, 22, 41]);
        assert_eq!(columns("mod m { #[test] fn a() {} }"), [17]);
        assert_eq!(columns("#[cfg(all(test, not(any())))] mod m { #[test] fn a() {} }"), [47]);
        // The runtime's macro takes the `async` away.
        assert_eq!(columns("#[tokio::test] async fn a() {}"), [22]);
        assert_eq!(columns("#[tokio::test] pub async fn a() {}"), [16]);
        for text in
            ["#[cfg(test)] mod m { mod n { #[test] fn a() {} } }", "#[cfg(test)] #[test] fn a() {}", "#![cfg(test)]\n#[test] fn a() {}"]
        {
            assert_eq!(columns(text), NONE, "{text}");
        }
    }

    /// Nothing turns them on: an attribute in the file does, and so does one for their group.
    #[test]
    fn a_group_in_the_file_turns_them_on() {
        let lines = |attribute: &str, lint: Lint| {
            let text = format!("{attribute}\nfn f() {{ assert!(2 ^ 3 == a); }}\n");
            lint_source(&text, &Config::default()).iter().filter(|f| f.lint == lint).map(|f| f.line).collect::<Vec<_>>()
        };
        for lint in [Lint::MissingAssertMessage, Lint::SuspiciousXorUsedAsPow] {
            assert_eq!(lint.default_level(), Level::Allow);
            assert_eq!(lines("", lint), Vec::<u32>::new());
            assert_eq!(lines("#![warn(clippy::restriction)]", lint), [2]);
            assert_eq!(lines(&format!("#![warn({})]", lint.name()), lint), [2]);
        }
    }
}
