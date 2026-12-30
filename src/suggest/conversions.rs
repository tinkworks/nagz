//! `From` in the place of an `Into`, for `from_over_into`.

use super::{Applicability, At, Edit, Suggestion, edit, span, sure};
use crate::source::{is_builtin, own_attrs};
use crate::syntax::impls::{Heads, gives_from, heads_of, type_name};
use crate::syntax::{Name, bare, resolve, segments};
use ra_ap_syntax::ast::{self, AstNode, HasGenericArgs, HasGenericParams, HasName};
use ra_ap_syntax::{NodeOrToken, SyntaxKind, SyntaxNode, SyntaxToken, TextRange, TextSize, WalkEvent};

const OF_FOREIGN: &str = "`impl From<Local> for Foreign` is allowed by the orphan rules, for more information see\n\
                          https://doc.rust-lang.org/reference/items/implementations.html#trait-implementation-coherence";

/// The macros of std's that have what they are given once, as an expression: clippy sees a `self` there where it is written.
const PLAIN_MACROS: &[&str] = &[
    "assert",
    "assert_eq",
    "assert_ne",
    "debug_assert",
    "debug_assert_eq",
    "debug_assert_ne",
    "eprint",
    "eprintln",
    "format",
    "format_args",
    "matches",
    "panic",
    "print",
    "println",
    "todo",
    "unimplemented",
    "unreachable",
    "vec",
];

/// Those of them whose first argument is a format string.
const FORMATS: &[&str] =
    &["eprint", "eprintln", "format", "format_args", "panic", "print", "println", "todo", "unimplemented", "unreachable"];

/// The `impl` the other way round. What clippy says without an edit goes before it, or is all there is.
pub(super) fn from(at: &At<'_>) -> Option<Suggestion> {
    let imp = ast::Impl::cast(at.node.clone())?;
    let (of_trait, self_ty) = (imp.trait_()?, imp.self_ty()?);
    let ast::Type::PathType(of_trait) = of_trait else { return None };
    let of_trait = of_trait.path()?;
    let segment = of_trait.segment()?;
    let ast::GenericArg::TypeArg(target) = segment.generic_arg_list()?.generic_args().next()? else { return None };
    let target = target.ty()?;
    let is_foreign = is_foreign(&target);
    let mut before: Vec<_> = (is_foreign == Some(true)).then(|| OF_FOREIGN.into()).into_iter().collect();
    let help = format!("replace the `Into` implementation with `From<{}>`", type_name(&self_ty)?);
    // Clippy has no edit for a target with a `Self` in it, nor for a body with the name that the edit gives.
    match edits(at, &imp, &segment, (&target, &self_ty)) {
        Edits::Some(edits) => {
            let suggestion = sure(help, edits)?;
            Some(Suggestion { before, ..suggestion })
        }
        // What it says before that isn't known then.
        Edits::Clippys if is_foreign.is_some() => {
            before.push(help.into());
            let said = Suggestion::said(before)?;
            Some(Suggestion { applicability: Applicability::Unspecified, ..said })
        }
        Edits::Clippys | Edits::Unknown => None,
    }
}

enum Edits {
    Some(Vec<Edit>),
    /// Clippy has none.
    Clippys,
    /// Clippy may have some, which may not be what the code needs.
    Unknown,
}

fn edits(at: &At<'_>, imp: &ast::Impl, segment: &ast::PathSegment, (target, self_ty): (&ast::Type, &ast::Type)) -> Edits {
    if tokens(target.syntax()).any(|t| t.kind() == SyntaxKind::SELF_TYPE_KW) {
        return Edits::Clippys;
    }
    let found = || {
        let function = imp.assoc_item_list()?.assoc_items().find_map(|i| if let ast::AssocItem::Fn(f) = i { Some(f) } else { None })?;
        let body = function.body()?;
        let parameter = function.param_list()?.self_param()?;
        let name = segment.name_ref()?;
        let is_written_as = |ty: &ast::Type| !matches!(ty, ast::Type::ParenType(_));
        // `m::Into` is `m::From` after it, which is there in std alone.
        let has_from = if segment.parent_path().qualifier().is_some() { bare(name.text()) == "Into" } else { gives_from(imp) };
        // What stands for the type in a bound would be the other type.
        let clauses = [imp.where_clause(), function.where_clause()].into_iter().flatten().map(|w| w.syntax().clone());
        let mut bounds = clauses.chain(imp.generic_param_list().map(|l| l.syntax().clone()));
        let bounds_self = bounds.any(|b| tokens(&b).any(|t| t.kind() == SyntaxKind::SELF_TYPE_KW));
        let is_plain = own_attrs(function.syntax()).all(|a| is_builtin(&a) && !a.starts_with("cfg"));
        // `impl<T> From<S> for T` is no `impl` that a crate may have.
        if !is_written_as(target)
            || !is_written_as(self_ty)
            || !has_from
            || bounds_self
            || !is_plain
            || heads_of(target) == Heads::Parameter
        {
            return None;
        }
        let in_body = in_body(body.syntax(), at.text)?;
        let from = at.source(self_ty.syntax().text_range());
        let word = tokens(parameter.syntax()).find(|t| t.kind() == SyntaxKind::SELF_KW)?.text_range();
        let of_parameter = span(word.start(), parameter.ty().map_or(word.end(), |ty| ty.syntax().text_range().end()))?;
        let mut edits = vec![
            edit(name.syntax().text_range(), "From"),
            edit(target.syntax().text_range(), from),
            edit(self_ty.syntax().text_range(), at.source(target.syntax().text_range())),
            edit(function.name()?.syntax().text_range(), "from"),
            edit(of_parameter, format!("val: {from}")),
        ];
        edits.extend(function.ret_type().and_then(|r| r.ty()).map(|ty| edit(ty.syntax().text_range(), "Self")));
        Some((in_body, from, edits))
    };
    let Some((in_body, from, mut edits)) = found() else { return Edits::Unknown };
    let InBody::Uses { types, values } = in_body else { return Edits::Clippys };
    let is_path = matches!(self_ty, ast::Type::PathType(_));
    if !types.is_empty() && !is_path {
        return Edits::Clippys;
    }
    // `S<u8>(1)` isn't Rust.
    if from.contains('<') && !types.iter().all(is_in_a_type) {
        return Edits::Unknown;
    }
    edits.extend(types.iter().map(|t| edit(t.text_range(), from)));
    edits.extend(values.into_iter().map(|at| edit(at, "val")));
    Edits::Some(edits)
}

/// Is what `impl From<..> for target` would be for of another crate? `None` where the file doesn't say.
fn is_foreign(target: &ast::Type) -> Option<bool> {
    let mut target = target.clone();
    while let ast::Type::RefType(inner) = &target {
        target = inner.ty()?;
    }
    let ast::Type::PathType(ty) = &target else { return Some(true) };
    let path = ty.path()?;
    let names = segments(&path)?;
    match heads_of(&target) {
        Heads::Parameter | Heads::Own => return Some(false),
        Heads::Primitive => return Some(true),
        Heads::Other => {}
    }
    match resolve(&path) {
        Name::Foreign(at) if matches!(at.first().map(String::as_str), Some("std" | "core" | "alloc")) => Some(true),
        _ if names[0] == "crate" => Some(false),
        _ => None,
    }
}

/// What a body has that the edit is about.
enum InBody {
    /// The name that the parameter gets.
    Val,
    /// Where it says `Self` and `self`.
    Uses { types: Vec<SyntaxToken>, values: Vec<TextRange> },
}

/// `None` for a body with a macro that may do something else with them, or with code that a build may lack, where clippy's edit isn't made.
fn in_body(body: &SyntaxNode, text: &str) -> Option<InBody> {
    let (mut types, mut values, mut has_val) = (Vec::new(), Vec::new(), false);
    let mut walk = body.preorder_with_tokens();
    while let Some(event) = walk.next() {
        let WalkEvent::Enter(element) = event else { continue };
        match element {
            NodeOrToken::Node(node) if node.kind() == SyntaxKind::MACRO_CALL => {
                in_macro(&ast::MacroCall::cast(node)?, text, (&mut types, &mut values))?;
                walk.skip_subtree();
            }
            NodeOrToken::Node(node) if node.kind() == SyntaxKind::ATTR => {
                if tokens(&node).any(|t| t.text().starts_with("cfg")) {
                    return None;
                }
                walk.skip_subtree();
            }
            // An item has no `self` of what is around it.
            NodeOrToken::Node(node) if ast::Item::can_cast(node.kind()) => walk.skip_subtree(),
            NodeOrToken::Node(_) => {}
            NodeOrToken::Token(token) => match token.kind() {
                SyntaxKind::SELF_TYPE_KW => types.push(token),
                // Clippy has an edit for the module too, which no code compiles with.
                SyntaxKind::SELF_KW if starts_a_path(&token) => return None,
                SyntaxKind::SELF_KW => values.push(token.text_range()),
                SyntaxKind::IDENT => has_val |= bare(token.text()) == "val",
                _ => {}
            },
        }
    }
    Some(if has_val { InBody::Val } else { InBody::Uses { types, values } })
}

/// What the arguments of a macro of [`PLAIN_MACROS`] have.
fn in_macro(call: &ast::MacroCall, text: &str, (types, values): (&mut Vec<SyntaxToken>, &mut Vec<TextRange>)) -> Option<()> {
    let is_plain = |name: &str| PLAIN_MACROS.contains(&name) && !text.contains(&format!("macro_rules! {name}"));
    let path = segments(&call.path()?)?;
    let is_std = match path.as_slice() {
        [name] => is_plain(name),
        [krate, name] => matches!(krate.as_str(), "std" | "core") && is_plain(name),
        _ => false,
    };
    if !is_std {
        return None;
    }
    let all: Vec<SyntaxToken> = tokens(call.token_tree()?.syntax()).filter(|t| !t.kind().is_trivia()).collect();
    for (i, token) in all.iter().enumerate() {
        match token.kind() {
            SyntaxKind::SELF_TYPE_KW => types.push(token.clone()),
            SyntaxKind::SELF_KW if starts_a_path(token) => return None,
            SyntaxKind::SELF_KW => values.push(token.text_range()),
            // It may be the name of an argument, which clippy doesn't see.
            SyntaxKind::IDENT if bare(token.text()) == "val" => return None,
            SyntaxKind::IDENT => {
                let calls = all.get(i + 1).is_some_and(|t| t.kind() == SyntaxKind::BANG)
                    && all.get(i + 2).is_some_and(|t| matches!(t.kind(), SyntaxKind::L_PAREN | SyntaxKind::L_BRACK | SyntaxKind::L_CURLY));
                if calls && !is_plain(token.text()) {
                    return None;
                }
            }
            kind if kind.is_literal() && token.text().contains('{') && ["self", "val"].iter().any(|n| token.text().contains(n)) => {
                // The first is after the bracket.
                if i != 1 || !FORMATS.contains(&path.last()?.as_str()) {
                    return None;
                }
                values.extend(in_format(token)?);
            }
            _ => {}
        }
    }
    Some(())
}

/// Where the format string `text` has a `{self}`; `None` when it has the word, or `val`, in another way.
fn in_format(text: &SyntaxToken) -> Option<Vec<TextRange>> {
    const WORD: &str = "self";
    let (start, text) = (text.text_range().start(), text.text());
    if text.contains("val") || text.contains(['\\', '$']) || text.contains("{{") {
        return None;
    }
    let is_named = |at: usize| text[..at].ends_with('{') && text[at + WORD.len()..].starts_with(['}', ':']);
    let place = |at: usize| Some(TextRange::at(start + TextSize::try_from(at).ok()?, TextSize::of(WORD)));
    text.match_indices(WORD).map(|(at, _)| is_named(at).then(|| place(at)).flatten()).collect()
}

/// Is `word` the `self` of `self::f`, which is the module?
fn starts_a_path(word: &SyntaxToken) -> bool {
    let after = std::iter::successors(word.next_token(), SyntaxToken::next_token).find(|t| !t.kind().is_trivia());
    after.is_some_and(|t| matches!(t.kind(), SyntaxKind::COLON | SyntaxKind::COLON2))
}

/// Is `word`, a `Self`, a type or the start of the path of one, and no value or pattern?
fn is_in_a_type(word: &SyntaxToken) -> bool {
    let paths = word.parent_ancestors().skip_while(|n| n.kind() != SyntaxKind::PATH);
    paths
        .into_iter()
        .find(|n| n.kind() != SyntaxKind::PATH && n.kind() != SyntaxKind::PATH_SEGMENT)
        .is_some_and(|n| n.kind() == SyntaxKind::PATH_TYPE)
}

fn tokens(node: &SyntaxNode) -> impl Iterator<Item = SyntaxToken> {
    node.descendants_with_tokens().filter_map(NodeOrToken::into_token)
}
