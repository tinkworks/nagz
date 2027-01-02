//! Lints that forbid the use of something, wherever it is written, and four on how a block, a bound or a number is: [`LINTS`]. All but
//! `unused_rounding`, which is in clippy's `nursery`, are of its `restriction` group.
//!
//! Ported from their files in clippy (rust-clippy at `rust-1.100.0`). Some are late passes there, but ask for no type: what is
//! written decides each. They look at what every file has and are off unless something turns them on, so they first ask
//! whether anything does ([`Demand`]), as those of [`super::restrictions`] do.

use super::attributes::meta::{Attr, Meta};
use super::impls::{built_in, has_a_macro, is_no_macro};
use super::items::{is_no_item, visibility};
use super::literals::{decimal, float, is_expression};
use super::restrictions::{Whole, gives_a_cfg, has_attributes, is_built};
use super::scan::{Demand, has_ident, wanted};
use super::{OneBuild, Place, Sink};
use crate::source::{cfg_attr, head_start, may_have, own_attr_nodes, own_attrs, predicate};
use crate::work::counted;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, HasArgList, HasGenericParams, HasTypeBounds};
use ra_ap_syntax::{Direction, SyntaxKind, SyntaxNode, SyntaxToken, TextSize};

/// The lints of this module.
pub(super) const LINTS: &[Lint] = &[
    Lint::AsConversions,
    Lint::AsUnderscore,
    Lint::CfgNotTest,
    Lint::DecimalLiteralRepresentation,
    Lint::ImplTraitInParams,
    Lint::InlineTraitBounds,
    Lint::QuestionMarkUsed,
    Lint::RefPatterns,
    Lint::SemicolonInsideBlock,
    Lint::SemicolonOutsideBlock,
    Lint::UnusedRounding,
];

const ANY: Demand = Demand::of(LINTS);
const ON_CASTS: Demand = Demand::of(&[Lint::AsConversions, Lint::AsUnderscore]);
const ON_BLOCKS: Demand = Demand::of(&[Lint::SemicolonInsideBlock, Lint::SemicolonOutsideBlock]);

/// The kinds of node that [`check`] is for.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    use SyntaxKind as K;
    matches!(kind, K::ATTR | K::CAST_EXPR | K::EXPR_STMT | K::FN | K::IDENT_PAT | K::LITERAL | K::METHOD_CALL_EXPR | K::TRY_EXPR)
}

/// Run the lints of this module on `node`.
pub(super) fn check(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, one_build: &OneBuild, sink: &mut Sink<'_>) {
    use SyntaxKind as K;
    if !ANY.is_there() {
        return;
    }
    let sink: &mut Sink<'_> = &mut |lint, at: &SyntaxNode, start, message| {
        if is_built(at, config, outside) {
            sink(lint, at, start, message);
        }
    };
    match node.kind() {
        K::ATTR if wanted(Lint::CfgNotTest) => cfg_not_test(node, config, one_build, sink),
        K::CAST_EXPR if ON_CASTS.is_there() => cast(node, sink),
        K::EXPR_STMT if ON_BLOCKS.is_there() => block(node, config, outside, one_build, sink),
        K::FN => function(&Whole { node, config, outside, one_build }, sink),
        K::IDENT_PAT if wanted(Lint::RefPatterns) => {
            if ast::IdentPat::cast(node.clone()).is_some_and(|p| p.ref_token().is_some() && p.mut_token().is_none()) {
                sink(Lint::RefPatterns, node, head_start(node), "usage of ref pattern".into());
            }
        }
        K::LITERAL if wanted(Lint::DecimalLiteralRepresentation) => number(node, config, sink),
        K::METHOD_CALL_EXPR if wanted(Lint::UnusedRounding) => rounding(node, sink),
        K::TRY_EXPR if wanted(Lint::QuestionMarkUsed) => {
            sink(Lint::QuestionMarkUsed, node, late_start(node), "the `?` operator was used".into());
        }
        _ => {}
    }
}

/// Can the token have one of these lints find something in the arguments of a macro of std's? `solid` is the kind of the token
/// before it that is no space. An attribute and a function there are looked at for other lints too.
pub(super) fn may_matter(kind: SyntaxKind, text: &str, solid: SyntaxKind, config: &Config) -> bool {
    use SyntaxKind as K;
    match kind {
        K::AS_KW => ON_CASTS.is_there(),
        K::IDENT => is_rounding(text) && wanted(Lint::UnusedRounding),
        K::INT_NUMBER => wanted(Lint::DecimalLiteralRepresentation) && has_better_hex(text, config),
        K::QUESTION => wanted(Lint::QuestionMarkUsed),
        K::REF_KW => wanted(Lint::RefPatterns),
        // `{ a; }` and `{ a };`.
        K::R_CURLY => solid == K::SEMICOLON && ON_BLOCKS.is_there(),
        K::SEMICOLON => solid == K::R_CURLY && ON_BLOCKS.is_there(),
        _ => false,
    }
}

/// Is one of the lints of this module on?
pub(super) fn is_on() -> bool {
    ANY.is_there()
}

/// `#[cfg(not(test))]`, also in an `all`, an `any` or two more `not`s, and one that a `cfg_attr` gives in a build that has it.
fn cfg_not_test(node: &SyntaxNode, config: &Config, one_build: &OneBuild, sink: &mut Sink<'_>) {
    const MESSAGE: &str = "code is excluded from test builds";
    let Some(item) = node.parent() else { return };
    // The attributes of a macro call go with it when it expands, before clippy looks.
    if matches!(item.kind(), SyntaxKind::MACRO_CALL | SyntaxKind::MACRO_EXPR) {
        return;
    }
    // Nor has an item them that such a macro wrote anew, in the builds that have the macro. One on a field is a derive's.
    let is_kept = || {
        let is_item = ast::Item::can_cast(item.kind()) && has_a_macro(&item);
        [false, true].map(|test| !is_item || has_only_helpers(&item, config, test))
    };
    let Some(attr) = ast::Attr::cast(node.clone()) else { return };
    let text = crate::modtree::attr_text(&attr);
    if predicate(&text).is_some_and(crate::cfg::excludes_tests) {
        let (is_kept, start) = (is_kept(), node.text_range().start());
        if is_kept == [true; 2] {
            sink(Lint::CfgNotTest, node, start, MESSAGE.into());
        } else if is_kept != [false; 2] {
            let has = built_in(&item, config);
            let said =
                |test: usize| (is_kept[test] && has[test] == Some(true)).then(|| (Lint::CfgNotTest, node.clone(), start, MESSAGE.into()));
            one_build.report([0, 1].map(said), sink);
        }
        return;
    }
    if !gives_a_cfg(&text) {
        return;
    }
    let mut given = Vec::new();
    if let Some(meta) = Attr::of(&attr).meta {
        excluding(&text, &meta, &mut Vec::new(), &mut given);
    }
    if given.is_empty() {
        return;
    }
    let (has, is_kept) = (built_in(&item, config), is_kept());
    for (conditions, start) in given {
        let is_there = |test: bool| {
            is_kept[usize::from(test)]
                && has[usize::from(test)] == Some(true)
                && conditions.iter().all(|c| config.built_here(c, test) == Some(true))
        };
        let said = || (Lint::CfgNotTest, node.clone(), start, MESSAGE.into());
        one_build.report([false, true].map(|test| is_there(test).then(said)), sink);
    }
}

/// Is each attribute that may be a macro on `item`, in the build here with `cfg(test)` or without it, as `test` says, a derive's helper instead?
/// That is a bare name after a `derive` which no `use` around the item may bring in, as one of a macro would. What a `cfg_attr` may give there
/// is asked as if it did.
fn has_only_helpers(item: &SyntaxNode, config: &Config, test: bool) -> bool {
    let imports = || counted(item.ancestors()).flat_map(|n| counted(n.children())).filter(|n| n.kind() == SyntaxKind::USE);
    let is_imported = |name: &str| imports().any(|u| has_ident(&u, name) || u.text().contains_char('*'));
    let mut is_derived = false;
    let attributes: Vec<String> = own_attrs(item).collect();
    let mut there = Vec::new();
    for attribute in &attributes {
        may_be_given(attribute, &|when| config.built_here(when, test) == Some(false), &mut there);
    }
    there.into_iter().all(|attribute| {
        is_derived |= attribute.starts_with("derive(");
        let name = attribute.split(['(', '=']).next().unwrap_or_default();
        is_no_macro(attribute) || (is_derived && !name.contains("::") && !is_imported(name))
    })
}

/// What `attribute` gives: itself, or what a `cfg_attr` has whose predicate isn't one that `is_off` knows.
fn may_be_given<'t>(attribute: &'t str, is_off: &dyn Fn(&str) -> bool, out: &mut Vec<&'t str>) {
    match cfg_attr(attribute) {
        Some((when, _)) if is_off(when) => {}
        Some((_, given)) => given.into_iter().for_each(|a| may_be_given(a, is_off, out)),
        None => out.push(attribute),
    }
}

/// The `cfg`s without the tests that the `cfg_attr` `text`, which `meta` is too, gives: the conditions that each is under, and where it is.
fn excluding<'t>(text: &'t str, meta: &Meta, under: &mut Vec<&'t str>, out: &mut Vec<(Vec<&'t str>, TextSize)>) {
    if predicate(text).is_some_and(crate::cfg::excludes_tests) {
        out.push((under.clone(), meta.range.start()));
    }
    let (Some((when, given)), Some([_, metas @ ..])) = (cfg_attr(text), meta.list()) else { return };
    under.push(when);
    for (text, meta) in given.into_iter().zip(metas) {
        if let Some(meta) = meta.meta() {
            excluding(text, meta, under, out);
        }
    }
    under.pop();
}

/// The expression `node` with the parentheses around it, which rustc no longer has when clippy's late passes run: they are a part of it then.
pub(super) fn with_parentheses(node: &SyntaxNode) -> SyntaxNode {
    let around = node.ancestors().skip(1).take_while(|n| n.kind() == SyntaxKind::PAREN_EXPR);
    around.last().unwrap_or_else(|| node.clone())
}

/// Where a late pass of clippy's finds the expression `node` to start.
pub(super) fn late_start(node: &SyntaxNode) -> TextSize {
    head_start(&with_parentheses(node))
}

/// `a as T`, and `a as _`.
fn cast(node: &SyntaxNode, sink: &mut Sink<'_>) {
    let Some(mut ty) = ast::CastExpr::cast(node.clone()).and_then(|c| c.ty()) else { return };
    if wanted(Lint::AsConversions) && !looks_made(node) {
        sink(Lint::AsConversions, node, late_start(node), "using a potentially dangerous silent `as` conversion".into());
    }
    if !wanted(Lint::AsUnderscore) {
        return;
    }
    while let ast::Type::ParenType(inner) = &ty {
        let Some(inner) = inner.ty() else { return };
        ty = inner;
    }
    if matches!(ty, ast::Type::InferType(_)) {
        sink(Lint::AsUnderscore, node, late_start(node), "using `as _` conversion".into());
    }
}

/// Does clippy take the cast for one that a proc macro makes (`is_from_proc_macro`)? It compares what the value starts with, after any `(`
/// and space, with the text there. That is a number for `line!()`, a name without its `r#` for `r#type`, and no comment.
fn looks_made(cast: &SyntaxNode) -> bool {
    let whole = with_parentheses(cast);
    let mut tokens = std::iter::successors(whole.first_token(), SyntaxToken::next_token);
    let Some(first) = tokens.find(|t| !matches!(t.kind(), SyntaxKind::WHITESPACE | SyntaxKind::L_PAREN)) else { return false };
    if first.kind() == SyntaxKind::COMMENT {
        return true;
    }
    if first.kind() == SyntaxKind::IDENT && first.text().starts_with("r#") {
        return true;
    }
    let call = first.parent_ancestors().take_while(|n| n != cast).find_map(ast::MacroCall::cast);
    let name = call.filter(|c| c.syntax().text_range().start() == first.text_range().start());
    let name = name.and_then(|c| c.path()?.segment()?.name_ref());
    name.is_some_and(|n| matches!(n.text(), "column" | "file" | "line"))
}

fn function(whole: &Whole<'_>, sink: &mut Sink<'_>) {
    let Whole { node, config, .. } = *whole;
    let Some(function) = ast::Fn::cast(node.clone()) else { return };
    if wanted(Lint::InlineTraitBounds) {
        bounds(whole, &function, sink);
    }
    if wanted(Lint::ImplTraitInParams) && has_reported_params(node, &function, config) {
        for param in function.param_list().into_iter().flat_map(|l| l.params()) {
            let Some(ty) = param.ty() else { continue };
            if !super::any_token(ty.syntax(), |kind, _| kind == SyntaxKind::IMPL_KW as u16) {
                continue;
            }
            let has = whole.has(param.syntax());
            for found in counted(ty.syntax().descendants()).filter(|n| n.kind() == SyntaxKind::IMPL_TRAIT_TYPE) {
                let message = "`impl Trait` used as a function parameter";
                let said = || (Lint::ImplTraitInParams, node.clone(), found.text_range().start(), message.into());
                whole.report(has.map(|h| (h == Some(true)).then(said)), sink);
            }
        }
    }
}

/// `fn f<T: A>()`, reported at the `<`.
fn bounds(whole: &Whole<'_>, function: &ast::Fn, sink: &mut Sink<'_>) {
    let Whole { node, config, .. } = *whole;
    let Some(generics) = function.generic_param_list() else { return };
    let has_bounds = |param: &ast::GenericParam| {
        let list = match param {
            ast::GenericParam::LifetimeParam(p) => p.type_bound_list(),
            ast::GenericParam::TypeParam(p) => p.type_bound_list(),
            ast::GenericParam::ConstParam(_) => None,
        };
        list.is_some_and(|l| l.bounds().next().is_some())
    };
    let with_bounds: Vec<_> = counted(generics.generic_params()).filter(has_bounds).map(|p| whole.has(p.syntax())).collect();
    if with_bounds.is_empty()
        || node.parent().is_some_and(|p| p.kind() == SyntaxKind::EXTERN_ITEM_LIST)
        || node.ancestors().any(|a| may_have(&a, "automatically_derived", config))
    {
        return;
    }
    let said = || (Lint::InlineTraitBounds, node.clone(), generics.syntax().text_range().start(), "inline trait bounds used".into());
    let in_build = |build: usize| with_bounds.iter().any(|has| has[build] == Some(true)).then(said);
    whole.report([0, 1].map(in_build), sink);
}

/// Is `function` one whose `impl Trait`s are reported: `pub` by its own word, or a `pub` trait's when `avoid-breaking-exported-api`
/// is off?
fn has_reported_params(node: &SyntaxNode, function: &ast::Fn, config: &Config) -> bool {
    let is_pub = || visibility(node).is_some_and(|v| v.visibility_inner().is_none());
    if !is_no_item(node) {
        return function.body().is_some() && is_pub();
    }
    match node.parent().and_then(|list| list.parent()) {
        Some(around) if around.kind() == SyntaxKind::IMPL => {
            ast::Impl::cast(around).is_some_and(|i| i.trait_().is_none()) && function.body().is_some() && is_pub()
        }
        Some(around) if around.kind() == SyntaxKind::TRAIT => !config.items.avoid_breaking_exported_api && visibility(&around).is_some(),
        _ => false,
    }
}

/// A decimal number that is a power of two or near one, or whose hexadecimal digits are `F`s and `0`s.
fn number(node: &SyntaxNode, config: &Config, sink: &mut Sink<'_>) {
    let Some(token) = node.first_token().filter(|t| t.kind() == SyntaxKind::INT_NUMBER) else { return };
    if has_better_hex(token.text(), config) && is_expression(node) {
        let message = "integer literal has a better hexadecimal representation";
        sink(Lint::DecimalLiteralRepresentation, node, token.text_range().start(), message.into());
    }
}

/// Is `text` a decimal integer that `decimal_literal_representation` reports?
fn has_better_hex(text: &str, config: &Config) -> bool {
    decimal(text).is_some_and(|value| value >= u128::from(config.literal_representation_threshold) && is_rounder_in_hex(value))
}

/// clippy's `do_lint` in `literal_representation.rs`.
fn is_rounder_in_hex(value: u128) -> bool {
    let digits = format!("{value:X}");
    let (first, rest) = digits.split_at(1);
    let all = |digits: &str, digit: char| digits.chars().all(|c| c == digit);
    match digits.len() {
        1 => matches!(first, "1" | "2" | "3" | "4" | "7" | "8" | "F"),
        // A power of two, or one less.
        2 | 3 => (matches!(first, "1" | "2" | "4" | "8") && all(rest, '0')) || (matches!(first, "1" | "3" | "7" | "F") && all(rest, 'F')),
        // The last digit may be any.
        _ => {
            let middle = &rest[..rest.len() - 1];
            (matches!(first, "1" | "2" | "4" | "8") && all(middle, '0'))
                || (matches!(first, "1" | "3" | "7" | "F") && all(middle, 'F'))
                || (matches!(first, "7" | "F") && rest.chars().all(|c| matches!(c, '0' | 'F')))
        }
    }
}

fn is_rounding(name: &str) -> bool {
    matches!(name, "ceil" | "floor" | "round")
}

/// `1.0.ceil()`.
fn rounding(node: &SyntaxNode, sink: &mut Sink<'_>) {
    let Some(call) = ast::MethodCallExpr::cast(node.clone()) else { return };
    let Some(name) = call.name_ref().filter(|n| is_rounding(super::bare(n.text()))) else { return };
    let Some(ast::Expr::Literal(receiver)) = call.receiver() else { return };
    if call.arg_list().is_some() && float(receiver.token().text()).is_some_and(|f| f.fract() == 0.0) {
        let message = format!("used the `{}` method with a whole number float", super::bare(name.text()));
        sink(Lint::UnusedRounding, node, head_start(node), message.into());
    }
}

/// The `;` right after `node`, with nothing but space before it: a comment there hides it from clippy.
fn semicolon_after(node: &SyntaxNode) -> Option<SyntaxToken> {
    super::after(node).filter(|t| t.kind() == SyntaxKind::SEMICOLON)
}

/// Is something after the statement `node` in the build here without `cfg(test)`, and in the one with it? Where nothing is, the block that
/// it is gives the block around it its value. No too where that isn't known.
fn is_followed(node: &SyntaxNode, config: &Config) -> [bool; 2] {
    let after = || node.siblings(Direction::Next).skip(1);
    if after().any(|n| !has_attributes(&n)) {
        return [true; 2];
    }
    let after: Vec<_> = after().map(|n| there_in(&n, config)).collect();
    [0, 1].map(|build| after.iter().any(|there| there[build] == Some(true)))
}

/// Is the statement `node`, or the value that a block ends with, in the build here without `cfg(test)` where the block is, and in the one
/// with it? `None` where that isn't known. The attributes of a statement that is an expression are the expression's.
fn there_in(node: &SyntaxNode, config: &Config) -> [Option<bool>; 2] {
    if !has_attributes(node) {
        return [Some(true); 2];
    }
    let inner = node.first_child().filter(|_| node.kind() == SyntaxKind::EXPR_STMT);
    super::impls::kept_by_its_own([node].into_iter().chain(&inner), config)
}

/// A block that is a statement: `{ a; }`, whose `;` may go outside, and `{ a };`, whose `;` may go inside. A finding is of the block, which
/// has the attributes that are written before the statement.
fn block(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, one_build: &OneBuild, sink: &mut Sink<'_>) {
    let Some(statement) = ast::ExprStmt::cast(node.clone()) else { return };
    let Some(ast::Expr::BlockExpr(block)) = statement.expr() else { return };
    if !matches!(block.modifier(), None | Some(ast::BlockModifier::Unsafe(_) | ast::BlockModifier::Label(_))) {
        return;
    }
    let Some(list) = block.stmt_list() else { return };
    let end = block.syntax().text_range().end();
    let lines_between = |from, to| {
        let start = node.text_range().start();
        // Both are in the statement, whose text starts at its first token.
        node.text().slice(ra_ap_syntax::TextRange::new(from - start, to - start)).contains_char('\n')
    };
    let whole = Whole { node: block.syntax(), config, outside, one_build };
    if let Some(semicolon) = statement.semicolon_token() {
        // rustc says of a block with a label that something breaks out of it, whether or not it does.
        if !wanted(Lint::SemicolonInsideBlock)
            || matches!(block.modifier(), Some(ast::BlockModifier::Label(_)))
            || [node, block.syntax()].iter().any(|n| own_attr_nodes(n).next().is_some())
        {
            return;
        }
        let between = std::iter::successors(block.syntax().last_token().and_then(|t| t.next_token()), SyntaxToken::next_token);
        if between.take_while(|t| *t != semicolon).any(|t| t.text().contains(')')) {
            return;
        }
        let ends = ends_with(&list, config, &|last| {
            let is_value = match ast::Stmt::cast(last.clone()) {
                Some(ast::Stmt::ExprStmt(statement)) => statement.semicolon_token().is_none(),
                Some(_) => false,
                None => true,
            };
            is_value && (!config.semicolon_inside_block_ignore_singleline || lines_between(last.text_range().end(), end))
        });
        let message = "consider moving the `;` inside the block for consistent formatting";
        let said = || (Lint::SemicolonInsideBlock, block.syntax().clone(), head_start(block.syntax()), message.into());
        whole.report(ends.map(|ends| ends.then(said)), sink);
    } else if wanted(Lint::SemicolonOutsideBlock) {
        let ends = ends_with(&list, config, &|last| {
            let Some(statement) = ast::ExprStmt::cast(last.clone()).filter(|s| s.semicolon_token().is_some()) else { return false };
            let semicolon = statement.expr().and_then(|e| semicolon_after(e.syntax()));
            semicolon.is_some_and(|s| !(config.semicolon_outside_block_ignore_multiline && lines_between(s.text_range().start(), end)))
        });
        if ends == [false; 2] {
            return;
        }
        let is_followed = is_followed(node, config);
        let message = "consider moving the `;` outside the block for consistent formatting";
        let said = || (Lint::SemicolonOutsideBlock, block.syntax().clone(), head_start(block.syntax()), message.into());
        whole.report([0, 1].map(|build| (ends[build] && is_followed[build]).then(said)), sink);
    }
}

/// Does the block `list` end with what `is_wanted` is true of, a statement or its value, in the build here without `cfg(test)`, and in the
/// one with it? Where a build leaves out the last, it ends with what is before that. No too where that isn't known.
fn ends_with(list: &ast::StmtList, config: &Config, is_wanted: &dyn Fn(&SyntaxNode) -> bool) -> [bool; 2] {
    let (mut is_open, mut ends) = ([true; 2], [false; 2]);
    let mut last = list.tail_expr().map(|e| e.syntax().clone()).or_else(|| counted(list.statements()).last().map(|s| s.syntax().clone()));
    while let Some(node) = last {
        let there = there_in(&node, config);
        for build in [0, 1] {
            if is_open[build] && there[build] != Some(false) {
                is_open[build] = false;
                ends[build] = there[build] == Some(true) && is_wanted(&node);
            }
        }
        if is_open == [false; 2] {
            break;
        }
        last = node.prev_sibling().filter(|n| ast::Stmt::can_cast(n.kind()));
    }
    ends
}

/// What the lints of this module get wrong, which [`Lint::gap`] says.
pub(crate) fn gap(lint: Lint) -> &'static str {
    match lint {
        Lint::CfgNotTest => {
            "one with another predicate, or that a `cfg_attr` gives under one, that isn't known to be on here, or on an item with an attribute that may be a macro (after a `derive`, one with a name that a `use` may bring in) in a build that isn't known to lack it, which are left alone; one in a file whose `mod` has a `cfg` that nagz can't tell to be off here, which is reported; \
             one that a macro writes or that is in the arguments of a macro that isn't std's"
        }
        Lint::ImplTraitInParams | Lint::InlineTraitBounds => {
            "a function under a `cfg` in its file that isn't known to be on here, a parameter under one of \
             those, and bounds in what a `cfg_attr` may give `automatically_derived` where nagz can't tell whether the run here has it, which \
             are left alone; a function in a file whose `mod` has a `cfg` that nagz can't tell to be \
             off here, which is reported; one that a macro writes or that is in the arguments of a macro that isn't std's; one that an attribute \
             macro rewrites, which is reported as it is written"
        }
        Lint::SemicolonInsideBlock | Lint::SemicolonOutsideBlock => {
            "a block under a `cfg` in its file that isn't known to be on here, or whose last statement or value is \
             under one of those, which is left alone, as is one with nothing after it but what may be off; one in a file whose `mod` has a `cfg` that nagz can't tell to be \
             off here, which is reported; one that ends in the call of a macro that writes no expression, which is reported; one that a macro that nagz can't \
             expand writes or gets; with the unstable `stmt_expr_attributes`, a block that has an attribute"
        }
        _ => {
            "code under a `cfg` in its file that isn't known to be on here, which is left alone; code \
             in a file whose `mod` has a `cfg` that nagz can't tell to be off here, which is reported; code that a macro writes, which clippy reports \
             where it is written when the macro is the crate's own, and that in the arguments of a macro that isn't std's; code that an attribute macro rewrites, \
             which is reported as it is written"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{found, places};
    use super::is_rounder_in_hex;
    use crate::{Config, Level, Lint, lint_source};

    // The places and the answers in these tests are clippy 1.100.1's (2026-12-26), by the fixtures of each lint and on the same lines.

    #[test]
    fn a_cast_is_found_at_the_value_that_it_starts_with() {
        let text = "fn f() { let a = x as u16 as u32; b((x + 1) as _, y as *const _); vec![1; n as usize]; }";
        assert_eq!(places(Lint::AsConversions, text), [(1, 18), (1, 18), (1, 37), (1, 51), (1, 75)]);
        assert_eq!(places(Lint::AsUnderscore, text), [(1, 37)]);
        // The parentheses around a cast are a part of it.
        assert_eq!(places(Lint::AsConversions, "fn f() { (a as u8).b(); ((a as u8) as u16); }"), [(1, 10), (1, 25), (1, 26)]);
        assert_eq!(places(Lint::QuestionMarkUsed, "fn f() { ((a?)).b(); }"), [(1, 10)]);
        // clippy compares the start of the text with what it knows the value to be.
        for (value, count) in [
            ("line!()", 0),
            ("(std::column!() + 1)", 0),
            ("r#type", 0),
            ("(r#a.b)", 0),
            ("(/* b */ a)", 0),
            ("-line!()", 1),
            ("cfg!(a)", 1),
            ("a.r#type", 1),
        ] {
            assert_eq!(places(Lint::AsConversions, &format!("fn f() {{ let a = {value} as u8; }}")).len(), count, "{value}");
        }
        assert_eq!(places(Lint::AsUnderscore, "fn f() { a as (_); }"), [(1, 10)]);
        assert_eq!(places(Lint::AsConversions, "use a as b;\nextern crate c as d;\nfn f() { <S as T>::g(); }"), []);
    }

    #[test]
    fn a_not_around_test_is_found_and_two_are_none() {
        let count = |predicate: &str| places(Lint::CfgNotTest, &format!("#[cfg({predicate})]\nfn f() {{}}")).len();
        for predicate in [
            "not(test)",
            "all(not(test), not(any()))",
            "any(any(), not(test))",
            "not(any(any(), test))",
            "not(not(not(test)))",
            "all(not(test), any(unix, windows))",
        ] {
            assert_eq!(count(predicate), 1, "{predicate}");
        }
        for predicate in ["test", "not(not(test))", "not(any())", "all(not(test), any())", "all(not(test), target_feature = \"neon\")"] {
            assert_eq!(count(predicate), 0, "{predicate}");
        }
        assert_eq!(places(Lint::CfgNotTest, "fn f() { if cfg!(not(test)) {}\n#[cfg(not(test))]\na!();\n#[cfg(not(test))] {} }"), [(4, 1)]);
        // Of a whole file, a crate's root too.
        assert_eq!(places(Lint::CfgNotTest, "//! Docs.\n #![cfg(not(test))]\nfn f() {}\n"), [(2, 2)]);
        assert_eq!(places(Lint::CfgNotTest, "#![cfg(all(not(test), any()))]\nfn f() {}\n"), []);
        assert_eq!(places(Lint::CfgNotTest, "#[cfg(test)]\nmod m { #[cfg(not(test))] fn f() {} }"), []);
    }

    /// clippy 1.100.1 reports the first ones, and a macro that is there may write the item anew (`cargo clippy --all-targets`, 2027-01-01).
    #[test]
    fn a_not_around_test_is_found_beside_a_cfg_attr_that_gives_no_macro() {
        let count = |attribute: &str| {
            let counts = ["#[cfg(not(test))]", "#[cfg_attr(unix, cfg(not(test)))]"].map(|cfg| {
                let before = places(Lint::CfgNotTest, &format!("{attribute} {cfg} struct S;")).len();
                assert_eq!(places(Lint::CfgNotTest, &format!("{cfg} {attribute} struct S;")).len(), before, "{attribute}");
                before
            });
            assert_eq!(counts[0], counts[1], "{attribute}");
            counts[0]
        };
        for attribute in [
            "#[cfg_attr(feature = \"a\", derive(Clone))]",
            "#[cfg_attr(unix, derive(Clone), repr(C))]",
            "#[cfg_attr(unix, cfg_attr(not(test), derive(Clone)))]",
            "#[cfg_attr(windows, a::b)]",
            "#[cfg_attr(test, a::b)]",
            "#[cfg_attr(unix, cfg_attr(any(), a::b))]",
        ] {
            assert_eq!(count(attribute), 1, "{attribute}");
        }
        for attribute in
            ["#[a::b]", "#[cfg_attr(unix, a::b)]", "#[cfg_attr(not(test), a::b)]", "#[cfg_attr(target_feature = \"avx\", a::b)]"]
        {
            assert_eq!(count(attribute), 0, "{attribute}");
        }
        // A derive's helper comes after it, in the builds that have the derive.
        assert_eq!(places(Lint::CfgNotTest, "#[cfg_attr(unix, derive(D), help)] #[cfg(not(test))] struct S;").len(), 1);
        assert_eq!(places(Lint::CfgNotTest, "#[cfg_attr(windows, derive(D))] #[help] #[cfg(not(test))] struct S;").len(), 0);
        // Both builds have the item, and one of them the macro.
        assert_eq!(places(Lint::CfgNotTest, "#[cfg(any(not(test), unix))] #[cfg_attr(test, a::b)] struct S;").len(), 1);
        assert_eq!(places(Lint::CfgNotTest, "#[cfg(any(not(test), unix))] #[cfg_attr(unix, a::b)] struct S;").len(), 0);
    }

    #[test]
    fn a_not_around_test_that_a_cfg_attr_gives_is_found_in_a_build_that_has_it() {
        for (text, at) in [
            ("#[cfg_attr(unix, cfg(not(test)))] fn f() {}", vec![(1, 18)]),
            ("#[cfg_attr(all(), inline, cfg_attr(not(windows), cfg(unix), cfg(not(test))))] fn f() {}", vec![(1, 61)]),
            ("#[cfg_attr(not(test), cfg(any(not(test))))] fn f() {}", vec![(1, 23)]),
            ("#![cfg_attr(unix, cfg(not(test)))] fn f() {}", vec![(1, 19)]),
            // It is given where the item is gone, or not at all.
            ("#[cfg_attr(test, cfg(not(test)))] fn f() {}", vec![]),
            ("#[cfg_attr(windows, cfg(not(test)))] fn f() {}", vec![]),
            ("#[cfg(test)] mod m { #[cfg_attr(unix, cfg(not(test)))] fn f() {} }", vec![]),
            ("#[cfg_attr(unix, cfg(windows))] mod m { #[cfg(not(test))] fn f() {} }", vec![]),
            // That isn't known.
            ("#[cfg_attr(target_feature = \"avx\", cfg(not(test)))] fn f() {}", vec![]),
            // A macro among the attributes of an item takes them with it, and one around it or among a field's doesn't.
            ("#[a::b] #[cfg_attr(unix, cfg(not(test)))] fn f() {}", vec![]),
            ("#[cfg(not(test))] #[a::b] fn f() {}", vec![]),
            ("#[test] #[cfg(any(unix, not(test)))] fn f() {}", vec![(1, 9)]),
            ("#[a::b] mod m { #[cfg(not(test))] fn f() {} }", vec![(1, 17)]),
            ("struct S { #[arg(long)] #[cfg(not(test))] a: u8 }", vec![(1, 25)]),
            // A derive's helper doesn't either. One that a `use` may bring in can be a macro, also after a derive.
            ("#[derive(P)] #[command(version)] #[cfg(not(test))] struct A;", vec![(1, 34)]),
            ("#[derive(P)] #[cfg(not(test))] #[command(version)] struct A;", vec![(1, 14)]),
            ("#[cfg(not(test))] #[derive(P)] #[command(version)] struct A;", vec![(1, 1)]),
            ("#[derive(P)] #[command(version)] #[cfg_attr(unix, cfg(not(test)))] struct A;", vec![(1, 51)]),
            ("#[command(version)] #[derive(P)] #[cfg(not(test))] struct A;", vec![]),
            ("#[derive(P)] #[a::b] #[cfg(not(test))] struct A;", vec![]),
            ("use a::b; #[derive(P)] #[b] #[cfg(not(test))] struct A;", vec![]),
            ("use a::*; mod m { #[derive(P)] #[b] #[cfg(not(test))] struct A; }", vec![]),
            // It names another attribute's `cfg`.
            ("#[cfg_attr(unix, doc(cfg(not(test))))] fn f() {}", vec![]),
        ] {
            assert_eq!(places(Lint::CfgNotTest, text), at, "{text}");
        }
    }

    #[test]
    fn code_under_a_cfg_that_a_cfg_attr_gives_is_looked_at_where_that_is_known_to_be_on() {
        for (attribute, count) in [
            ("cfg_attr(unix, cfg(not(windows)))", 1),
            ("cfg_attr(windows, cfg(any()))", 1),
            ("cfg_attr(target_feature = \"avx\", cfg(all()))", 1),
            ("cfg_attr(test, cfg(any()))", 1),
            ("cfg_attr(unix, cfg(windows))", 0),
            ("cfg_attr(all(), cfg_attr(unix, inline, cfg(any())))", 0),
            ("cfg_attr(target_feature = \"avx\", cfg(any()))", 0),
        ] {
            for text in [format!("#[{attribute}] fn f() {{ a as u8; }}"), format!("mod m {{ fn f() {{ #[{attribute}] {{ a as u8; }} }} }}")]
            {
                assert_eq!(places(Lint::AsConversions, &text).len(), count, "{text}");
            }
        }
    }

    #[test]
    fn a_number_is_rounder_in_hexadecimal() {
        let is_found = |values: &[u128]| values.iter().map(|v| is_rounder_in_hex(*v)).collect::<Vec<_>>();
        assert_eq!(is_found(&[1, 5, 15, 16, 48, 63, 255, 256, 768, 1023]), [true, false, true, true, false, true, true, true, false, true]);
        assert_eq!(is_found(&[4096, 16384, 32767, 32783, 32784, 65280, 65281, 49152]), [true, true, true, true, false, true, false, false]);
        assert_eq!(places(Lint::DecimalLiteralRepresentation, "const A: [u64; 4] = [4096, 65_535u64, 0xffff, 65535.0];"), [(1, 28)]);
        assert_eq!(
            places(Lint::DecimalLiteralRepresentation, "#[repr(align(16384))]\nstruct S;\nfn f() { println!(\"{}\", 65535) }"),
            [(3, 25)]
        );
    }

    #[test]
    fn an_impl_trait_is_a_pub_function_s_and_no_test_s() {
        let text = "pub fn f(a: impl A, b: &impl B, c: u8) -> impl C {}\nfn g(a: impl A) {}\nimpl S { pub fn h(a: impl A) {} }\nimpl T for S { fn h(a: impl A) {} }\npub trait T { fn h(a: impl A); }\n";
        assert_eq!(places(Lint::ImplTraitInParams, text), [(1, 13), (1, 25), (3, 22)]);
        assert_eq!(
            places(Lint::ImplTraitInParams, "#[test]\nfn t() { pub fn f(a: impl A) {} }\n#[cfg(test)]\nmod m { pub fn f(a: impl A) {} }"),
            []
        );
    }

    #[test]
    fn a_bound_is_found_at_the_generics() {
        let text = "fn f<'a, 'b: 'a>() {}\nfn g<T:, U>() where T: A {}\nimpl<T: A> S<T> { fn h<const N: u8, U: ?Sized>() {} }\n";
        assert_eq!(places(Lint::InlineTraitBounds, text), [(1, 5), (3, 23)]);
        assert_eq!(places(Lint::InlineTraitBounds, "#[automatically_derived]\nimpl S { fn f<T: A>() {} }"), []);
        // From a `cfg_attr` too, unless it is off in one of the two builds.
        let here = "not(target_os = \"none\")";
        let cases = [
            ("all()", 0),
            (here, 0),
            ("target_os = \"none\"", 1),
            ("debug_assertions", 0),
            ("any()", 1),
            ("test", 1),
            ("all(test, unix)", 1),
        ];
        for (when, found) in cases {
            let text = format!("#[cfg_attr({when}, automatically_derived)]\nimpl S {{ fn f<T: A>() {{}} }}");
            assert_eq!(places(Lint::InlineTraitBounds, &text).len(), found, "{when}");
        }
    }

    #[test]
    fn a_question_mark_and_a_ref_are_found_where_they_are() {
        assert_eq!(places(Lint::QuestionMarkUsed, "fn f<T: ?Sized>() { a.b()?.c??; assert!(d?) }"), [(1, 21), (1, 21), (1, 21), (1, 41)]);
        assert_eq!(
            places(Lint::RefPatterns, "fn f(ref a: u8) { let (ref mut b, S { ref c, .. }) = &d; matches!(e, ref g); }"),
            [(1, 6), (1, 39), (1, 70)]
        );
    }

    #[test]
    fn a_semicolon_is_on_the_other_side_of_the_block() {
        let inside = |text: &str| places(Lint::SemicolonInsideBlock, &format!("fn f() {{\n{text}\ng() }}"));
        let outside = |text: &str| places(Lint::SemicolonOutsideBlock, &format!("fn f() {{\n{text}\ng() }}"));
        for block in ["{ a };", "unsafe { a };", "{ b; if c {} };", "{ a } /* d */ ;"] {
            assert_eq!((inside(block), outside(block)), (vec![(2, 1)], vec![]), "{block}");
        }
        for block in ["{ a; }", "unsafe { a; }", "'l: { a; }", "{ a; ; }", "{ b!(); }"] {
            assert_eq!((inside(block), outside(block)), (vec![], vec![(2, 1)]), "{block}");
        }
        for block in [
            "{}",
            "{ a }",
            "'l: { a };",
            "({ a });",
            "{ a } /* ) */ ;",
            "{ a /* c */; }",
            "{ let a = 1; }",
            "const { a; }",
            "async { a };",
            "#[allow(b)] { a };",
            "#[cfg(any())] { a; }",
            "{ a; #[cfg(target_feature = \"neon\")] b; }",
            "{ if a {} #[cfg(target_feature = \"neon\")] b };",
            "{ let a = 1; #[cfg(any())] b; }",
            "{ let a = 1; #[cfg(any())] b };",
            "{ a; } #[cfg(target_feature = \"neon\")] b; }\nfn h() {",
            "{ a; } #[cfg(any())] b; }\nfn h() {",
        ] {
            assert_eq!((inside(block), outside(block)), (vec![], vec![]), "{block}");
        }
    }

    /// clippy 1.100.1 looks at what each build has (`cargo clippy --all-targets`, 2027-01-01).
    #[test]
    fn a_block_ends_with_what_a_build_has_of_it() {
        let inside = |text: &str| places(Lint::SemicolonInsideBlock, &format!("fn f() {{\n{text}\ng() }}"));
        let outside = |text: &str| places(Lint::SemicolonOutsideBlock, &format!("fn f() {{\n{text}\ng() }}"));
        for block in [
            "{ #[cfg(test)] a };",
            "{ if a {} #[cfg(any())] b; };",
            "{ if a {} #[cfg(test)] b; };",
            "{ if a {} #[cfg(any())] fn b() {} };",
            "{ #[cfg(not(test))] a; #[cfg(test)] b };",
        ] {
            assert_eq!((inside(block), outside(block)), (vec![(2, 1)], vec![]), "{block}");
        }
        for block in [
            "{ a; #[cfg(any())] b; }",
            "{ a; #[cfg(any())] b }",
            "{ a; #[cfg(test)] let b = 1; }",
            "{ let a = 1; #[cfg(test)] b; }",
            "{ #[cfg(test)] a; #[cfg(not(test))] b; }",
        ] {
            assert_eq!((inside(block), outside(block)), (vec![], vec![(2, 1)]), "{block}");
        }
        // In the arguments of a macro too, where what is around its call counts.
        let within = |attribute: &str| {
            let text = format!("fn f() {{\n{attribute} println!(\"{{}}\", {{ {{ a; #[cfg(test)] let b = 1; }} 1 }});\n}}");
            places(Lint::SemicolonOutsideBlock, &text).len()
        };
        let counts = ["", "#[cfg(not(test))]", "#[cfg(test)]", "#[cfg(any(test, target_feature = \"neon\"))]"].map(within);
        assert_eq!(counts, [1, 1, 0, 0]);
    }

    /// clippy 1.100.1 asks what is around the function, and not its own `cfg(test)` (`cargo clippy --all-targets`, 2027-01-01).
    #[test]
    fn a_cfg_test_that_a_cfg_attr_gives_a_function_does_not_make_its_parameters_test_code() {
        let count = |before: &str| places(Lint::ImplTraitInParams, &format!("{before} pub fn f(a: impl A) {{}}")).len();
        assert_eq!(["#[cfg(test)]", "#[cfg_attr(not(any()), cfg(test))]", "#[cfg_attr(test, test)]"].map(count), [1, 1, 0]);
        // Nor does it that one build alone has the parameter, in a macro's arguments too.
        let within = "fn g() { println!(\"{}\", { pub fn f(#[cfg(test)] a: impl A) {} 1 }); }";
        assert_eq!(places(Lint::ImplTraitInParams, within).len(), 1);
    }

    /// clippy 1.100.1 says the same of each (`cargo clippy --all-targets`, 2027-01-02).
    #[test]
    fn what_is_around_a_function_in_a_macro_s_arguments_makes_its_parameters_test_code() {
        for param in ["a: impl A", "#[cfg(test)] a: impl A"] {
            let item = format!("pub fn f({param}) {{}}");
            let count = |before: &str, [open, close]: [&str; 2]| {
                let text = format!("{before} fn g() {{ println!(\"{{}}\", {{ {open} {item} {close} 1 }}); }}");
                places(Lint::ImplTraitInParams, &text).len()
            };
            let inner = ["println!(\"{}\", {", "1 });"];
            let nested = ["#[cfg(test)] fn h() { println!(\"{}\", {", "1 }); }"];
            for (before, around, want) in [
                ("", ["", ""], 1),
                ("", ["#[cfg(test)]", ""], 1),
                ("", inner, 1),
                ("", ["#[test] fn t() {}", ""], 1),
                ("", ["#[cfg(test)] mod m {", "}"], 0),
                ("", ["#[test] fn t() {", "}"], 0),
                ("", nested, 0),
                // A `#[cfg(test)]` on a call is gone with it, and one in a module's braces or a function's is the module's or the function's.
                ("", ["#[cfg(test)] println!(\"{}\", {", "1 });"], 1),
                ("", ["#[cfg(test)] println!(\"{}\", { #[cfg(test)]", "1 });"], 1),
                ("", ["#[cfg(test)] { println!(\"{}\", {", "1 }); }"], 0),
                ("", ["mod m { #![cfg(test)]", "}"], 0),
                ("", ["mod m { #[cfg(test)]", "}"], 1),
                ("", ["fn h() { #![cfg(test)]", "}"], 0),
                ("", ["#[cfg(test)] println!(\"{}\", { mod m { #![cfg(test)]", "} 1 });"], 0),
                ("#[cfg(test)]", ["", ""], 0),
                ("#[cfg(test)]", ["#[cfg(test)]", ""], 0),
            ] {
                assert_eq!(count(before, around), want, "{before} {around:?} {item}");
            }
        }
    }

    #[test]
    fn a_whole_float_needs_no_rounding() {
        let text =
            "fn f() { 1f32.ceil(); -1.0.floor(); 1_0.0_f64.round(); 1e3.round(); 1.5.round(); (1.0).ceil(); 1.0.trunc(); x.ceil(); }";
        assert_eq!(places(Lint::UnusedRounding, text), [(1, 10), (1, 24), (1, 37), (1, 56)]);
        assert_eq!(
            found(Lint::UnusedRounding, "fn f() { 1.0.ceil(); }"),
            [(1, 10, "used the `ceil` method with a whole number float".to_string())]
        );
    }

    /// Nothing turns them on: an attribute in the file does, and so does one for the group of each.
    #[test]
    fn a_group_in_the_file_turns_them_on() {
        let lines = |attribute: &str, lint: Lint| {
            let text = format!("{attribute}\nfn f() {{ 1.0.ceil() as u8; }}\n");
            lint_source(&text, &Config::default()).iter().filter(|f| f.lint == lint).map(|f| f.line).collect::<Vec<_>>()
        };
        for (lint, group) in [(Lint::AsConversions, "restriction"), (Lint::UnusedRounding, "nursery")] {
            assert_eq!(lint.default_level(), Level::Allow);
            assert_eq!(lines("", lint), Vec::<u32>::new());
            assert_eq!(lines(&format!("#![warn(clippy::{group})]"), lint), [2]);
        }
    }
}
