//! `double_comparisons`, `verbose_bit_mask`, `checked_conversions` and `legacy_numeric_constants`.

pub(super) mod spanless;

use super::flow::spanless::Eq;
use super::idioms::resolve::{Ns, std_path};
use super::idioms::{in_const, msrv_allows};
use super::{Place, Sink, any_token};
use crate::tokens::expr_start;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, ArithOp, AstNode, BinaryOp, CmpOp, HasArgList, HasGenericArgs, HasName, LogicOp, Ordering};
use ra_ap_syntax::{NodeOrToken, SyntaxKind, SyntaxNode, SyntaxToken, TextSize};
use spanless::peel;
use std::borrow::Cow;

/// The first Rust that has `TryFrom` (`checked_conversions`).
const TRY_FROM: u32 = 34;
/// The first Rust with the associated constants of the numeric types (`legacy_numeric_constants`).
const NUMERIC_ASSOCIATED_CONSTANTS: u32 = 43;

/// The kinds of node that [`check`] is for.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    matches!(kind, SyntaxKind::BIN_EXPR | SyntaxKind::CALL_EXPR | SyntaxKind::PATH_EXPR | SyntaxKind::USE)
}

/// Run the lints of this file on `node`.
pub(super) fn check(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    use SyntaxKind as K;
    // What these lints look at is written with a sign or a name: where it isn't, there is nothing to find.
    let ident = |wanted: fn(&str) -> bool| any_token(node, |kind, text| kind == K::IDENT as u16 && wanted(text));
    match node.kind() {
        K::BIN_EXPR => {
            let compares = node.green().children().any(|c| {
                matches!(c, NodeOrToken::Token(t) if [K::AMP2, K::PIPE2, K::EQ2, K::NEQ, K::L_ANGLE, K::R_ANGLE, K::LTEQ, K::GTEQ].iter().any(|&k| k as u16 == t.kind().0))
            });
            if let Some(binary) = ast::BinExpr::cast(node.clone()).filter(|_| compares) {
                double_comparisons(&binary, sink);
                verbose_bit_mask(&binary, config, sink);
                checked_conversions(&binary, config, outside, sink);
            }
        }
        K::CALL_EXPR if ident(|text| matches!(text, "max_value" | "min_value")) => legacy_method(node, config, outside, sink),
        K::PATH_EXPR if ident(is_legacy_name) => legacy_constant(node, config, outside, sink),
        SyntaxKind::USE => legacy_import(node, config, outside, sink),
        _ => {}
    }
}

/// Can the token `token`, in a macro's arguments, be part of what a lint of this file finds? It may say yes for nothing: most
/// arguments have nothing and aren't parsed.
pub(super) fn may_matter(token: &SyntaxToken) -> bool {
    use SyntaxKind as K;
    let text = token.text();
    match token.kind() {
        // `||` and `&&` of `double_comparisons` and `checked_conversions`, which are two tokens in a macro's arguments.
        K::PIPE | K::AMP => token.prev_token().is_some_and(|t| t.kind() == token.kind()),
        K::IDENT => {
            matches!(text, "max_value" | "min_value") || (text.starts_with(|c: char| c.is_ascii_uppercase()) && is_legacy_name(text))
        }
        // The mask of `verbose_bit_mask`: a number after a `&`.
        K::INT_NUMBER => std::iter::successors(token.prev_token(), SyntaxToken::prev_token)
            .find(|t| !t.kind().is_trivia())
            .is_some_and(|t| t.kind() == K::AMP),
        _ => false,
    }
}

/// Is `name` the name of a legacy numeric constant?
fn is_legacy_name(name: &str) -> bool {
    matches!(name, "MAX" | "MIN") || FLOAT_CONSTANTS.contains(&name)
}

/// What these lints get wrong, which [`Lint::gap`] says.
pub(crate) fn gap(lint: Lint) -> &'static str {
    const MACROS: &str = "code that a macro writes or in the arguments of a macro that isn't std's";
    match lint {
        Lint::DoubleComparisons => {
            "an operand that clippy finds the same by its type or its value and not by what is written (`x == 1 || x < 1u32`, `x + y` \
             against `y + x`, a computed constant), or that is a macro call or a block with a statement; code that a macro writes or in \
             the arguments of a macro that isn't std's"
        }
        Lint::VerboseBitMask => MACROS,
        Lint::CheckedConversions => {
            "the casted expression is the same twice by what is written, and not by its type or value (as `double_comparisons`); an \
             integer type's name that a glob gives another meaning; a `#[clippy::msrv]` on a `mod` of another file isn't applied in \
             that file; code that a macro that nagz can't expand writes or gets"
        }
        Lint::LegacyNumericConstants => {
            "a path that another crate's re-export or a glob of another crate gives, a name that a glob of another file of the crate may give \
             (`use super::*`), a type alias of an integer (`T::max_value()`), \
             `core::primitive::u8::max_value()`, a name that a `use ::std::..` with a leading `::` renames; a `#[clippy::msrv]` on a \
             `mod` of another file isn't applied in that file; code that a macro that nagz can't expand writes or gets"
        }
        _ => "not ported yet",
    }
}

/// The `clippy.toml` options of these lints.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Options {
    /// `verbose-bit-mask-threshold`: a mask of this many or fewer is left alone.
    pub(crate) verbose_bit_mask_threshold: u64,
}

impl Default for Options {
    fn default() -> Options {
        Options { verbose_bit_mask_threshold: 1 }
    }
}

impl Options {
    /// Read the options of this file from a parsed `clippy.toml`, with an error naming a key of the wrong type.
    pub(crate) fn apply(&mut self, doc: &toml::Table) -> Result<(), String> {
        if let Some(value) = doc.get("verbose-bit-mask-threshold") {
            let count = value.as_integer().and_then(|i| u64::try_from(i).ok());
            self.verbose_bit_mask_threshold = count.ok_or("clippy.toml: verbose-bit-mask-threshold is not a count")?;
        }
        Ok(())
    }
}

/// The value of the integer literal `expr`, perhaps in parentheses: clippy's `LitKind::Int`, which a suffix of a float's
/// doesn't make.
fn int_literal(expr: ast::Expr) -> Option<u128> {
    let ast::Expr::Literal(literal) = peel(expr)? else { return None };
    let ast::LiteralKind::IntNumber(number) = literal.kind() else { return None };
    if number.suffix().is_some_and(|s| s.starts_with('f')) {
        return None;
    }
    number.value().ok()
}

/// A comparison, as clippy's `BinOpKind` has it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Rel {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

fn relation(op: BinaryOp) -> Option<Rel> {
    Some(match op {
        BinaryOp::CmpOp(CmpOp::Eq { negated: false }) => Rel::Eq,
        BinaryOp::CmpOp(CmpOp::Eq { negated: true }) => Rel::Ne,
        BinaryOp::CmpOp(CmpOp::Ord { ordering: Ordering::Less, strict: true }) => Rel::Lt,
        BinaryOp::CmpOp(CmpOp::Ord { ordering: Ordering::Less, strict: false }) => Rel::Le,
        BinaryOp::CmpOp(CmpOp::Ord { ordering: Ordering::Greater, strict: true }) => Rel::Gt,
        BinaryOp::CmpOp(CmpOp::Ord { ordering: Ordering::Greater, strict: false }) => Rel::Ge,
        _ => return None,
    })
}

/// `x == y || x < y`, and the other seven that one comparison says.
fn double_comparisons(binary: &ast::BinExpr, sink: &mut Sink<'_>) {
    let Some(BinaryOp::LogicOp(logic)) = binary.op_kind() else { return };
    let (Some(ast::Expr::BinExpr(left)), Some(ast::Expr::BinExpr(right))) = (binary.lhs().and_then(peel), binary.rhs().and_then(peel))
    else {
        return;
    };
    let (Some(l_rel), Some(r_rel)) = (left.op_kind().and_then(relation), right.op_kind().and_then(relation)) else { return };
    let (Some(ll), Some(lr), Some(rl), Some(rr)) = (left.lhs(), left.rhs(), right.lhs(), right.rhs()) else { return };
    // Each is a comparison of its own, which has no side effect to be the same twice.
    if !(Eq::new(false).expr(&ll, &rl) && Eq::new(false).expr(&lr, &rr)) {
        return;
    }
    let simpler = matches!(
        (logic, l_rel, r_rel),
        (LogicOp::Or, Rel::Eq, Rel::Lt | Rel::Gt)
            | (LogicOp::Or, Rel::Lt | Rel::Gt, Rel::Eq)
            | (LogicOp::Or, Rel::Lt, Rel::Gt)
            | (LogicOp::Or, Rel::Gt, Rel::Lt)
            | (LogicOp::And, Rel::Le, Rel::Ge | Rel::Ne)
            | (LogicOp::And, Rel::Ge, Rel::Le | Rel::Ne)
            | (LogicOp::And, Rel::Ne, Rel::Ge | Rel::Le)
    );
    if simpler {
        sink(Lint::DoubleComparisons, binary.syntax(), expr_start(binary.syntax()), "this binary expression can be simplified".into());
    }
}

/// `x & 0b111 == 0`: a mask of the low bits, more of them than `verbose-bit-mask-threshold`.
fn verbose_bit_mask(binary: &ast::BinExpr, config: &Config, sink: &mut Sink<'_>) {
    if binary.op_kind() != Some(BinaryOp::CmpOp(CmpOp::Eq { negated: false })) {
        return;
    }
    let Some(ast::Expr::BinExpr(mask)) = binary.lhs().and_then(peel) else { return };
    if mask.op_kind() != Some(BinaryOp::ArithOp(ArithOp::BitAnd)) {
        return;
    }
    let (Some(n), Some(0)) = (mask.rhs().and_then(int_literal), binary.rhs().and_then(int_literal)) else { return };
    if n.leading_zeros() == n.count_zeros() && n > u128::from(config.numbers.verbose_bit_mask_threshold) {
        let message = "bit mask could be simplified with a call to `trailing_zeros`";
        sink(Lint::VerboseBitMask, binary.syntax(), expr_start(binary.syntax()), message.into());
    }
}

const UINTS: [&str; 5] = ["u8", "u16", "u32", "u64", "usize"];
const SINTS: [&str; 5] = ["i8", "i16", "i32", "i64", "isize"];
const INTS: [&str; 10] = ["u8", "u16", "u32", "u64", "usize", "i8", "i16", "i32", "i64", "isize"];
/// Every integer type, for the names that `legacy_numeric_constants` knows.
const ALL_INTS: [&str; 12] = ["i8", "i16", "i32", "i64", "i128", "isize", "u8", "u16", "u32", "u64", "u128", "usize"];

/// The kind of conversion that a check is of.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Conversion {
    SignedToUnsigned,
    SignedToSigned,
    FromUnsigned,
}

/// A check of a bound: what it is of, what it casts and what it casts to, when it says.
struct Bound {
    kind: Conversion,
    cast: ast::Expr,
    to: Option<&'static str>,
}

impl Bound {
    fn of(cast: ast::Expr, from: &'static str, to: &'static str) -> Option<Bound> {
        let kind = if UINTS.contains(&from) {
            Conversion::FromUnsigned
        } else if SINTS.contains(&from) {
            if UINTS.contains(&to) {
                Conversion::SignedToUnsigned
            } else if SINTS.contains(&to) {
                Conversion::SignedToSigned
            } else {
                return None;
            }
        } else {
            return None;
        };
        Some(Bound { kind, cast, to: Some(to) })
    }

    /// Do the checks of the two bounds of one range say the same? The same kind, of the same expression, to the same type
    /// when both say one.
    fn matches(&self, other: &Bound) -> bool {
        self.kind == other.kind
            && Eq::new(true).expr(&self.cast, &other.cast)
            && match (self.to, other.to) {
                (Some(l), Some(r)) => l == r,
                _ => true,
            }
    }
}

/// `T::NAME` or `<T>::NAME`, as clippy's `TypeRelative` path to an associated item of a type that is one name: `T` and `NAME`.
fn type_relative(path: &ast::Path) -> Option<(String, String)> {
    let segment = path.segment()?;
    let ast::PathSegmentKind::Name(name) = segment.kind()? else { return None };
    if segment.generic_arg_list().is_some() {
        return None;
    }
    let qualifier = path.qualifier().filter(|q| q.qualifier().is_none())?;
    let first = qualifier.segment()?;
    let ty = match first.kind()? {
        ast::PathSegmentKind::Name(n) if first.generic_arg_list().is_none() && first.coloncolon_token().is_none() => n.text().to_string(),
        ast::PathSegmentKind::Type { type_ref: Some(ast::Type::PathType(t)), trait_ref: None } => {
            let inner = t.path()?;
            let only = inner.qualifier().is_none() && inner.segment()?.generic_arg_list().is_none();
            only.then(|| inner.segment()?.name_ref().map(|n| n.text().to_string()))??
        }
        _ => return None,
    };
    Some((ty, name.text().to_string()))
}

/// The name of the integer type `ty` is, one of `INTS`.
fn int_type(ty: &ast::Type) -> Option<&'static str> {
    let ast::Type::PathType(ty) = ty else { return None };
    let path = ty.path()?;
    let segment = path.segment()?;
    if path.qualifier().is_some() || segment.generic_arg_list().is_some() || segment.coloncolon_token().is_some() {
        return None;
    }
    let name = segment.name_ref()?;
    INTS.iter().find(|c| **c == name.text()).copied()
}

/// `limit as from`, or `from::from(limit)`, where `limit` is `to::MAX` or `to::max_value()` (`func` and `constant`, for
/// a `to` of `types`): what it casts from and what it casts to.
fn types_from_cast(expr: &ast::Expr, types: &[&'static str], func: &str, constant: &str) -> Option<(&'static str, &'static str)> {
    let (limit, from) = match peel(expr.clone())? {
        ast::Expr::CastExpr(cast) => (cast.expr()?, int_type(&cast.ty()?)?),
        ast::Expr::CallExpr(call) => {
            let mut args = call.arg_list()?.args();
            let (limit, None) = (args.next()?, args.next()) else { return None };
            let ast::Expr::PathExpr(callee) = peel(call.expr()?)? else { return None };
            let (ty, name) = type_relative(&callee.path()?)?;
            (limit, INTS.iter().find(|c| **c == ty).filter(|_| name == "from").copied()?)
        }
        _ => return None,
    };
    let named = |path: Option<ast::Path>, wanted: &str| {
        let (ty, name) = type_relative(&path?)?;
        types.iter().find(|c| **c == ty).filter(|_| name == wanted).copied()
    };
    let to = match peel(limit)? {
        ast::Expr::CallExpr(call) => match peel(call.expr()?)? {
            ast::Expr::PathExpr(callee) => named(callee.path(), func)?,
            _ => return None,
        },
        ast::Expr::PathExpr(path) => named(path.path(), constant)?,
        _ => return None,
    };
    Some((from, to))
}

/// `cast <= to::MAX as from`.
fn upper_bound(lt: &ast::Expr, gt: &ast::Expr) -> Option<Bound> {
    let (from, to) = types_from_cast(gt, &INTS, "max_value", "MAX")?;
    Bound::of(lt.clone(), from, to)
}

/// `cast >= 0` or `cast >= to::MIN as from`.
fn lower_bound(lt: &ast::Expr, gt: &ast::Expr) -> Option<Bound> {
    if int_literal(lt.clone()) == Some(0) {
        return Some(Bound { kind: Conversion::SignedToUnsigned, cast: gt.clone(), to: None });
    }
    let (from, to) = types_from_cast(lt, &SINTS, "min_value", "MIN")?;
    Bound::of(gt.clone(), from, to)
}

/// `(lt, gt)` of `lt <= gt` for `lhs <= rhs` and `rhs >= lhs`.
fn le_ge(binary: &ast::BinExpr) -> Option<(ast::Expr, ast::Expr)> {
    let (lhs, rhs) = (binary.lhs().and_then(peel)?, binary.rhs().and_then(peel)?);
    match binary.op_kind()? {
        BinaryOp::CmpOp(CmpOp::Ord { ordering: Ordering::Less, strict: false }) => Some((lhs, rhs)),
        BinaryOp::CmpOp(CmpOp::Ord { ordering: Ordering::Greater, strict: false }) => Some((rhs, lhs)),
        _ => None,
    }
}

/// The type that `binary` checks a cast to, and what it casts: `i32` and `x` for `x <= i32::MAX as u32`.
pub(crate) fn checked_cast(binary: &ast::BinExpr) -> Option<(&'static str, ast::Expr)> {
    let found = match binary.op_kind()? {
        BinaryOp::CmpOp(_) => {
            let (lt, gt) = le_ge(binary)?;
            upper_bound(&lt, &gt).filter(|b| b.kind == Conversion::FromUnsigned)
        }
        BinaryOp::LogicOp(LogicOp::And) => {
            let (ast::Expr::BinExpr(first), ast::Expr::BinExpr(second)) = (binary.lhs().and_then(peel)?, binary.rhs().and_then(peel)?)
            else {
                return None;
            };
            let ((lt1, gt1), (lt2, gt2)) = (le_ge(&first)?, le_ge(&second)?);
            let upper_lower = |lt1: &ast::Expr, gt1: &ast::Expr, lt2: &ast::Expr, gt2: &ast::Expr| {
                let (upper, lower) = (upper_bound(lt1, gt1)?, lower_bound(lt2, gt2)?);
                upper.matches(&lower).then_some(upper)
            };
            upper_lower(&lt1, &gt1, &lt2, &gt2).or_else(|| upper_lower(&lt2, &gt2, &lt1, &gt1))
        }
        _ => return None,
    }?;
    Some((found.to?, found.cast))
}

/// `x <= i32::MAX as u32`, and `x >= 0 && x <= u32::MAX as i64`: `i32::try_from(x).is_ok()`.
fn checked_conversions(binary: &ast::BinExpr, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    // clippy goes by the names of the types: only that of the one whose `MAX` is read can lead elsewhere.
    let Some((limit, _)) = checked_cast(binary) else { return };
    if in_const(binary.syntax(), outside)
        || !msrv_allows(binary.syntax(), outside, config, TRY_FROM)
        || shadowed(binary.syntax(), outside, &[limit], true)
    {
        return;
    }
    sink(Lint::CheckedConversions, binary.syntax(), expr_start(binary.syntax()), "checked cast can be simplified".into());
}

/// Does a scope that `node` is in give another meaning to one of `names`, that a path of one of them could be about: an item
/// or a `use` that has the name? What clippy sees there is a module or a type of the file's own, and none of the
/// primitive. `use std::u32;` is such a module, which `std_module` says whether to count: a path of the primitive that
/// isn't in it (`u32::max_value()`) still names the primitive. So does one of another module of std's by that name (`use std::fmt as u32;`).
fn shadowed(node: &SyntaxNode, outside: Option<&Place<'_>>, names: &[&str], std_module: bool) -> bool {
    let (mut at, mut place) = (node.clone(), outside);
    loop {
        for scope in at.ancestors() {
            match scope.kind() {
                SyntaxKind::STMT_LIST => {
                    if declares(&scope, names, std_module) {
                        return true;
                    }
                }
                // The names of the module are the last of the file's that count.
                SyntaxKind::ITEM_LIST | SyntaxKind::SOURCE_FILE if place.is_none() => return declares(&scope, names, std_module),
                _ => {}
            }
        }
        let Some(p) = place else { return false };
        at = p.call.clone();
        place = p.outside;
    }
}

/// Does std's module `name` have the constants of the number type of that name?
fn has_constants(name: &str) -> bool {
    ALL_INTS.contains(&name) || matches!(name, "f32" | "f64")
}

/// Does `scope`, a block or a module, have an item or a `use` that gives one of `names`?
fn declares(scope: &SyntaxNode, names: &[&str], std_module: bool) -> bool {
    use SyntaxKind as K;
    crate::work::counted(scope.children()).any(|n| match n.kind() {
        K::STRUCT | K::ENUM | K::UNION | K::TRAIT | K::TYPE_ALIAS | K::MODULE => {
            ast::AnyHasName::cast(n).and_then(|n| n.name()).is_some_and(|n| names.contains(&n.text()))
        }
        K::USE => ast::Use::cast(n).and_then(|u| u.use_tree()).is_some_and(|tree| {
            let mut leaves = Vec::new();
            imports(&tree, &[], &mut leaves);
            leaves.iter().any(|l| {
                let of_std = std_of(&l.path).and_then(|p| if let [_, module] = p[..] { Some(module) } else { None });
                let is_std_module = of_std.is_some() && of_std == l.name.as_deref();
                let has_no_numbers = of_std.is_some_and(|m| m.starts_with(|c: char| c.is_ascii_lowercase()) && !has_constants(m));
                l.name.as_deref().is_some_and(|name| names.contains(&name)) && (std_module || !is_std_module) && !has_no_numbers
            })
        }),
        _ => false,
    })
}

/// What a `use` brings in at one of its leaves.
struct Import {
    /// The path as written, without a trailing `self`.
    path: Vec<String>,
    glob: bool,
    /// The name it binds, `_` for none.
    name: Option<String>,
    /// Where the leaf's own path starts: clippy points there.
    at: TextSize,
}

/// How many names the longest path that [`std_of`] is asked for has, and one more for its `self`.
const LONGEST: usize = 4;

/// The leaves of `tree` below `prefix`. A path with more than [`LONGEST`] names before a `{` has only the first and the last of them.
fn imports(tree: &ast::UseTree, prefix: &[String], out: &mut Vec<Import>) {
    let mut path = prefix.to_vec();
    if let Some(own) = tree.path() {
        let mut segments = Vec::new();
        for part in std::iter::successors(Some(own), ast::Path::qualifier) {
            // A `<T>::` is no name.
            let Some(name) = part.segment().and_then(|s| s.name_ref()) else { return };
            segments.push(name.text().to_string());
        }
        path.extend(segments.into_iter().rev());
    }
    if let Some(list) = tree.use_tree_list() {
        // A path with more names than this is none of std's, and only its last may matter: each leaf doesn't get all of a long one.
        if path.len() > LONGEST {
            path.drain(LONGEST..path.len() - 1);
        }
        for inner in list.use_trees() {
            imports(&inner, &path, out);
        }
        return;
    }
    let at = tree.path().map_or_else(|| tree.syntax().text_range().start(), |p| p.syntax().text_range().start());
    let glob = tree.star_token().is_some();
    if path.last().is_some_and(|l| l == "self") {
        path.pop();
    }
    let name = match tree.rename() {
        Some(rename) => Some(rename.name().map_or_else(|| "_".to_string(), |n| n.text().to_string())),
        None if glob => None,
        None => path.last().cloned(),
    };
    out.push(Import { path, glob, name, at });
}

/// `path` with `core` as `std`, when it starts in one of them.
fn std_of(path: &[String]) -> Option<Vec<&str>> {
    let mut out: Vec<&str> = path.iter().map(String::as_str).collect();
    match out.first()? {
        &("std" | "core") => out[0] = "std",
        _ => return None,
    }
    Some(out)
}

/// The names of what `std::f32` and `std::f64` have that is legacy.
const FLOAT_CONSTANTS: [&str; 14] = [
    "DIGITS",
    "EPSILON",
    "INFINITY",
    "MANTISSA_DIGITS",
    "MAX",
    "MAX_10_EXP",
    "MAX_EXP",
    "MIN",
    "MIN_10_EXP",
    "MIN_EXP",
    "MIN_POSITIVE",
    "NAN",
    "NEG_INFINITY",
    "RADIX",
];

/// The module and the name of the legacy numeric constant that `path` is: `std::u32::MAX`, `std::f64::EPSILON`.
fn legacy_const(path: &[String]) -> Option<(String, String)> {
    let [std, module, name] = std_of(path)?[..] else { return None };
    let known = (ALL_INTS.contains(&module) && matches!(name, "MAX" | "MIN"))
        || (matches!(module, "f32" | "f64") && FLOAT_CONSTANTS.contains(&name));
    (std == "std" && known).then(|| (module.to_string(), name.to_string()))
}

/// `use std::u32;`, `use std::u32::*;` and `use std::u32::MAX;`, at each leaf of the tree.
fn legacy_import(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    let Some(tree) = ast::Use::cast(node.clone()).and_then(|u| u.use_tree()) else { return };
    let mut leaves = Vec::new();
    imports(&tree, &[], &mut leaves);
    for leaf in leaves {
        let module = std_of(&leaf.path).is_some_and(|p| matches!(p[..], [_, m] if ALL_INTS.contains(&m)));
        let message = if module {
            "importing legacy numeric constants"
        } else if !leaf.glob && legacy_const(&leaf.path).is_some() {
            "importing a legacy numeric constant"
        } else {
            continue;
        };
        if msrv_allows(node, outside, config, NUMERIC_ASSOCIATED_CONSTANTS) {
            sink(Lint::LegacyNumericConstants, node, leaf.at, message.into());
        }
    }
}

/// What clippy says to do about the import at `at` of the `use` `node`.
pub(crate) fn help_for_legacy_import(node: &SyntaxNode, at: TextSize) -> Option<Cow<'static, str>> {
    let mut leaves = Vec::new();
    imports(&ast::Use::cast(node.clone())?.use_tree()?, &[], &mut leaves);
    let leaf = leaves.into_iter().find(|leaf| leaf.at == at)?;
    if leaf.name.as_deref() == Some("_") {
        return Some("remove this import".into());
    }
    if let Some((module, name)) = legacy_const(&leaf.path) {
        let constant = format!("the associated constant `{module}::{name}`");
        return Some(format!("remove this import and use {constant} from the primitive type instead").into());
    }
    if !leaf.glob {
        return Some("remove this import".into());
    }
    let module = leaf.path.last()?;
    Some(format!("remove this import and use associated constants `{module}::<CONST>` from the primitive type instead").into())
}

/// The module and the name of the constant of std's that the path `node` leads to, when it isn't written as `u32::MAX` already.
pub(crate) fn legacy_constant_at(node: &SyntaxNode, outside: Option<&Place<'_>>) -> Option<(String, String)> {
    let path = ast::PathExpr::cast(node.clone())?.path()?;
    let last = path.segment()?.name_ref()?;
    // The names of the constants, which a path that doesn't end in one is none of.
    if !last.text().chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_') {
        return None;
    }
    let wanted = |p: &[String]| legacy_const(p).is_some();
    let resolved = std_path(&path, Ns::Value, node, outside, &wanted)?;
    let (module, name) = legacy_const(&resolved)?;
    // `u32::MAX` of a `use std::u32;` is what the `use` is reported for.
    let mut segments = std::iter::successors(Some(path.clone()), ast::Path::qualifier).filter_map(|p| p.segment());
    let canonical = path.qualifier().is_some_and(|q| q.qualifier().is_none())
        && segments.all(|s| s.generic_arg_list().is_none())
        && path.segment().and_then(|s| s.name_ref()).is_some_and(|n| n.text() == name.as_str())
        && path.qualifier().and_then(|q| q.segment()?.name_ref()).is_some_and(|n| n.text() == module.as_str());
    (!canonical).then_some((module, name))
}

/// `std::u32::MAX`, and `MAX` or `foo::MAX` for what a `use` made them.
fn legacy_constant(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    if legacy_constant_at(node, outside).is_some() && msrv_allows(node, outside, config, NUMERIC_ASSOCIATED_CONSTANTS) {
        sink(Lint::LegacyNumericConstants, node, expr_start(node), "usage of a legacy numeric constant".into());
    }
}

/// `u32::max_value()` and `u32::min_value()`.
fn legacy_method(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    let Some(call) = ast::CallExpr::cast(node.clone()) else { return };
    if call.arg_list().is_none_or(|l| l.args().next().is_some()) {
        return;
    }
    let Some(ast::Expr::PathExpr(callee)) = call.expr().and_then(peel) else { return };
    let Some((ty, name)) = callee.path().as_ref().and_then(type_relative) else { return };
    if !matches!(name.as_str(), "max_value" | "min_value") || !ALL_INTS.contains(&ty.as_str()) {
        return;
    }
    if !msrv_allows(node, outside, config, NUMERIC_ASSOCIATED_CONSTANTS) || shadowed(node, outside, &[ty.as_str()], false) {
        return;
    }
    sink(Lint::LegacyNumericConstants, node, expr_start(node), "usage of a legacy numeric method".into());
}

#[cfg(test)]
mod tests {
    use super::super::tests::{found, places};
    use crate::{Config, Level, Lint, lint_source};

    #[test]
    fn a_comparison_said_twice_is_double_comparisons() {
        // The places are clippy 0.1.100's (2026-12-20): the parentheses around the expression are part of it.
        let text = "fn f(x: u32, y: u32, b: [u32; 2]) {\n let _ = (x == y || x < y);\n let _ = (x < y) || (x > y);\n let _ = x != y && x <= y;\n let _ = x >= y && x != y;\n let _ = b[0] == x as u32 || b[0] < x as u32;\n let _ = x == 1 || x < 0x1;\n let _ = 1 + y == x || y + 1 < x;\n}";
        assert_eq!(places(Lint::DoubleComparisons, text), [(2, 10), (3, 10), (4, 10), (5, 10), (6, 10), (7, 10), (8, 10)]);
        assert_eq!(found(Lint::DoubleComparisons, text)[0].2, "this binary expression can be simplified");
    }

    #[test]
    fn double_comparisons_wants_the_same_sides_without_side_effects() {
        for text in [
            "x == y || y > x",
            "x <= y && y <= x",
            "x == y && x < y",
            "x == y || x < y + 0",
            "f(x) == y || f(x) < y",
            "x.f() == y || x.f() < y",
            "x == y || x < 1",
            "x == 1 || x < 1u32",
            "x == m!(y) || x < m!(y)",
            "a = 1 == y || x < y",
        ] {
            assert_eq!(places(Lint::DoubleComparisons, &format!("fn f() {{ let _ = {text}; }}")), [], "{text}");
        }
        assert_eq!(places(Lint::DoubleComparisons, "fn f() { let _ = x == y || x < y || z; }").len(), 1);
        assert_eq!(places(Lint::DoubleComparisons, "fn f() { assert!(x == y || x < y); }").len(), 1);
    }

    #[test]
    fn a_mask_of_low_bits_is_verbose() {
        // clippy 0.1.100 (2026-12-20).
        let text = "fn f(x: u32) {\n let _ = (x & 0b11) == 0;\n let _ = x & 0b1 == 0;\n let _ = x & 0b101 == 0;\n let _ = x & (0xF) == 0;\n let _ = x & 0xF != 0;\n let _ = 0 == x & 0xF;\n let _ = x & 0xFF == 1;\n let _ = x & 0xFFFF_FFFF == 0u32;\n let _ = x & 0b11 == 0.0;\n}";
        assert_eq!(places(Lint::VerboseBitMask, text), [(2, 10), (5, 10), (9, 10)]);
        assert_eq!(found(Lint::VerboseBitMask, text)[0].2, "bit mask could be simplified with a call to `trailing_zeros`");
    }

    #[test]
    fn the_threshold_is_the_one_in_clippy_toml() {
        let run = |toml: &str| {
            let mut config = Config::default();
            for &other in Lint::ALL {
                config.set(other, Level::Allow);
            }
            config.set(Lint::VerboseBitMask, Level::Warn);
            config.apply_clippy_toml(toml).expect("a clippy.toml");
            lint_source("fn f(x: u32) { let _ = x & 0b11 == 0; let _ = x & 0b1111 == 0; }", &config).len()
        };
        assert_eq!(run(""), 2);
        assert_eq!(run("verbose-bit-mask-threshold = 3"), 1);
        assert_eq!(run("verbose-bit-mask-threshold = 15"), 0);
        let mut config = Config::default();
        assert!(config.apply_clippy_toml("verbose-bit-mask-threshold = \"a\"").is_err());
        assert!(config.apply_clippy_toml("verbose-bit-mask-threshold = -1").is_err());
    }

    #[test]
    fn a_checked_cast_is_try_from() {
        // clippy 0.1.100 (2026-12-20).
        let fires = [
            "x <= (i32::MAX as u32)",
            "i32::MAX as u32 >= x",
            "x <= u8::MAX as u32",
            "x <= u32::from(u8::MAX)",
            "x <= u32::from(u8::max_value())",
            "a <= i64::from(i32::MAX) && a >= i64::from(i32::MIN)",
            "a >= 0 && a <= u32::MAX as i64",
            "a <= u32::MAX as i64 && a >= 0",
            "0 <= a && u32::MAX as i64 >= a",
            "a <= i32::MAX as i64 && a >= i32::MIN as i64",
            "x <= <i32>::MAX as u32",
            "x <= i32::max_value() as u32",
            "a <= u32::MAX as i64 && a >= 0i64",
            "g(1) <= i32::MAX as u32",
            "c <= i16::MAX as i32 && c >= i16::MIN as i32",
        ];
        for text in fires {
            let at = format!("fn f() {{ let _ = {text}; }}");
            assert_eq!(places(Lint::CheckedConversions, &at), [(1, 18)], "{text}");
        }
        let quiet = [
            "a <= u32::MAX as i64 && a >= i32::MIN as i64",
            "a >= 0 && a < u32::MAX as i64",
            "x <= std::i32::MAX as u32",
            "c <= i32::MAX as i32",
            "c <= i16::MAX as i32 && c >= -5",
            "c > 0 && c <= u8::MAX as i32",
            "a >= 0 && c <= u32::MAX as i64",
            "x <= u128::MAX as u128",
        ];
        for text in quiet {
            assert_eq!(places(Lint::CheckedConversions, &format!("fn f() {{ let _ = {text}; }}")), [], "{text}");
        }
        let text = "fn f() { let _ = c >= 0 && c <= u8::MAX as i32 && c > 3; }";
        assert_eq!(places(Lint::CheckedConversions, text), [(1, 18)]);
        assert_eq!(found(Lint::CheckedConversions, text)[0].2, "checked cast can be simplified");
    }

    #[test]
    fn a_checked_cast_is_left_in_const_code_and_by_an_old_msrv() {
        let quiet = |text: &str| places(Lint::CheckedConversions, text).is_empty();
        assert!(quiet("const fn k(x: u32) -> bool { x <= i32::MAX as u32 }"));
        assert!(quiet("const K: bool = 1 <= i32::MAX as u32;"));
        assert!(!quiet("fn k(x: u32) -> bool { x <= i32::MAX as u32 }"));
        assert!(quiet("#[clippy::msrv = \"1.33\"] fn k(x: u32) -> bool { x <= i32::MAX as u32 }"));
        assert!(!quiet("#[clippy::msrv = \"1.34\"] fn k(x: u32) -> bool { x <= i32::MAX as u32 }"));
        // A name that a `use` or an item of the file gives another meaning.
        assert!(quiet("use a::i32; fn k(x: u32) -> bool { x <= i32::MAX as u32 }"));
        assert!(quiet("struct i32; fn k(x: u32) -> bool { x <= i32::MAX as u32 }"));
        // clippy takes the other names as they are written, and a module of std's without the constants hides no type.
        assert!(!quiet("use std::fmt as u8; fn k(x: u32) -> bool { x <= i32::MAX as u32 }"));
        assert!(!quiet("use std::fmt as i32; fn k(x: u32) -> bool { x <= i32::MAX as u32 }"));
        assert!(!quiet("use std::u32; fn k(x: u32) -> bool { x <= i32::MAX as u32 }"));
        assert!(quiet("use std::{i32, u32}; fn k(x: u32) -> bool { x <= i32::MAX as u32 }"));
        // The module `std::u32` is what `u32::MAX` is in the scope of its `use`, and not in another.
        assert!(quiet("use std::u32; fn k(x: u64) -> bool { x <= u32::MAX as u64 }"));
        assert!(quiet("fn k(x: u64) -> bool { use std::u32; x <= u32::MAX as u64 }"));
        assert!(!quiet("mod m { use std::u32; } fn k(x: u64) -> bool { x <= u32::MAX as u64 }"));
        assert!(!quiet("mod m { pub struct i32; } fn k(x: u32) -> bool { x <= i32::MAX as u32 }"));
    }

    #[test]
    fn legacy_numeric_constants_are_found_where_clippy_finds_them() {
        // The places and messages are clippy 0.1.100's (2026-12-20).
        let text = "\
mod a { use std::u32; }
mod b { use std::u32::MAX; fn f() -> u32 { MAX } }
mod c { use std::{u32, f64::EPSILON, i8::{self, MIN}}; }
mod d { use std::u32::*; fn f() -> u32 { MAX } }
mod e { use std::u32 as _; }
mod f { use std::u32 as foo; fn f() -> u32 { foo::MAX } }
mod g { pub use core::u8; use core::f64::consts::PI; use std::f32::consts; use std::f64; }
mod h { use std::{u16::MAX as M, f32}; }
mod j { use std::i64::{self}; }
mod k { fn f() { use std::i64::MIN; let a = MIN; let b = i64::MIN; } }
";
        let want = [
            (1, 13, "importing legacy numeric constants"),
            (2, 13, "importing a legacy numeric constant"),
            (2, 44, "usage of a legacy numeric constant"),
            (3, 19, "importing legacy numeric constants"),
            (3, 24, "importing a legacy numeric constant"),
            (3, 43, "importing legacy numeric constants"),
            (3, 49, "importing a legacy numeric constant"),
            (4, 13, "importing legacy numeric constants"),
            (4, 42, "usage of a legacy numeric constant"),
            (5, 13, "importing legacy numeric constants"),
            (6, 13, "importing legacy numeric constants"),
            (6, 46, "usage of a legacy numeric constant"),
            (7, 17, "importing legacy numeric constants"),
            (8, 19, "importing a legacy numeric constant"),
            (9, 24, "importing legacy numeric constants"),
            (10, 22, "importing a legacy numeric constant"),
            (10, 45, "usage of a legacy numeric constant"),
        ];
        let got = found(Lint::LegacyNumericConstants, text);
        let got: Vec<_> = got.iter().map(|(l, c, m)| (*l, *c, m.as_str())).collect();
        assert_eq!(got, want);
    }

    #[test]
    fn a_path_in_std_is_legacy_and_the_type_s_own_is_not() {
        let text = "\
mod l { use std::u32; fn f() { let a = u32::MAX; let b = u32::max_value(); let c = <u32>::min_value(); let d = u32::MIN; } }
mod m { fn f() { let a = core::f64::EPSILON; let b = ::std::f32::NAN; let c = std::f64::consts::PI; let d = std::usize::MAX; } }
mod n { fn f() { let a = <u64>::max_value(); let c = (u32::max_value)(); let e = u32::max_value; let g = u32::max_value(1); } }
mod o { fn f(x: u32) { println!(\"{}\", std::u32::MAX); assert_eq!(x, std::u8::MAX as u32); matches!(x, std::u32::MAX); } }
";
        let want = [
            (1, 13, "importing legacy numeric constants"),
            (1, 58, "usage of a legacy numeric method"),
            (1, 84, "usage of a legacy numeric method"),
            (2, 26, "usage of a legacy numeric constant"),
            (2, 54, "usage of a legacy numeric constant"),
            (2, 109, "usage of a legacy numeric constant"),
            (3, 26, "usage of a legacy numeric method"),
            (3, 54, "usage of a legacy numeric method"),
            (4, 39, "usage of a legacy numeric constant"),
            (4, 69, "usage of a legacy numeric constant"),
        ];
        let got = found(Lint::LegacyNumericConstants, text);
        let got: Vec<_> = got.iter().map(|(l, c, m)| (*l, *c, m.as_str())).collect();
        assert_eq!(got, want);
    }

    #[test]
    fn legacy_numeric_constants_needs_the_msrv_and_a_name_that_is_std_s() {
        let quiet = |text: &str| places(Lint::LegacyNumericConstants, text).is_empty();
        assert!(quiet("#[clippy::msrv = \"1.42\"] fn f() { let a = std::u32::MAX; let b = u32::max_value(); }"));
        assert!(!quiet("#[clippy::msrv = \"1.43\"] fn f() { let a = std::u32::MAX; }"));
        assert!(quiet("#[clippy::msrv = \"1.42\"] use std::u32;"));
        // A name that something else could give isn't known to be std's.
        assert!(quiet("mod std { pub mod u32 { pub const MAX: u32 = 1; } } use self::std::u32::MAX; fn f() { let a = MAX; }"));
        assert!(quiet("fn f(MAX: u32) { let a = MAX; }"));
        assert!(quiet("const MAX: u32 = 1; fn f() { let a = MAX; }"));
        assert!(quiet("struct u32; fn f() { let a = u32::max_value(); }"));
        assert!(quiet("fn f() { struct u32; let a = u32::max_value(); }"));
        // Another module's name isn't this one's, and the module `std::u32` is no other meaning of the primitive's.
        assert!(!quiet("mod m { pub mod u32 {} } fn f() { let a = u32::max_value(); }"));
        assert!(!quiet("use std::u32; fn f() { let a = u32::max_value(); }"));
        assert!(quiet("use std::f64::consts::PI; fn f() { let a = PI; let b = std::f64::consts::E; }"));
    }
}
