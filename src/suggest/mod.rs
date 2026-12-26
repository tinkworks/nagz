//! What a finding suggests: clippy's `help:` line, the edits behind it and how sure clippy is of them. Each is ported from the
//! source of its lint in clippy (1.100.1), with the same span and the same text, so that `--fix` writes what `cargo clippy --fix` does.
//!
//! A suggestion is worked out only for a finding that is reported, from the place it is reported at: a lint that finds nothing pays
//! nothing. [`LINTS`] names the lints that have one here. A finding of theirs in a macro's arguments has none where the arguments
//! are only tokens to nagz, and neither has one whose edit needs what the file doesn't say: no edit is a guess.
//! What clippy says without an edit is in [`helps`], and what it suggests for the findings of `--types` in `typed`.

mod attributes;
mod branches;
mod control;
mod conversions;
mod docs;
mod expressions;
mod helps;
mod items;
mod lifetimes;
mod lines;
mod matches;
mod numbers;
mod operators;
mod prints;
mod signatures;
mod statements;
mod sugg;
mod texts;
mod tokens;
#[cfg(feature = "types")]
mod typed;
mod types;

pub(crate) use docs::Docs;
pub(crate) use helps::{always_of, expect_instead};
#[cfg(feature = "types")]
pub(crate) use typed::{Told, typed};

use crate::source::head_start;
use crate::{Config, Lint};
use ra_ap_syntax::{AstNode, SyntaxNode, SyntaxToken, TextRange, TextSize};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;

/// How sure clippy is of a suggestion: rustc's `Applicability`, by its names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Applicability {
    /// `--fix` applies it.
    MachineApplicable,
    MaybeIncorrect,
    HasPlaceholders,
    Unspecified,
}

impl Applicability {
    /// As rustc's JSON has it.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Applicability::MachineApplicable => "MachineApplicable",
            Applicability::MaybeIncorrect => "MaybeIncorrect",
            Applicability::HasPlaceholders => "HasPlaceholders",
            Applicability::Unspecified => "Unspecified",
        }
    }
}

/// The bytes from `start` to `end` of the file replaced with `text`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Edit {
    pub start: u32,
    pub end: u32,
    pub text: String,
}

/// What a finding suggests. The edits go together, are in the order of the file and don't overlap.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Suggestion {
    /// What clippy says first, each a help without an edit.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub before: Vec<Cow<'static, str>>,
    /// What clippy says of it, without `help: `.
    pub help: Cow<'static, str>,
    pub applicability: Applicability,
    pub edits: Vec<Edit>,
    /// What clippy suggests instead of it, in its order: each is a help of its own.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub or: Vec<Suggestion>,
}

impl Suggestion {
    /// It and what there is instead of it.
    pub fn all(&self) -> impl Iterator<Item = &Suggestion> {
        std::iter::once(self).chain(&self.or)
    }

    /// `said`, each a help without an edit, if there is any.
    pub(crate) fn said(mut said: Vec<Cow<'static, str>>) -> Option<Suggestion> {
        let help = said.pop()?;
        Some(Suggestion { before: said, help, applicability: Applicability::Unspecified, edits: Vec::new(), or: Vec::new() })
    }

    /// The lines that a person reads, one for each help: but one with an edit that says what another without one does, which clippy
    /// gives to tools alone.
    pub fn lines(&self) -> impl Iterator<Item = String> {
        // The second line of one goes under the first.
        let before = self.before.iter().map(|help| help.replace('\n', "\n          "));
        before.chain(self.all().filter(|s| !self.has_said(s)).map(Suggestion::line))
    }

    /// Whether `one` of these has an edit and says what a help before them does.
    fn has_said(&self, one: &Suggestion) -> bool {
        !one.edits.is_empty() && self.before.iter().any(|before| before.starts_with(&*one.help))
    }

    /// What a person reads of it, as help without an edit.
    #[cfg(feature = "types")]
    pub(crate) fn without_edits(self) -> Option<Suggestion> {
        let after = self.all().filter(|s| !self.has_said(s)).map(|s| s.with_replacement().map_or_else(|| s.help.clone(), Cow::from));
        Suggestion::said(self.before.iter().cloned().chain(after).collect())
    }

    /// The line that a person reads: the replacement too, when it is one and on one line, as rustc prints it.
    #[must_use]
    pub fn line(&self) -> String {
        self.with_replacement().unwrap_or_else(|| self.help.replace('\n', "\n          "))
    }

    /// The help and the replacement, when that is one and on one line.
    fn with_replacement(&self) -> Option<String> {
        match self.edits.as_slice() {
            [one] if !one.text.is_empty() && !one.text.contains('\n') => Some(format!("{}: `{}`", self.help, one.text.trim())),
            _ => None,
        }
    }
}

/// The lints whose findings have a suggestion with an edit, but for those that only types answer. Those with help alone are in [`helps::ALONE`].
pub(crate) const LINTS: &[Lint] = &[
    Lint::AllowAttributes,
    Lint::AlmostCompleteRange,
    Lint::BlockScrutinee,
    Lint::BlocksInConditions,
    Lint::BorrowedBox,
    Lint::ByteCharSlices,
    Lint::CharsLastCmp,
    Lint::CharsNextCmp,
    Lint::CheckedConversions,
    Lint::CmpNull,
    Lint::CollapsibleElseIf,
    Lint::CollapsibleIf,
    Lint::CrateInMacroDef,
    Lint::DbgMacro,
    Lint::DefaultInsteadOfIterEmpty,
    Lint::DeprecatedCfgAttr,
    Lint::DeprecatedClippyCfgAttr,
    Lint::DisallowedMethods,
    Lint::DocCommentDoubleSpaceLinebreaks,
    Lint::DocLazyContinuation,
    Lint::DocMarkdown,
    Lint::DocNestedRefdefs,
    Lint::DocOverindentedListItems,
    Lint::DocSuspiciousFootnotes,
    Lint::DoubleComparisons,
    Lint::DoubleParens,
    Lint::ElidableLifetimeNames,
    Lint::EmptyLineAfterDocComments,
    Lint::EmptyLineAfterOuterAttr,
    Lint::ExplicitWrite,
    Lint::ExtraUnusedTypeParameters,
    Lint::FourForwardSlashes,
    Lint::FromOverInto,
    Lint::IfNotElse,
    Lint::InconsistentDigitGrouping,
    Lint::IneffectiveOpenOptions,
    Lint::InfallibleDestructuringMatch,
    Lint::InitNumberedFields,
    Lint::InlineFnWithoutBody,
    Lint::IntPlusOne,
    Lint::InvisibleCharacters,
    Lint::ItemsAfterTestModule,
    Lint::LargeDigitGroups,
    Lint::LegacyNumericConstants,
    Lint::LetWithTypeUnderscore,
    Lint::ManualAssert,
    Lint::ManualAsyncFn,
    Lint::ManualCStrLiterals,
    Lint::ManualNonExhaustive,
    Lint::ManualRangePatterns,
    Lint::ManualTake,
    Lint::MapUnwrapOr,
    Lint::MatchSingleBinding,
    Lint::MisrefactoredAssignOp,
    Lint::MistypedLiteralSuffixes,
    Lint::MustUseUnit,
    Lint::NeedlessArbitrarySelfType,
    Lint::NeedlessBool,
    Lint::NeedlessBoolAssign,
    Lint::NeedlessBorrowedReference,
    Lint::NeedlessElse,
    Lint::NeedlessIfs,
    Lint::NeedlessLifetimes,
    Lint::NeedlessParensOnRangeLiterals,
    Lint::NeedlessPubSelf,
    Lint::NeedlessRawStringHashes,
    Lint::NeedlessRawStrings,
    Lint::NeedlessReturn,
    Lint::NoMangleWithRustAbi,
    Lint::NonAsciiLiteral,
    Lint::NonMinimalCfg,
    Lint::NonstandardMacroBraces,
    Lint::OctalEscapes,
    Lint::OnlyUsedInRecursion,
    Lint::Precedence,
    Lint::PrecedenceBits,
    Lint::PrintLiteral,
    Lint::PrintWithNewline,
    Lint::PrintlnEmptyString,
    Lint::PubWithShorthand,
    Lint::PubWithoutShorthand,
    Lint::RedundantAtRestPattern,
    Lint::RedundantFieldNames,
    Lint::RedundantPattern,
    Lint::RedundantStaticLifetimes,
    Lint::RefOptionRef,
    Lint::ReserveAfterInitialization,
    Lint::SeparatedLiteralSuffix,
    Lint::ShouldPanicWithoutExpect,
    Lint::SingleComponentPathImports,
    Lint::SingleElementLoop,
    Lint::SomeFilter,
    Lint::SuspiciousDocComments,
    Lint::SuspiciousOpenOptions,
    Lint::TabsInDocComments,
    Lint::ToplevelRefArg,
    Lint::UnicodeNotNfc,
    Lint::UnnecessaryClippyCfg,
    Lint::UnnecessaryLiteralBound,
    Lint::UnnecessarySelfImports,
    Lint::UnneededWildcardPattern,
    Lint::UnnestedOrPatterns,
    Lint::UnreadableLiteral,
    Lint::UnseparatedLiteralSuffix,
    Lint::UnusedAsyncTraitImpl,
    Lint::UnusedUnit,
    Lint::UnusualByteGroupings,
    Lint::UpperCaseAcronyms,
    Lint::UselessAttribute,
    Lint::UselessConcat,
    Lint::VerboseBitMask,
    Lint::WriteLiteral,
    Lint::WriteWithNewline,
    Lint::WritelnEmptyString,
    Lint::ZeroPrefixedLiteral,
    Lint::ZeroPtr,
];

impl Lint {
    /// Whether nagz gives a finding of this lint clippy's suggestion or its help, where it can work it out without types.
    #[must_use]
    pub fn suggests(self) -> bool {
        LINTS.contains(&self) || helps::ALONE.contains(&self)
    }
}

/// Where a finding is: its node, which for one in a macro's arguments is the call, and its place in the file `text`.
struct At<'a> {
    text: &'a str,
    node: &'a SyntaxNode,
    start: TextSize,
    /// What is said of it.
    said: &'a str,
    config: &'a Config,
    docs: &'a Docs,
}

/// [`of`] a finding that says `said`, and what it says beside that.
pub(crate) fn beside(
    lint: Lint,
    text: &str,
    place: (&SyntaxNode, TextSize),
    said: String,
    config: &Config,
    docs: &Docs,
) -> (Option<Suggestion>, String) {
    let suggestion = of(lint, text, place, &said, config, docs);
    let said = crate::diagnostic::without_help(said, suggestion.is_some());
    (suggestion, said)
}

/// The suggestion of the finding of `lint` on a node, reported at `start` in the file `text`, which says `said`. `docs` is one for all of a file's.
pub(crate) fn of(
    lint: Lint,
    text: &str,
    (node, start): (&SyntaxNode, TextSize),
    said: &str,
    config: &Config,
    docs: &Docs,
) -> Option<Suggestion> {
    let at = At { text, node, start, said, config, docs };
    let helps = helps::of(lint, &at);
    match edits(lint, &at) {
        Some(mut suggestion) => {
            suggestion.before.splice(..0, helps);
            Some(suggestion)
        }
        None => Suggestion::said(helps),
    }
}

/// [`of`], without the help that has no edit.
fn edits(lint: Lint, at: &At<'_>) -> Option<Suggestion> {
    let mut out = match lint {
        Lint::AllowAttributes => tokens::allow_attribute(at),
        Lint::BlocksInConditions => branches::block_condition(at),
        Lint::ByteCharSlices => operators::byte_string(at),
        Lint::CharsLastCmp => operators::chars(at, "ends_with"),
        Lint::CharsNextCmp => operators::chars(at, "starts_with"),
        Lint::CheckedConversions => operators::try_from(at),
        Lint::CmpNull => operators::is_null(at),
        Lint::CollapsibleElseIf => control::collapsible_else_if(at),
        Lint::CollapsibleIf => control::collapsible_if(at),
        Lint::CrateInMacroDef => tokens::crate_in_macro(at),
        Lint::DbgMacro => operators::without_dbg(at),
        Lint::DefaultInsteadOfIterEmpty => operators::empty_iterator(at),
        Lint::DeprecatedCfgAttr => tokens::rustfmt_skip(at),
        Lint::DeprecatedClippyCfgAttr => tokens::cargo_clippy_feature(at),
        Lint::DisallowedMethods => items::replacement(at),
        Lint::DocCommentDoubleSpaceLinebreaks => docs::line_breaks(at),
        Lint::DocLazyContinuation | Lint::DocMarkdown | Lint::DocNestedRefdefs | Lint::DocOverindentedListItems => docs::text(at, lint),
        Lint::DoubleComparisons => operators::double_comparison(at),
        Lint::DoubleParens => expressions::without_parens(at, "remove them"),
        Lint::ElidableLifetimeNames | Lint::NeedlessLifetimes => lifetimes::elided(at),
        Lint::ExplicitWrite => prints::explicit_write(at),
        Lint::FourForwardSlashes => texts::doc_comments(at),
        Lint::FromOverInto => conversions::from(at),
        Lint::IfNotElse => branches::swapped(at),
        Lint::InfallibleDestructuringMatch => matches::destructured(at),
        Lint::InitNumberedFields => operators::tuple_struct(at),
        Lint::InlineFnWithoutBody => tokens::inline_attribute(at),
        Lint::IntPlusOne => operators::plus_one(at),
        Lint::InvisibleCharacters => texts::invisible(at),
        Lint::ItemsAfterTestModule => items::before_tests(at),
        Lint::LegacyNumericConstants => operators::associated_constant(at),
        Lint::LetWithTypeUnderscore => expressions::underscore_type(at),
        Lint::ManualAssert => branches::assert(at),
        Lint::ManualAsyncFn => items::async_fn(at),
        Lint::ManualCStrLiterals => texts::c_string(at),
        Lint::ManualRangePatterns => operators::range_pattern(at),
        Lint::ManualTake => branches::take(at),
        Lint::MapUnwrapOr => operators::map_or(at),
        Lint::MatchSingleBinding => matches::single_binding(at),
        Lint::MustUseUnit => texts::must_use(at),
        Lint::NeedlessArbitrarySelfType => expressions::self_type(at),
        Lint::NeedlessBool => branches::needless_bool(at),
        Lint::NeedlessBoolAssign => branches::needless_bool_assign(at),
        Lint::NeedlessBorrowedReference => operators::borrowed_reference(at),
        Lint::NeedlessElse => control::needless_else(at),
        Lint::NeedlessIfs => control::needless_ifs(at),
        Lint::NeedlessParensOnRangeLiterals => expressions::without_parens(at, "try"),
        Lint::NeedlessPubSelf => tokens::visibility(at, "remove it", |_| String::new()),
        Lint::NeedlessRawStringHashes => tokens::raw_string_hashes(at),
        Lint::NeedlessRawStrings => tokens::raw_string(at),
        Lint::NeedlessReturn => control::needless_return(at),
        Lint::NonAsciiLiteral => texts::non_ascii(at),
        Lint::NonstandardMacroBraces => tokens::macro_braces(at),
        Lint::Precedence | Lint::PrecedenceBits => expressions::precedence(at),
        Lint::PrintLiteral | Lint::WriteLiteral => prints::literal(at),
        Lint::PrintWithNewline | Lint::WriteWithNewline => prints::with_newline(at),
        Lint::PrintlnEmptyString | Lint::WritelnEmptyString => prints::empty_string(at),
        Lint::PubWithShorthand => tokens::visibility(at, "add it", |last| format!("pub(in {last})")),
        Lint::PubWithoutShorthand => tokens::visibility(at, "remove it", |last| format!("pub({last})")),
        Lint::RedundantAtRestPattern | Lint::RedundantPattern => expressions::binding(at, lint),
        Lint::RedundantFieldNames => expressions::field_name(at),
        Lint::RedundantStaticLifetimes => expressions::static_lifetime(at),
        Lint::SeparatedLiteralSuffix | Lint::UnseparatedLiteralSuffix => tokens::literal_suffix(at),
        Lint::SingleComponentPathImports => texts::import(at),
        Lint::SingleElementLoop => matches::single_element(at),
        Lint::ToplevelRefArg => operators::ref_binding(at),
        Lint::UnicodeNotNfc => texts::composed(at),
        Lint::UnnecessaryClippyCfg => texts::clippy_cfg(at),
        Lint::UnnecessaryLiteralBound => texts::static_str(at),
        Lint::UnneededWildcardPattern => expressions::wildcards(at),
        Lint::UnnestedOrPatterns => expressions::nested_or_pattern(at),
        Lint::UnusedUnit => control::unused_unit(at),
        Lint::UselessConcat => texts::concat(at),
        Lint::ZeroPtr => operators::null_pointer(at),
        _ => shown(lint, at),
    }?;
    at.finish(&mut out);
    out.or.iter_mut().for_each(|other| at.finish(other));
    Some(out)
}

/// [`of`] a lint whose edits `--fix` leaves alone, by clippy.
fn shown(lint: Lint, at: &At<'_>) -> Option<Suggestion> {
    match lint {
        Lint::AlmostCompleteRange => statements::inclusive(at),
        Lint::BlockScrutinee => statements::scrutinee(at),
        Lint::BorrowedBox => types::borrowed_box(at),
        Lint::DocSuspiciousFootnotes => docs::footnote(at),
        Lint::EmptyLineAfterDocComments | Lint::EmptyLineAfterOuterAttr => lines::empty(at),
        Lint::ExtraUnusedTypeParameters => signatures::unused_parameters(at),
        Lint::InconsistentDigitGrouping | Lint::LargeDigitGroups | Lint::UnreadableLiteral | Lint::UnusualByteGroupings => {
            numbers::grouped(at)
        }
        Lint::IneffectiveOpenOptions => operators::write_option(at),
        Lint::ManualNonExhaustive => signatures::non_exhaustive(at),
        Lint::MisrefactoredAssignOp => statements::assign_op(at),
        Lint::MistypedLiteralSuffixes => numbers::mistyped(at),
        Lint::NoMangleWithRustAbi => signatures::abi(at),
        Lint::NonMinimalCfg => attributes::minimal_cfg(at),
        Lint::OctalEscapes => numbers::octal_escape(at),
        Lint::OnlyUsedInRecursion => signatures::unused_parameter(at),
        Lint::RefOptionRef => types::option_ref(at),
        Lint::ReserveAfterInitialization => statements::with_capacity(at),
        Lint::ShouldPanicWithoutExpect => attributes::expected_panic(at),
        Lint::SomeFilter => statements::then_some(at),
        Lint::SuspiciousDocComments => docs::inner(at),
        Lint::SuspiciousOpenOptions => statements::truncate(at),
        Lint::TabsInDocComments => docs::tabs(at),
        Lint::UnnecessarySelfImports => signatures::self_import(at),
        Lint::UnusedAsyncTraitImpl => signatures::ready(at),
        Lint::UpperCaseAcronyms => signatures::acronym(at),
        Lint::UselessAttribute => attributes::inner(at),
        Lint::VerboseBitMask => statements::trailing_zeros(at),
        Lint::ZeroPrefixedLiteral => numbers::zero_prefixed(at),
        _ => None,
    }
}

impl At<'_> {
    /// The token that starts where the finding is.
    fn token(&self) -> Option<SyntaxToken> {
        self.token_at(self.start)
    }

    fn token_at(&self, at: TextSize) -> Option<SyntaxToken> {
        let file = self.node.ancestors().last()?;
        file.token_at_offset(at).right_biased().filter(|t| t.text_range().start() == at)
    }

    /// The outermost `N` that starts where the finding is, past its attributes.
    fn outermost<N: AstNode>(&self) -> Option<N> {
        let around = self.token()?.parent_ancestors().take_while(|n| n.text_range().start() == self.start || head_start(n) == self.start);
        around.filter_map(N::cast).filter(|n| head_start(n.syntax()) == self.start).last()
    }

    fn finish(&self, suggestion: &mut Suggestion) {
        if let [one] = suggestion.edits.as_mut_slice() {
            self.with_line_end(one);
        }
        suggestion.edits.sort_by_key(|e| (e.start, e.end));
    }

    /// What the file has in `range`.
    fn source(&self, range: TextRange) -> &str {
        &self.text[range]
    }

    /// As rustc does: what goes from the start of a line to its end goes with the end of the line.
    fn with_line_end(&self, one: &mut Edit) {
        let (before, after) = (&self.text[..one.start as usize], &self.text[one.end as usize..]);
        if one.text.is_empty() && one.start < one.end && (before.is_empty() || before.ends_with('\n')) {
            let end = ["\n", "\r\n"].into_iter().find(|end| after.starts_with(end));
            one.end += end.map_or(0, |end| u32::from(TextSize::of(end)));
        }
    }

    /// The crate that std's items are in here.
    fn std(&self) -> &'static str {
        if self.config.no_std { "core" } else { "std" }
    }

    /// How far the line of `at` is indented.
    fn indent(&self, at: TextSize) -> usize {
        let line = &self.text[self.text[..usize::from(at)].rfind('\n').map_or(0, |n| n + 1)..];
        line.find(|c: char| !c.is_whitespace()).unwrap_or(0)
    }

    /// What the line of `at` is indented with.
    fn indentation(&self, at: TextSize) -> &str {
        let line = &self.text[self.text[..usize::from(at)].rfind('\n').map_or(0, |n| n + 1)..];
        &line[..self.indent(at)]
    }

    /// Clippy's `with_leading_whitespace`: `range` and the space before it, but not the end of a line comment, which would
    /// swallow what comes after `range` on its line.
    fn with_leading_space(&self, range: TextRange) -> TextRange {
        use ra_ap_rustc_lexer::{FrontmatterAllowed, TokenKind, tokenize};
        let (from, to) = (usize::from(range.start()), usize::from(range.end()));
        let before = self.text[..from].trim_end();
        let on_another_line = self.text[before.len()..from].contains('\n');
        if on_another_line {
            let line = &before[before.rfind('\n').map_or(0, |at| at + 1)..];
            let rest = &self.text[to..];
            let rest = &rest[..rest.find('\n').map_or(rest.len(), |at| at + 1)];
            if ends_open(line) && tokenize(rest, FrontmatterAllowed::No).any(|t| !matches!(t.kind, TokenKind::Whitespace)) {
                return range;
            }
        }
        TextRange::new(TextSize::of(before), range.end())
    }
}

/// Does `line` end in a line comment, or in something that goes on after it?
fn ends_open(line: &str) -> bool {
    use ra_ap_rustc_lexer::{FrontmatterAllowed, LiteralKind as L, TokenKind as T, tokenize};
    match tokenize(line, FrontmatterAllowed::No).last().map(|t| t.kind) {
        Some(T::LineComment { .. } | T::BlockComment { terminated: false, .. }) => true,
        Some(T::Literal { kind, .. }) => matches!(
            kind,
            L::Byte { terminated: false }
                | L::ByteStr { terminated: false }
                | L::CStr { terminated: false }
                | L::Char { terminated: false }
                | L::RawByteStr { n_hashes: None }
                | L::RawCStr { n_hashes: None }
                | L::RawStr { n_hashes: None }
        ),
        _ => false,
    }
}

/// From `start` to `end`; in a file that ends too early, the end of a thing may be before what should be in it.
fn span(start: TextSize, end: TextSize) -> Option<TextRange> {
    (start <= end).then(|| TextRange::new(start, end))
}

fn edit(range: TextRange, text: impl Into<String>) -> Edit {
    Edit { start: range.start().into(), end: range.end().into(), text: text.into() }
}

fn insert(at: TextSize, text: &str) -> Edit {
    edit(TextRange::empty(at), text)
}

/// The suggestion that `--fix` applies.
#[expect(clippy::unnecessary_wraps, reason = "every caller ends in it, and each may have none")]
fn sure(help: impl Into<Cow<'static, str>>, edits: Vec<Edit>) -> Option<Suggestion> {
    Some(Suggestion { before: Vec::new(), help: help.into(), applicability: Applicability::MachineApplicable, edits, or: Vec::new() })
}

/// A suggestion that `--fix` leaves alone.
#[expect(clippy::unnecessary_wraps, reason = "as `sure`")]
fn unsure(applicability: Applicability, help: impl Into<Cow<'static, str>>, edits: Vec<Edit>) -> Option<Suggestion> {
    Some(Suggestion { before: Vec::new(), help: help.into(), applicability, edits, or: Vec::new() })
}

/// [`unsure`] as most are.
fn maybe(help: impl Into<Cow<'static, str>>, edits: Vec<Edit>) -> Option<Suggestion> {
    unsure(Applicability::MaybeIncorrect, help, edits)
}

/// The first of `all`, with the others instead of it.
fn either(all: impl IntoIterator<Item = Option<Suggestion>>) -> Option<Suggestion> {
    let mut all = all.into_iter().flatten();
    let mut first = all.next()?;
    first.or.extend(all);
    Some(first)
}

#[cfg(test)]
mod tests;
