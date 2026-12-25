//! What a finding suggests: clippy's `help:` line, the edits behind it and how sure clippy is of them. Each is ported from the
//! source of its lint in clippy (1.100.1), with the same span and the same text, so that `--fix` writes what `cargo clippy --fix` does.
//!
//! A suggestion is worked out only for a finding that is reported, from the place it is reported at: a lint that finds nothing pays
//! nothing. [`LINTS`] names the lints that have one here. A finding of theirs in a macro's arguments has none where the arguments
//! are only tokens to nagz, and neither has one whose edit needs what the file doesn't say: no edit is a guess.

mod control;
mod expressions;
mod prints;
mod tokens;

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
    /// What clippy says of it, without `help: `.
    pub help: Cow<'static, str>,
    pub applicability: Applicability,
    pub edits: Vec<Edit>,
}

impl Suggestion {
    /// The line that a person reads: the replacement too, when it is one and on one line, as rustc prints it.
    #[must_use]
    pub fn line(&self) -> String {
        match self.edits.as_slice() {
            [one] if !one.text.is_empty() && !one.text.contains('\n') => format!("{}: `{}`", self.help, one.text.trim()),
            _ => self.help.to_string(),
        }
    }
}

/// The lints whose findings have a suggestion.
pub(crate) const LINTS: &[Lint] = &[
    Lint::AllowAttributes,
    Lint::CollapsibleElseIf,
    Lint::CollapsibleIf,
    Lint::CrateInMacroDef,
    Lint::DeprecatedCfgAttr,
    Lint::DeprecatedClippyCfgAttr,
    Lint::DoubleParens,
    Lint::InlineFnWithoutBody,
    Lint::LetWithTypeUnderscore,
    Lint::NeedlessArbitrarySelfType,
    Lint::NeedlessElse,
    Lint::NeedlessIfs,
    Lint::NeedlessParensOnRangeLiterals,
    Lint::NeedlessPubSelf,
    Lint::NeedlessRawStringHashes,
    Lint::NeedlessRawStrings,
    Lint::NeedlessReturn,
    Lint::Precedence,
    Lint::PrecedenceBits,
    Lint::PrintWithNewline,
    Lint::PrintlnEmptyString,
    Lint::PubWithShorthand,
    Lint::PubWithoutShorthand,
    Lint::RedundantAtRestPattern,
    Lint::RedundantFieldNames,
    Lint::RedundantPattern,
    Lint::RedundantStaticLifetimes,
    Lint::SeparatedLiteralSuffix,
    Lint::UnneededWildcardPattern,
    Lint::UnseparatedLiteralSuffix,
    Lint::UnusedUnit,
    Lint::WriteWithNewline,
    Lint::WritelnEmptyString,
];

impl Lint {
    /// Whether nagz gives a finding of this lint clippy's suggestion, where it can work it out.
    #[must_use]
    pub fn suggests(self) -> bool {
        LINTS.contains(&self)
    }
}

/// Where a finding is: its node, which for one in a macro's arguments is the call, and its place in the file `text`.
struct At<'a> {
    text: &'a str,
    node: &'a SyntaxNode,
    start: TextSize,
    config: &'a Config,
}

/// The suggestion of the finding of `lint` on `node`, reported at `start` in the file `text`.
pub(crate) fn of(lint: Lint, text: &str, node: &SyntaxNode, start: TextSize, config: &Config) -> Option<Suggestion> {
    let at = At { text, node, start, config };
    let mut out = match lint {
        Lint::AllowAttributes => tokens::allow_attribute(&at),
        Lint::CollapsibleElseIf => control::collapsible_else_if(&at),
        Lint::CollapsibleIf => control::collapsible_if(&at),
        Lint::CrateInMacroDef => tokens::crate_in_macro(&at),
        Lint::DeprecatedCfgAttr => tokens::rustfmt_skip(&at),
        Lint::DeprecatedClippyCfgAttr => tokens::cargo_clippy_feature(&at),
        Lint::DoubleParens => expressions::without_parens(&at, "remove them"),
        Lint::InlineFnWithoutBody => tokens::inline_attribute(&at),
        Lint::LetWithTypeUnderscore => expressions::underscore_type(&at),
        Lint::NeedlessArbitrarySelfType => expressions::self_type(&at),
        Lint::NeedlessElse => control::needless_else(&at),
        Lint::NeedlessIfs => control::needless_ifs(&at),
        Lint::NeedlessParensOnRangeLiterals => expressions::without_parens(&at, "try"),
        Lint::NeedlessPubSelf => tokens::visibility(&at, "remove it", |_| String::new()),
        Lint::NeedlessRawStringHashes => tokens::raw_string_hashes(&at),
        Lint::NeedlessRawStrings => tokens::raw_string(&at),
        Lint::NeedlessReturn => control::needless_return(&at),
        Lint::Precedence | Lint::PrecedenceBits => expressions::precedence(&at),
        Lint::PrintWithNewline | Lint::WriteWithNewline => prints::with_newline(&at),
        Lint::PrintlnEmptyString | Lint::WritelnEmptyString => prints::empty_string(&at),
        Lint::PubWithShorthand => tokens::visibility(&at, "add it", |last| format!("pub(in {last})")),
        Lint::PubWithoutShorthand => tokens::visibility(&at, "remove it", |last| format!("pub({last})")),
        Lint::RedundantAtRestPattern | Lint::RedundantPattern => expressions::binding(&at, lint),
        Lint::RedundantFieldNames => expressions::field_name(&at),
        Lint::RedundantStaticLifetimes => expressions::static_lifetime(&at),
        Lint::SeparatedLiteralSuffix | Lint::UnseparatedLiteralSuffix => tokens::literal_suffix(&at),
        Lint::UnneededWildcardPattern => expressions::wildcards(&at),
        Lint::UnusedUnit => control::unused_unit(&at),
        _ => None,
    }?;
    out.edits.sort_by_key(|e| (e.start, e.end));
    Some(out)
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

    /// What the file has in `range`.
    fn source(&self, range: TextRange) -> &str {
        &self.text[range]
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

fn edit(range: TextRange, text: impl Into<String>) -> Edit {
    Edit { start: range.start().into(), end: range.end().into(), text: text.into() }
}

fn insert(at: TextSize, text: &str) -> Edit {
    edit(TextRange::empty(at), text)
}

/// The suggestion that `--fix` applies.
#[expect(clippy::unnecessary_wraps, reason = "every caller ends in it, and each may have none")]
fn sure(help: impl Into<Cow<'static, str>>, edits: Vec<Edit>) -> Option<Suggestion> {
    Some(Suggestion { help: help.into(), applicability: Applicability::MachineApplicable, edits })
}

#[cfg(test)]
mod tests;
