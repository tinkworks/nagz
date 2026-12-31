//! Lints on calls that std has something else for: `create_dir`, `to_le_bytes` and its kin, `"a".as_bytes()`, `(0..3).map(|_| a)`; on
//! `Err(a)?`, an enum with no variants, and what prints with `{:?}`: [`LINTS`]. `string_lit_as_bytes` and `empty_enums` are of clippy's
//! `nursery`, and the others of its `restriction` group.
//!
//! Ported from their files in clippy (rust-clippy at `rust-1.100.0`), where each is a late pass. What is written decides them, but for the
//! three on the order of bytes, which ask for a number: [`on_a_number`] says what they go by. They are off unless something turns them on, so
//! they first ask whether anything does ([`Demand`]), as those of [`super::restrictions`] do.

use super::arguments::is_wrapper;
use super::constructs::is_checked;
use super::idioms::print::{debug_holes, is_argument};
use super::idioms::resolve::{Ns, bound_in_function, std_path};
use super::idioms::{around, msrv_allows, peel_parens};
use super::literals::integer;
use super::options::facts::facts;
use super::options::ty::{Cx, Ty};
use super::scan::{Demand, wanted};
use super::scope::renames_one_of;
use super::std_items::{Std, which};
use super::usages::late_start;
use super::{Place, Sink, bare, resolve};
use crate::source::{head_start, own_attrs};
use crate::work::counted;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, HasArgList, HasName, RangeItem};
use ra_ap_syntax::{NodeOrToken, SyntaxKind, SyntaxNode, TextSize};

/// The lints of this module, but for [`Lint::UseDebug`], which [`debugs`] finds and no family does.
pub(super) const LINTS: &[Lint] = &[
    Lint::BigEndianBytes,
    Lint::CreateDir,
    Lint::EmptyEnums,
    Lint::HostEndianBytes,
    Lint::LittleEndianBytes,
    Lint::MapWithUnusedArgumentOverRanges,
    Lint::StringLitAsBytes,
    Lint::TryErr,
];

const ANY: Demand = Demand::of(LINTS);
const ON_ENDIANS: Demand = Demand::of(&[Lint::BigEndianBytes, Lint::HostEndianBytes, Lint::LittleEndianBytes]);

/// The kinds of node that [`check`] is for.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    use SyntaxKind as K;
    matches!(kind, K::CALL_EXPR | K::ENUM | K::METHOD_CALL_EXPR | K::PATH_EXPR | K::TRY_EXPR)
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
        K::CALL_EXPR if wanted(Lint::CreateDir) => create_dir(node, outside, sink),
        K::ENUM if wanted(Lint::EmptyEnums) => no_variants(node, sink),
        K::METHOD_CALL_EXPR => method(node, config, outside, sink),
        K::PATH_EXPR if ON_ENDIANS.is_there() => function_of_a_number(node, outside, sink),
        K::TRY_EXPR if wanted(Lint::TryErr) => returned_error(node, sink),
        _ => {}
    }
}

/// Can the token have one of these lints find something in the arguments of a macro of std's?
pub(super) fn may_matter(kind: SyntaxKind, text: &str) -> bool {
    match kind {
        SyntaxKind::ENUM_KW => wanted(Lint::EmptyEnums),
        SyntaxKind::IDENT => match text {
            "Err" => wanted(Lint::TryErr),
            "as_bytes" | "into_bytes" => wanted(Lint::StringLitAsBytes),
            "create_dir" => wanted(Lint::CreateDir),
            "map" => wanted(Lint::MapWithUnusedArgumentOverRanges),
            _ => endian(text).is_some_and(|(lint, _)| wanted(lint)),
        },
        _ => false,
    }
}

/// Is one of the lints that [`may_matter`] is for on?
pub(super) fn is_on() -> bool {
    ANY.is_there()
}

/// Does `ask` say yes to the text of the last token in `node` that is no space or comment, or in its first child of the kind `within`? It reads the
/// green tree: most nodes are looked at for nothing, and this makes none.
pub(super) fn ends_in(node: &SyntaxNode, within: Option<SyntaxKind>, ask: impl FnOnce(&str) -> bool) -> bool {
    let mut at = node.green();
    if let Some(kind) = within {
        let Some(inner) = at.children().find(|c| SyntaxKind::from(c.kind().0) == kind).and_then(NodeOrToken::into_node) else {
            return false;
        };
        at = inner;
    }
    loop {
        match at.children().rev().find(|c| !SyntaxKind::from(c.kind().0).is_trivia()) {
            Some(NodeOrToken::Node(inner)) => at = inner,
            Some(NodeOrToken::Token(token)) => return ask(token.text()),
            None => return false,
        }
    }
}

/// Has `node` a child of the kind `kind`?
pub(super) fn has_a(node: &SyntaxNode, kind: SyntaxKind) -> bool {
    node.green().children().any(|c| SyntaxKind::from(c.kind().0) == kind)
}

/// May `call` be of `create_dir`, by the last name of what is called or by a name that a `use` gives?
fn may_make(call: &SyntaxNode, outside: Option<&Place<'_>>) -> bool {
    has_a(call, SyntaxKind::PAREN_EXPR)
        || ends_in(call, Some(SyntaxKind::PATH_EXPR), |text| {
            let name = bare(text);
            // The last of `create_dir::<&str>` is a `>`.
            matches!(name, "create_dir" | ">") || (outside.is_none() && renames_one_of(call, name, &["create_dir"]))
        })
}

/// `fs::create_dir(a)`.
fn create_dir(node: &SyntaxNode, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    if !may_make(node, outside) {
        return;
    }
    let Some(call) = ast::CallExpr::cast(node.clone()) else { return };
    let Some(ast::Expr::PathExpr(callee)) = call.expr().and_then(peel_parens) else { return };
    let Some(path) = callee.path() else { return };
    let Some(name) = path.segment().and_then(|s| s.name_ref()) else { return };
    // A parameter is nearer than a glob.
    if call.arg_list().is_none_or(|l| l.args().count() != 1)
        || (path.qualifier().is_none() && bound_in_function(node, outside, bare(name.text())))
    {
        return;
    }
    let is_it = |p: &[String]| matches!(p, [a, b, c] if a == "std" && b == "fs" && c == "create_dir");
    if std_path(&path, Ns::Value, node, outside, &is_it).is_some_and(|p| is_it(&p)) {
        let message = "calling `std::fs::create_dir` where there may be a better way";
        sink(Lint::CreateDir, node, late_start(node), message.into());
    }
}

/// `enum E {}`. One with a `cfg` in it may have variants in another build.
fn no_variants(node: &SyntaxNode, sink: &mut Sink<'_>) {
    let Some(variants) = ast::Enum::cast(node.clone()).and_then(|e| e.variant_list()) else { return };
    let mut inside = node.children().filter(|n| n.kind() != SyntaxKind::ATTR).flat_map(|n| n.descendants());
    if variants.variants().next().is_none() && !inside.any(|n| own_attrs(&n).any(|a| a.starts_with("cfg("))) {
        sink(Lint::EmptyEnums, node, head_start(node), "enum with no variants".into());
    }
}

/// `Err(a)?`. Nothing but a `Result` has an `Err` that a `?` can be on.
fn returned_error(node: &SyntaxNode, sink: &mut Sink<'_>) {
    if !has_a(node, SyntaxKind::CALL_EXPR) && !has_a(node, SyntaxKind::PAREN_EXPR) {
        return;
    }
    let Some(ast::Expr::CallExpr(call)) = ast::TryExpr::cast(node.clone()).and_then(|t| t.expr()).and_then(peel_parens) else { return };
    let Some(ast::Expr::PathExpr(callee)) = call.expr().and_then(peel_parens) else { return };
    let name = callee.path().and_then(|p| p.segment()).and_then(|s| s.name_ref());
    if name.is_none_or(|n| n.text() != "Err") || call.arg_list().is_none_or(|l| l.args().count() != 1) {
        return;
    }
    // Out of a `try` block nothing returns.
    let is_try = |b: &ast::BlockExpr| matches!(b.modifier(), Some(ast::BlockModifier::Try { .. }));
    let is_owner = |n: &SyntaxNode| {
        matches!(n.kind(), SyntaxKind::FN | SyntaxKind::CLOSURE_EXPR)
            || ast::BlockExpr::cast(n.clone()).is_some_and(|b| b.async_token().is_some() || is_try(&b))
    };
    let owner = node.ancestors().find(is_owner).and_then(ast::BlockExpr::cast);
    if owner.is_none_or(|b| !is_try(&b)) {
        sink(Lint::TryErr, node, late_start(node), "returning an `Err(_)` with the `?` operator".into());
    }
}

fn method(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    if !ends_in(node, Some(SyntaxKind::NAME_REF), |name| may_matter(SyntaxKind::IDENT, bare(name))) {
        return;
    }
    let Some(call) = ast::MethodCallExpr::cast(node.clone()) else { return };
    let Some(name) = call.name_ref() else { return };
    match bare(name.text()) {
        "as_bytes" if wanted(Lint::StringLitAsBytes) => as_bytes(&call, outside, sink),
        "into_bytes" if wanted(Lint::StringLitAsBytes) => into_bytes(&call, sink),
        "map" if wanted(Lint::MapWithUnusedArgumentOverRanges) => map_of_a_range(&call, config, outside, sink),
        text => {
            let Some((lint, message)) = endian(text).filter(|(lint, _)| wanted(*lint)) else { return };
            if text.starts_with("to_") && has_no_arguments(&call) && on_a_number(&call, text, outside) {
                sink(lint, node, name.syntax().text_range().start(), message.into());
            }
        }
    }
}

fn has_no_arguments(call: &ast::MethodCallExpr) -> bool {
    call.arg_list().is_some_and(|l| l.args().next().is_none())
}

/// The lint on the function `name` of the numbers, and what it says.
fn endian(name: &str) -> Option<(Lint, &'static str)> {
    Some(match name {
        "from_be_bytes" => (Lint::BigEndianBytes, "use of `from_be_bytes`"),
        "from_le_bytes" => (Lint::LittleEndianBytes, "use of `from_le_bytes`"),
        "from_ne_bytes" => (Lint::HostEndianBytes, "use of `from_ne_bytes`"),
        "to_be_bytes" => (Lint::BigEndianBytes, "use of `to_be_bytes`"),
        "to_le_bytes" => (Lint::LittleEndianBytes, "use of `to_le_bytes`"),
        "to_ne_bytes" => (Lint::HostEndianBytes, "use of `to_ne_bytes`"),
        _ => return None,
    })
}

/// Is the receiver of `call`, of the method `name`, a number? Where its type isn't known it is taken for one, unless the file has a function of
/// that name, which may be the one.
fn on_a_number(call: &ast::MethodCallExpr, name: &str, outside: Option<&Place<'_>>) -> bool {
    let Some(receiver) = call.receiver() else { return false };
    let cx = Cx::new(call.syntax(), outside);
    let mut ty = cx.expr(&receiver).peeled();
    while let Ty::Owner(inner, _) = ty {
        ty = inner.peeled();
    }
    match ty {
        Ty::Prim => true,
        Ty::Unknown => !cx.facts.defs.contains_key(name) && !is_self(&receiver, call.syntax(), outside),
        _ => false,
    }
}

/// Is `receiver` the `self` of something that isn't a number?
fn is_self(receiver: &ast::Expr, node: &SyntaxNode, outside: Option<&Place<'_>>) -> bool {
    let mut value = receiver.clone();
    loop {
        value = match value {
            ast::Expr::ParenExpr(p) => match p.expr() {
                Some(inner) => inner,
                None => return false,
            },
            ast::Expr::PrefixExpr(p) if p.op_kind() == Some(ast::UnaryOp::Deref) => match p.expr() {
                Some(inner) => inner,
                None => return false,
            },
            _ => break,
        };
    }
    value.syntax().text() == "self" && !self_type(node, outside).is_some_and(|ty| is_number(&ty, node, outside, 0))
}

/// What `Self` is at `node`: the type of the `impl` around it.
fn self_type(node: &SyntaxNode, outside: Option<&Place<'_>>) -> Option<ast::Type> {
    let owner = around(node, outside).into_iter().find(|n| matches!(n.kind(), SyntaxKind::IMPL | SyntaxKind::TRAIT))?;
    ast::Impl::cast(owner)?.self_ty()
}

/// How many aliases of aliases are followed.
const MOST_ALIASES: usize = 4;

/// Is `ty`, written at `node`, a number: by its name, by an alias of the file's or as a `Self`?
fn is_number(ty: &ast::Type, node: &SyntaxNode, outside: Option<&Place<'_>>, depth: usize) -> bool {
    match ty {
        ast::Type::ParenType(p) => p.ty().is_some_and(|ty| is_number(&ty, node, outside, depth)),
        ast::Type::PathType(p) => p.path().is_some_and(|p| names_a_number(&p, node, outside, depth)),
        _ => false,
    }
}

fn names_a_number(path: &ast::Path, node: &SyntaxNode, outside: Option<&Place<'_>>, depth: usize) -> bool {
    let Some(segment) = path.segment().filter(|_| path.qualifier().is_none() && depth < MOST_ALIASES) else { return false };
    // `<u32>::from_le_bytes`.
    if let Some(anchor) = segment.type_anchor() {
        return anchor.as_token().is_none()
            && anchor.syntax().children().count() == 1
            && anchor.syntax().children().find_map(ast::Type::cast).is_some_and(|ty| is_number(&ty, node, outside, depth + 1));
    }
    let Some(name) = segment.name_ref() else { return false };
    let name = bare(name.text());
    if name == "Self" {
        return self_type(node, outside).is_some_and(|ty| is_number(&ty, node, outside, depth + 1));
    }
    let facts = facts(node, outside);
    match facts.defs.get(name).map(Vec::as_slice) {
        Some([one]) => {
            let alias = ast::TypeAlias::cast(one.clone()).filter(|_| !facts.generics.contains(name)).and_then(|a| a.ty());
            alias.is_some_and(|ty| is_number(&ty, node, outside, depth + 1))
        }
        Some(_) => false,
        None => is_primitive_number(name) && !facts.declares(name),
    }
}

fn is_primitive_number(name: &str) -> bool {
    let Some(bits) = name.strip_prefix(['f', 'i', 'u']) else { return false };
    match bits {
        "16" | "32" | "64" | "128" => true,
        "8" | "size" => !name.starts_with('f'),
        _ => false,
    }
}

/// `u32::from_le_bytes`, called or not, reported at its last name.
fn function_of_a_number(node: &SyntaxNode, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    if !ends_in(node, None, |name| endian(bare(name)).is_some()) {
        return;
    }
    let Some(path) = ast::PathExpr::cast(node.clone()).and_then(|e| e.path()) else { return };
    let Some(of) = path.qualifier() else { return };
    let Some(name) = path.segment().and_then(|s| s.name_ref()) else { return };
    let Some((lint, message)) = endian(bare(name.text())).filter(|(lint, _)| wanted(*lint)) else { return };
    if names_a_number(&of, node, outside, 0) {
        sink(lint, node, name.syntax().text_range().start(), message.into());
    }
}

/// The most bytes of a string that clippy would have as a byte string.
const LONGEST: usize = 32;

/// Is `e` a string that could as well be a byte string?
fn is_short_text(e: &ast::Expr) -> bool {
    let ast::Expr::Literal(literal) = e else { return false };
    let ast::LiteralKind::String(string) = literal.kind() else { return false };
    string.value().is_ok_and(|value| value.is_ascii() && value.len() <= LONGEST)
}

/// `"a".as_bytes()` and `include_str!("a").as_bytes()`.
fn as_bytes(call: &ast::MethodCallExpr, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    let (node, Some(receiver)) = (call.syntax(), call.receiver()) else { return };
    let message = if let ast::Expr::MacroExpr(made) = &receiver {
        // clippy goes by the text of the call.
        let path = made.macro_call().and_then(|c| c.path());
        if path.is_none_or(|p| p.syntax().text() != "include_str") {
            return;
        }
        "calling `as_bytes()` on `include_str!(..)`"
    } else {
        if !peel_parens(receiver).is_some_and(|e| is_short_text(&e)) || is_matched(node, outside) {
            return;
        }
        "calling `as_bytes()` on a string literal"
    };
    sink(Lint::StringLitAsBytes, node, late_start(node), message.into());
}

/// Does a `match` look at the value of `node`, perhaps out of a block? A byte string there is of another type. A `dbg!` has one.
fn is_matched(node: &SyntaxNode, outside: Option<&Place<'_>>) -> bool {
    use SyntaxKind as K;
    let mut at = node.clone();
    while let Some(parent) = at.parent() {
        match parent.kind() {
            K::PAREN_EXPR | K::BLOCK_EXPR => {}
            K::STMT_LIST if ast::StmtList::cast(parent.clone()).and_then(|l| l.tail_expr()).is_some_and(|e| *e.syntax() == at) => {}
            K::MATCH_ARM if ast::MatchArm::cast(parent.clone()).and_then(|a| a.expr()).is_some_and(|e| *e.syntax() == at) => {}
            K::MATCH_ARM_LIST if counted(parent.children()).filter(|n| n.kind() == K::MATCH_ARM).count() == 1 => {}
            K::MATCH_EXPR => {
                if ast::MatchExpr::cast(parent.clone()).and_then(|m| m.expr()).is_some_and(|e| *e.syntax() == at) {
                    return true;
                }
            }
            K::ARG_LIST => {
                let name = outside.and_then(|p| ast::MacroCall::cast(p.call.clone())?.path()?.segment()?.name_ref());
                return name.is_some_and(|n| n.text() == "dbg") && parent.parent().is_some_and(|c| is_wrapper(&c, outside));
            }
            _ => return false,
        }
        at = parent;
    }
    false
}

/// `"a".to_owned().into_bytes()`.
fn into_bytes(call: &ast::MethodCallExpr, sink: &mut Sink<'_>) {
    let Some(ast::Expr::MethodCallExpr(owned)) = call.receiver().and_then(peel_parens) else { return };
    if has_no_arguments(call)
        && has_no_arguments(&owned)
        && owned.name_ref().is_some_and(|n| matches!(bare(n.text()), "to_owned" | "to_string"))
        && owned.receiver().and_then(peel_parens).is_some_and(|e| is_short_text(&e))
    {
        let node = call.syntax();
        sink(Lint::StringLitAsBytes, node, late_start(node), "calling `into_bytes()` on a string literal".into());
    }
}

/// `(0..a).map(|_| b)`.
fn map_of_a_range(call: &ast::MethodCallExpr, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    let Some(ast::Expr::RangeExpr(range)) = call.receiver().and_then(peel_parens) else { return };
    let Some(ast::Expr::Literal(start)) = range.start().and_then(peel_parens).filter(|_| range.end().is_some()) else { return };
    let mut args = call.arg_list().into_iter().flat_map(|l| l.args());
    let (Some(arg), None) = (args.next(), args.next()) else { return };
    let Some(ast::Expr::ClosureExpr(closure)) = peel_parens(arg) else { return };
    let node = call.syntax();
    // `iter::repeat_with` is of Rust 1.28.
    if start.token().kind() == SyntaxKind::INT_NUMBER
        && integer(start.token().text())
        && closure.async_token().is_none()
        && ignores_its_parameter(&closure)
        && msrv_allows(node, outside, config, 28)
    {
        let message = "map of a closure that does not depend on its parameter over a range";
        sink(Lint::MapWithUnusedArgumentOverRanges, node, late_start(node), message.into());
    }
}

/// Does `closure` have one parameter, of which nothing in it has the name? A string may have it too, for a macro that prints.
fn ignores_its_parameter(closure: &ast::ClosureExpr) -> bool {
    let mut params = closure.param_list().into_iter().flat_map(|l| l.params());
    let (Some(param), None, Some(body)) = (params.next(), params.next(), closure.body()) else { return false };
    let Some(pattern) = param.pat() else { return false };
    let names = pattern.syntax().descendants().filter_map(ast::IdentPat::cast).filter_map(|p| p.name());
    let names: Vec<String> = names.map(|n| bare(n.text()).to_string()).collect();
    names.is_empty()
        || !super::any_token(body.syntax(), |kind, text| {
            (kind == SyntaxKind::IDENT as u16 && names.iter().any(|n| n == bare(text)))
                || (kind == SyntaxKind::STRING as u16 && names.iter().any(|n| text.contains(n.as_str())))
        })
}

/// Where the format string of `wrapper`, the arguments of `call`, has a placeholder for `Debug`, if `use_debug` reports it there. `place` is the
/// call, and `format` which of the arguments is the string.
pub(super) fn debugs(call: &SyntaxNode, wrapper: &ast::CallExpr, place: &Place<'_>, format: usize, config: &Config) -> Vec<TextSize> {
    if !wanted(Lint::UseDebug) {
        return Vec::new();
    }
    let found = debug_holes(wrapper, format);
    if found.is_empty() || is_argument(call, place.outside) || is_in_debug(call, place.outside) || !is_checked(call, config, place.outside)
    {
        return Vec::new();
    }
    found
}

/// What `use_debug` says.
pub(super) const DEBUG: &str = "use of `Debug`-based formatting";

/// Is there an `impl Debug` around `node`? One whose trait the file doesn't show is by its name.
fn is_in_debug(node: &SyntaxNode, outside: Option<&Place<'_>>) -> bool {
    around(node, outside).into_iter().filter_map(ast::Impl::cast).any(|imp| {
        let Some(ast::Type::PathType(of)) = imp.trait_() else { return false };
        let Some(path) = of.path() else { return false };
        match resolve(&path) {
            super::Name::Unknown => path.segment().and_then(|s| s.name_ref()).is_some_and(|n| n.text() == "Debug"),
            name => which(&name) == Some(Std::Debug),
        }
    })
}

/// What the lints of this module get wrong, which [`Lint::gap`] says.
pub(crate) fn gap(lint: Lint) -> &'static str {
    match lint {
        Lint::BigEndianBytes | Lint::HostEndianBytes | Lint::LittleEndianBytes => {
            "a method of this name of a type that isn't a number, which is reported where nothing in the file shows the type; a number's where the file \
             has a function of this name and doesn't show the type, and a function of a number by a path (`core::primitive::u32`) or an alias that another file or crate has \
             (`c_int::from_le_bytes`), which aren't; code under a `cfg` in its file that is off or that the target decides, or that a `cfg_attr` \
             gives, which is left alone; code that a macro writes or that is in the arguments of a macro that isn't std's"
        }
        Lint::CreateDir => {
            "a call by a name that a glob of the crate's own gives, or by another name that a `use` in a body gives, or one in the arguments of a macro; code under a `cfg` in \
             its file that is off or that the target decides, or that a `cfg_attr` gives, which is left alone; code that a macro writes or that is in \
             the arguments of a macro that isn't std's"
        }
        Lint::MapWithUnusedArgumentOverRanges => {
            "a closure that has the name of its parameter for something else, or in a string, which is left alone; code under a `cfg` in its file that \
             is off or that the target decides, or that a `cfg_attr` gives, which is left alone; code that a macro writes or that is in the arguments \
             of a macro that isn't std's"
        }
        Lint::UseDebug => {
            "a format string that a macro writes, such as `concat!`; a call that a macro writes or that is in the arguments of a macro that isn't std's; \
             with `allow-print-in-tests`, one of a test in the arguments of another macro; code under a `cfg` in its file that is off or that the \
             target decides, or that a `cfg_attr` gives, which is left alone"
        }
        _ => {
            "code under a `cfg` in its file that is off or that the target decides, or that a `cfg_attr` gives, which is left alone; code that a macro \
             writes or that is in the arguments of a macro that isn't std's"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{places, places_with};
    use crate::{Config, Level, Lint, lint_source};

    // The places and the answers in these tests are clippy 1.100.1's (2026-12-26).

    const NONE: [u32; 0] = [];

    /// The columns of `lint` in a function's `body`, from the body's start.
    fn columns(lint: Lint, body: &str) -> Vec<u32> {
        places(lint, &format!("fn f() {{\n{body}\n}}")).into_iter().map(|(_, column)| column).collect()
    }

    #[test]
    fn a_directory_is_made_by_std_s_function() {
        let columns = |body: &str| columns(Lint::CreateDir, body);
        assert_eq!(columns("std::fs::create_dir(a);"), [1]);
        assert_eq!(columns("(std::fs::create_dir)(a); !(std::fs::create_dir(a)).is_ok();"), [1, 28]);
        assert_eq!(columns("vec![std::fs::create_dir(a)];"), [6]);
        assert_eq!(places(Lint::CreateDir, "use std::fs::create_dir as c;\nfn f() { c(a); }"), [(2, 10)]);
        for body in [
            "fs::create_dir(a);",
            "create_dir(a);",
            "std::fs::create_dir_all(a);",
            "a.map(std::fs::create_dir);",
            "tokio::fs::create_dir(a);",
        ] {
            assert_eq!(columns(body), NONE, "{body}");
        }
        assert_eq!(
            places(Lint::CreateDir, "use std::fs::*;\nfn f() { create_dir(a); }\nfn g(create_dir: F) { create_dir(a); }"),
            [(2, 10)]
        );
    }

    #[test]
    fn an_enum_with_no_variants_is_found() {
        let text = "enum A {}\n/// a\n#[a] pub enum B { /* a */ }\nfn f() { enum C where {} }";
        assert_eq!(places(Lint::EmptyEnums, text), [(1, 1), (3, 6), (4, 10)]);
        let text = "enum A { B }\nenum C { #[cfg(any())] D }\nenum E<#[cfg(any())] T> {}\nstruct F {}";
        assert_eq!(places(Lint::EmptyEnums, text), []);
        assert_eq!(places(Lint::EmptyEnums, "#[cfg(all())]\nenum A {}"), [(2, 1)]);
    }

    #[test]
    fn the_bytes_of_a_number_are_found_at_the_name() {
        let little = |body: &str| columns(Lint::LittleEndianBytes, body);
        assert_eq!(little("1u8.to_le_bytes(); a.b().to_le_bytes(); u32::from_le_bytes(a);"), [5, 26, 46]);
        assert_eq!(little("a.map(u32::from_le_bytes); <u32>::to_le_bytes(1); vec![a.to_le_bytes()];"), [12, 35, 58]);
        for body in [
            "a.to_le_bytes(1);",
            "A::from_le_bytes(a);",
            "\"a\".to_le_bytes();",
            "a::u32::from_le_bytes(a);",
            "from_le_bytes(a);",
            "a.from_le_bytes();",
        ] {
            assert_eq!(little(body), NONE, "{body}");
        }
        assert_eq!(columns(Lint::BigEndianBytes, "1u8.to_be_bytes(); f64::from_be_bytes(a);"), [5, 25]);
        assert_eq!(columns(Lint::HostEndianBytes, "1u8.to_ne_bytes(); usize::from_ne_bytes(a);"), [5, 27]);
    }

    #[test]
    fn whose_bytes_they_are_is_as_the_file_says() {
        let count = |text: &str| places(Lint::LittleEndianBytes, text).len();
        assert_eq!(count("type A = B;\ntype B = u8;\nfn f() { A::from_le_bytes(a); }"), 1);
        assert_eq!(count("struct A;\nfn f(a: A) { A::from_le_bytes(b); a.to_le_bytes(); }"), 0);
        assert_eq!(count("impl T for u8 { fn f(&self) { Self::from_le_bytes(b); self.to_le_bytes(); (*self).to_le_bytes(); } }"), 3);
        assert_eq!(count("impl T for A { fn f(&self) { Self::from_le_bytes(b); self.to_le_bytes(); self.0.to_le_bytes(); } }"), 1);
        assert_eq!(count("trait T { fn f(&self) { self.to_le_bytes(); } }"), 0);
        // Which of the two a value of an unknown type has isn't known.
        assert_eq!(count("impl A { fn to_le_bytes(self) {} }\nfn f() { a().to_le_bytes(); 1u8.to_le_bytes(); }"), 1);
    }

    #[test]
    fn a_closure_that_ignores_the_range_is_found() {
        let columns = |body: &str| columns(Lint::MapWithUnusedArgumentOverRanges, body);
        for body in ["(0..3).map(|_| 1);", "(1..=n).map(|_a| b);", "(0..n).map((move |_: u8| { a() }));", "((0u8..n)).map(|a| 1);"] {
            assert_eq!(columns(body), [1], "{body}");
        }
        for body in [
            "(0..3).map(|a| a);",
            "(0..3).map(|a| println!(\"{a}\"));",
            "(0..).map(|_| 1);",
            "(a..3).map(|_| 1);",
            "(-1..3).map(|_| 1);",
            "('a'..'b').map(|_| 1);",
            "(0..3).map(a);",
            "a.map(|_| 1);",
            "(0..3).filter(|_| true);",
            "(0..3).map(async |_| 1);",
        ] {
            assert_eq!(columns(body), NONE, "{body}");
        }
    }

    #[test]
    fn a_text_as_bytes_is_found() {
        let columns = |body: &str| columns(Lint::StringLitAsBytes, body);
        assert_eq!(columns("\"a\".as_bytes(); (r\"a\").as_bytes().len(); include_str!(\"a\").as_bytes();"), [1, 17, 42]);
        assert_eq!(columns("\"a\".to_string().into_bytes(); (\"a\".to_owned()).into_bytes();"), [1, 31]);
        let long = |n: usize| format!("\"{}\".as_bytes();", "a".repeat(n));
        assert_eq!((columns(&long(32)).len(), columns(&long(33)).len()), (1, 0));
        for body in [
            "\"é\".as_bytes();",
            "a.as_bytes();",
            "b\"a\".as_bytes();",
            "\"a\".bytes();",
            "env!(\"A\").as_bytes();",
            "std::include_str!(\"a\").as_bytes();",
            "\"a\".into_bytes();",
        ] {
            assert_eq!(columns(body), NONE, "{body}");
        }
    }

    #[test]
    fn a_text_that_a_match_looks_at_stays() {
        let count = |body: &str| columns(Lint::StringLitAsBytes, body).len();
        for body in [
            "match \"a\".as_bytes() { _ => {} }",
            "match { (\"a\".as_bytes()) } { _ => {} }",
            "match (match b { _ => \"a\".as_bytes() }) { _ => {} }",
            "matches!(\"a\".as_bytes(), _);",
            "dbg!(\"a\".as_bytes());",
        ] {
            assert_eq!(count(body), 0, "{body}");
        }
        for body in [
            "match b { _ => \"a\".as_bytes() };",
            "match (match b { 1 => \"a\".as_bytes(), _ => c }) { _ => {} }",
            "match (if b { \"a\".as_bytes() } else { c }) { _ => {} }",
            "if let d = \"a\".as_bytes() {}",
            "match \"a\".as_bytes().len() { _ => {} }",
            "dbg!(\"a\".as_bytes().len());",
            "println!(\"{:?}\", \"a\".as_bytes());",
        ] {
            assert_eq!(count(body), 1, "{body}");
        }
    }

    #[test]
    fn an_error_that_a_question_mark_returns_is_found() {
        let columns = |body: &str| columns(Lint::TryErr, body);
        assert_eq!(columns("Err(a)?; return (Result::<u8, u8>::Err(a))?; vec![Err(a)?];"), [1, 17, 51]);
        assert_eq!(columns("async { Err(a)? }; || Err(a)?;"), [9, 23]);
        for body in ["a?;", "Ok(a)?;", "Err(a);", "Err(a).b()?;", "Err?;", "try { Err(a)? };"] {
            assert_eq!(columns(body), NONE, "{body}");
        }
    }

    #[test]
    fn what_prints_for_debug_is_found_at_the_placeholder() {
        let columns = |body: &str| columns(Lint::UseDebug, body);
        assert_eq!(columns(r#"println!("{:?} {} {a:#?}", a, a);"#), [11, 19]);
        assert_eq!(columns(r#"write!(w, "\u{e9}{:x?}é{:?}", a, a);"#), [18, 24]);
        assert_eq!(columns(r##"eprint!(r#"{a:?}"#);"##), [12]);
        assert_eq!(columns(r#"vec![{ print!("{:?}", a); 1 }];"#), [16]);
        for body in [
            r#"println!("{} {:x} {{:?}} ?", a, a);"#,
            r#"format!("{:?}", a);"#,
            r#"panic!("{:?}", a);"#,
            r#"println!(concat!("{:", "?}"), a);"#,
            "println!(); writeln!(w);",
        ] {
            assert_eq!(columns(body), NONE, "{body}");
        }
    }

    #[test]
    fn an_impl_of_debug_may_print_for_debug() {
        let write = "fn fmt(&self, f: &mut F) -> R { write!(f, \"{:?}\", 1) }";
        let count = |text: &str| places(Lint::UseDebug, text).len();
        assert_eq!(count(&format!("use std::fmt::Debug;\nimpl Debug for S {{ {write} }}")), 0);
        assert_eq!(count(&format!("impl std::fmt::Debug for S {{ fn a() {{ impl B for C {{ {write} }} }} }}")), 0);
        assert_eq!(count(&format!("use a::*;\nimpl Debug for S {{ {write} }}")), 0);
        assert_eq!(count(&format!("impl std::fmt::Display for S {{ {write} }}\nimpl S {{ {write} }}")), 2);
        assert_eq!(count(&format!("trait Debug {{}}\nimpl Debug for S {{ {write} }}")), 1);
    }

    /// `write!` is none of the macros that `allow-print-in-tests` is for.
    #[test]
    fn a_test_may_print_for_debug_where_the_option_says_so() {
        let text =
            "#[test]\nfn f() {\n    println!(\"{:?}\", 1);\n    write!(w, \"{:?}\", 1);\n}\nfn g() {\n    eprint!(\"{:?}\", 1);\n}\n";
        let lines = |config| places_with(Lint::UseDebug, text, config).into_iter().map(|(line, _)| line).collect::<Vec<_>>();
        assert_eq!(lines(Config::default()), [3, 4, 7]);
        let mut config = Config::default();
        config.allow_print_in_tests = true;
        assert_eq!(lines(config), [4, 7]);
    }

    /// Nothing turns them on: an attribute in the file does, and so does one for their group.
    #[test]
    fn a_group_in_the_file_turns_them_on() {
        let lines = |attribute: &str, lint: Lint| {
            let text = format!("{attribute}\nfn f() {{ println!(\"{{:?}}\", \"a\".as_bytes()); }}\n");
            lint_source(&text, &Config::default()).iter().filter(|f| f.lint == lint).map(|f| f.line).collect::<Vec<_>>()
        };
        for (lint, group) in [(Lint::StringLitAsBytes, "nursery"), (Lint::UseDebug, "restriction")] {
            assert_eq!(lint.default_level(), Level::Allow);
            assert_eq!(lines("", lint), Vec::<u32>::new());
            assert_eq!(lines(&format!("#![warn(clippy::{group})]"), lint), [2]);
            assert_eq!(lines(&format!("#![warn({})]", lint.name()), lint), [2]);
        }
    }
}
