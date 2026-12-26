//! The help that clippy gives without an edit: what to do about a finding, for a person. Where a finding has an edit too, clippy says it first.

use super::{At, Suggestion};
use crate::Lint;
use crate::diagnostic::HELP;
use crate::source::{head_start, is_builtin, own_attrs};
use ra_ap_syntax::ast::{self, AstNode, HasAttrs, HasGenericArgs};
use ra_ap_syntax::{SyntaxKind, SyntaxToken};
use std::borrow::Cow;

type Help = Cow<'static, str>;

/// The lints whose findings have only that, each with what it is worked out from in [`of`].
pub(super) const ALONE: &[Lint] = &[
    Lint::AllowAttributesWithoutReason,
    Lint::ApproxConstant,
    Lint::BlanketClippyRestrictionLints,
    Lint::BoxCollection,
    Lint::CognitiveComplexity,
    Lint::DecimalBitwiseOperands,
    Lint::DuplicateMod,
    Lint::DuplicatedAttributes,
    Lint::ElseIfWithoutElse,
    Lint::EmptyDocs,
    Lint::EmptyLoop,
    Lint::EnumVariantNames,
    Lint::ExcessiveNesting,
    Lint::FieldScopedVisibilityModifiers,
    Lint::FnParamsExcessiveBools,
    Lint::IgnoreWithoutReason,
    Lint::ImplHashBorrowWithStrAndBytes,
    Lint::IndexingSlicing,
    Lint::InherentToString,
    Lint::InherentToStringShadowDisplay,
    Lint::Linkedlist,
    Lint::MacroMetavarsInUnsafe,
    Lint::MainRecursion,
    Lint::ManualNoopWaker,
    Lint::MixedCaseHexLiterals,
    Lint::OptionEnvUnwrap,
    Lint::OptionOption,
    Lint::PanicInResultFn,
    Lint::PartialPubFields,
    Lint::PermissionsSetReadonlyFalse,
    Lint::PubUnderscoreFields,
    Lint::PubUse,
    Lint::ReprPackedWithoutAbi,
    Lint::SingleCharLifetimeNames,
    Lint::StructExcessiveBools,
    Lint::StructFieldNames,
    Lint::SuspiciousUnaryOpFormatting,
    Lint::ToStringTraitImpl,
    Lint::UndocumentedUnsafeBlocks,
    Lint::UnneededFieldPattern,
    Lint::UnusedAsync,
    Lint::UnusedSelf,
    Lint::UnwrapUsed,
];

/// The help for the finding at `at`: none where clippy has none, or where the file doesn't say what it is.
pub(super) fn of(lint: Lint, at: &At<'_>) -> Vec<Help> {
    let always = always(lint);
    if !always.is_empty() {
        return always.iter().map(|&help| help.into()).collect();
    }
    let one = match lint {
        Lint::BoxCollection => boxed(at.said),
        Lint::DecimalBitwiseOperands => at.token().and_then(|number| crate::syntax::in_other_bases(number.text())),
        Lint::DocLazyContinuation => Some(if at.said.contains("quote") {
            "if this not intended to be a quote at all, escape it with `\\>`".into()
        } else {
            "if this is supposed to be its own paragraph, add a blank line".into()
        }),
        Lint::DocMarkdown => (at.said == "backticks are unbalanced").then(|| "a backtick may be missing a pair".into()),
        // Clippy says something else in a crate with `no_std`, and which of a package's crates has it isn't at hand.
        Lint::EmptyLoop => (!at.config.names_no_std && !at.text.contains("no_std"))
            .then(|| "you should either use `panic!()` or add `std::thread::sleep(..);` to the loop body".into()),
        Lint::EnumVariantNames => {
            affix(at.said).map(|which| format!("remove the {which}es and use full paths to the variants instead of glob imports").into())
        }
        Lint::ExtraUnusedTypeParameters => {
            super::signatures::has_a_where_bound(at).then(|| super::signatures::remove_unused(at.said).into())
        }
        Lint::FourForwardSlashes => super::texts::slashes_with_a_bare_return(at).map(Into::into),
        Lint::IndexingSlicing => indexed(at).map(Into::into),
        Lint::InherentToString => type_with_method(at).map(|ty| format!("implement trait `Display` for type `{ty}` instead").into()),
        Lint::InherentToStringShadowDisplay => type_with_method(at).map(|ty| format!("remove the inherent method from type `{ty}`").into()),
        Lint::InvisibleCharacters | Lint::NonAsciiLiteral => at
            .token()
            .is_some_and(|t| t.kind() == SyntaxKind::STRING && t.text().starts_with('r'))
            .then(|| "use a normal string literal instead of a raw one to escape the character".into()),
        Lint::LegacyNumericConstants => crate::syntax::help_for_legacy_import(at.node, at.start),
        Lint::ManualNonExhaustive => match at.node.kind() {
            SyntaxKind::STRUCT => Some("remove this field".into()),
            SyntaxKind::ENUM => Some("remove this variant".into()),
            _ => None,
        },
        Lint::MixedCaseHexLiterals => at.token().and_then(|number| crate::syntax::in_one_case(number.text())),
        Lint::MustUseUnit => is_must_use_beside_others(at).then(|| "remove `must_use`".into()),
        Lint::OptionOption => inner_option(at),
        Lint::PartialPubFields => field_to_change(at).map(Into::into),
        // One in a list of a `use`, which clippy has no edit for.
        Lint::SingleComponentPathImports => {
            (at.node.kind() == SyntaxKind::USE && at.start != head_start(at.node)).then(|| "remove this import".into())
        }
        Lint::StructFieldNames => affix(at.said).map(|which| format!("remove the {which}es").into()),
        Lint::SuspiciousUnaryOpFormatting => spaced(at.said),
        Lint::UnneededFieldPattern => without_wildcards(at),
        _ => None,
    };
    one.into_iter().collect()
}

/// The type whose `impl` has the method that the finding is on.
fn type_with_method(at: &At<'_>) -> Option<String> {
    let imp = at.node.ancestors().find_map(ast::Impl::cast)?;
    crate::syntax::impls::type_name(&imp.self_ty()?)
}

/// The help that every finding of `lint` has, whatever it is on.
fn always(lint: Lint) -> &'static [&'static str] {
    match lint {
        Lint::AllowAttributesWithoutReason => &["try adding a reason at the end with `, reason = \"..\"`"],
        Lint::ApproxConstant => &["consider using the constant directly"],
        Lint::AwaitHoldingLock => {
            &["consider using an async-aware `Mutex` type or ensuring the `MutexGuard` is dropped before calling `await`"]
        }
        Lint::AwaitHoldingRefcellRef => &["ensure the reference is dropped before calling `await`"],
        Lint::BlanketClippyRestrictionLints => &["enable the restriction lints you need individually"],
        Lint::CognitiveComplexity => &["you could split it up into multiple smaller functions"],
        Lint::DocCommentDoubleSpaceLinebreaks => &["replace this double space with a backslash: `\\`"],
        Lint::DocNestedRefdefs => &["link definitions are not shown in rendered documentation"],
        Lint::DuplicateMod => &["replace all but one `mod` item with `use` items"],
        Lint::DuplicatedAttributes => &["remove this attribute"],
        Lint::ElseIfWithoutElse => &["add an `else` block here"],
        Lint::EmptyDocs => &["consider removing or filling it"],
        Lint::ExcessiveNesting => &["try refactoring your code to minimize nesting"],
        Lint::FieldScopedVisibilityModifiers => &["consider making the field private and adding a scoped visibility method for it"],
        Lint::FnParamsExcessiveBools => &["consider refactoring bools into two-variant enums"],
        Lint::IgnoreWithoutReason => &["add a reason with `= \"..\"`"],
        Lint::ImplHashBorrowWithStrAndBytes => &[
            "consider either removing one of the  `Borrow` implementations (`Borrow<str>` or `Borrow<[u8]>`) ...",
            "... or not implementing `Hash` for this type",
        ],
        Lint::Linkedlist => &["a `VecDeque` might work"],
        Lint::MacroMetavarsInUnsafe => &[
            "consider expanding any metavariables outside of this block, e.g. by storing them in a variable",
            "... or also expand referenced metavariables in a safe context to require an unsafe block at callsite",
        ],
        Lint::MainRecursion => &["consider using another function for this recursion"],
        Lint::ManualNoopWaker => &["use `std::task::Waker::noop()` instead"],
        Lint::OptionEnvUnwrap => &["consider using the `env!` macro instead"],
        Lint::PanicInResultFn => &[
            "`panic!()` or assertions should not be used in a function that returns `Result` as `Result` is expected to return an error instead of crashing",
        ],
        Lint::PermissionsSetReadonlyFalse => &[
            "you can set the desired permissions using `PermissionsExt`. For more information, see\nhttps://doc.rust-lang.org/std/os/unix/fs/trait.PermissionsExt.html",
        ],
        Lint::PubUnderscoreFields => &["consider removing the underscore, or making the field private"],
        Lint::PubUse => &["move the exported item to a public module instead"],
        Lint::ReprPackedWithoutAbi => &["qualify the desired ABI explicitly via `#[repr(C, packed)]` or `#[repr(Rust, packed)]`"],
        Lint::SingleCharLifetimeNames => &["use a more informative name"],
        Lint::StructExcessiveBools => &["consider using a state machine or refactoring bools into two-variant enums"],
        Lint::SuspiciousOpenOptions => &[
            "if you intend to overwrite an existing file entirely, call `.truncate(true)`",
            "if you instead know that you may want to keep some parts of the old file, call `.truncate(false)`",
            "alternatively, use `.append(true)` to append to the file instead of overwriting it",
        ],
        Lint::ToStringTraitImpl => &["prefer implementing `Display` instead"],
        Lint::UndocumentedUnsafeBlocks => &["consider adding a safety comment on the preceding line"],
        Lint::UnusedAsync => &["consider removing the `async` from this function"],
        Lint::UnusedSelf => &["consider refactoring to an associated function"],
        _ => &[],
    }
}

/// [`always`] as a suggestion, for a finding that is worked out from more than a file.
pub(crate) fn always_of(lint: Lint) -> Option<Suggestion> {
    Suggestion::said(always(lint).iter().map(|&help| help.into()).collect())
}

/// What clippy says of an `unwrap` that `said` is on where `expect_used` is at allow.
pub(crate) fn expect_instead(said: &str) -> Option<Suggestion> {
    let suffix = if said.contains("`unwrap_err()`") { "_err" } else { "" };
    Suggestion::said(vec![format!("consider using `expect{suffix}()` to provide a better panic message").into()])
}

/// `Vec<..>` of "Consider using just `Vec<..>`".
fn boxed(said: &str) -> Option<Help> {
    let content = said.rsplit_once("just `")?.1.strip_suffix('`')?;
    Some(format!("`{content}` is already on the heap, `Box<{content}>` makes an extra allocation").into())
}

/// `prefix` or `postfix`, whichever all the names have; clippy has no help for one that has the name of what it is in.
fn affix(said: &str) -> Option<&'static str> {
    ["prefix", "postfix"].into_iter().find(|which| said.contains(&format!("have the same {which}: ")))
}

/// The method that gives an `Option` in place of `v[..]`.
fn indexed(at: &At<'_>) -> Option<&'static str> {
    if at.said.starts_with("indexing") {
        return Some("consider using `.get(n)` or `.get_mut(n)` instead");
    }
    // The lint has the range, also in a macro's arguments. Each is as clippy has it, with its backticks and spaces.
    match at.said.split_once(HELP)?.1 {
        "..n" => Some("consider using `.get(..n)`or `.get_mut(..n)` instead"),
        "n.." => Some("consider using `.get(n..)` or .get_mut(n..)` instead"),
        _ => Some("consider using `.get(n..m)` or `.get_mut(n..m)` instead"),
    }
}

/// Is the `#[must_use]` one of several attributes that rustc keeps, docs and each `cfg` among them? Clippy has an edit for one alone.
fn is_must_use_beside_others(at: &At<'_>) -> bool {
    let docs = at.node.children().filter(|n| n.kind() == SyntaxKind::DOC_COMMENT).count();
    ast::Fn::can_cast(at.node.kind()) && own_attrs(at.node).filter(|a| is_builtin(a)).count() + docs > 1
}

/// The `Option<T>` in the `Option<Option<T>>` that starts here.
fn inner_option(at: &At<'_>) -> Option<Help> {
    let ty = at.token()?.parent_ancestors().filter_map(ast::PathType::cast).find(|ty| ty.syntax().text_range().start() == at.start)?;
    let args = ty.path()?.segment()?.generic_arg_list()?;
    let inner = args.generic_args().find_map(|arg| match arg {
        ast::GenericArg::TypeArg(inner) => inner.ty(),
        _ => None,
    });
    let inner = at.source(inner?.syntax().text_range());
    Some(format!("consider using `{inner}`, or a custom enum if you need to distinguish all 3 cases").into())
}

/// The first field that isn't as those before it: a `pub(crate)` is none that is `pub`. In a macro's arguments it is only tokens.
fn field_to_change(at: &At<'_>) -> Option<&'static str> {
    let first = at.token()?;
    let mut next = std::iter::successors(first.next_token(), SyntaxToken::next_token).filter(|t| !t.kind().is_trivia());
    let is_restricted = next.next()?.kind() == SyntaxKind::L_PAREN
        && next.next().is_some_and(|t| t.kind() == SyntaxKind::IN_KW || matches!(t.text(), "crate" | "self" | "super"))
        // `pub (crate::A)` is a type in parentheses.
        && next.next().is_some_and(|t| t.kind() != SyntaxKind::COLON && t.kind() != SyntaxKind::COLON2);
    let is_pub = first.kind() == SyntaxKind::PUB_KW && !is_restricted;
    Some(if is_pub { "consider using private field here" } else { "consider using public field here" })
}

/// The two operators of "by not having a space between `=` and `-` ..".
fn spaced(said: &str) -> Option<Help> {
    let mut quoted = said.split('`').skip(1).step_by(2);
    let (binary, unary) = (quoted.next()?, quoted.next()?);
    Some(format!("put a space between `{binary}` and `{unary}` and remove the space after `{unary}`").into())
}

/// `S { a, .. }`, at the last field with a wildcard, or `S { .. }` at the pattern.
fn without_wildcards(at: &At<'_>) -> Option<Help> {
    let pattern = ast::RecordPat::cast(at.node.clone())?;
    // The last of its path, as clippy has it.
    let name = pattern.path()?.segment()?.name_ref()?;
    let name = name.text().trim_start_matches("r#").to_string();
    if at.start == head_start(at.node) {
        return Some(format!("try with `{name} {{ .. }}` instead").into());
    }
    let fields: Vec<ast::RecordPatField> = pattern.record_pat_field_list()?.fields().collect();
    let is_wild = |f: &&ast::RecordPatField| matches!(f.pat(), Some(ast::Pat::WildcardPat(_)));
    let last = fields.iter().rfind(is_wild)?;
    // What a `cfg` leaves out isn't in clippy's.
    if head_start(last.syntax()) != at.start || fields.iter().any(|f| f.attrs().next().is_some()) {
        return None;
    }
    let others: Vec<&str> = fields.iter().filter(|f| !is_wild(f)).map(|f| at.source(f.syntax().text_range())).collect();
    Some(format!("try with `{name} {{ {}, .. }}`", others.join(", ")).into())
}
