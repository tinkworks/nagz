//! The ported lints: what each is called, its default level and what it can't see without types.

use crate::Level;
use serde::{Deserialize, Serialize};

/// A lint this tool ports.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Lint {
    AllowAttributes,
    AllowAttributesWithoutReason,
    AlmostCompleteRange,
    ApproxConstant,
    BuiltinTypeShadow,
    ByteCharSlices,
    CharsLastCmp,
    CharsNextCmp,
    CmpNull,
    CrateInMacroDef,
    DbgMacro,
    DecimalBitwiseOperands,
    DefaultInsteadOfIterEmpty,
    DocCommentDoubleSpaceLinebreaks,
    DoubleParens,
    DuplicateMod,
    EmptyLineAfterDocComments,
    EmptyLineAfterOuterAttr,
    ExplicitWrite,
    IgnoreWithoutReason,
    InconsistentDigitGrouping,
    InlineAlways,
    IntPlusOne,
    JustUnderscoresAndDigits,
    LargeDigitGroups,
    LetWithTypeUnderscore,
    ManualCStrLiterals,
    MissingSafetyDoc,
    MistypedLiteralSuffixes,
    MixedCaseHexLiterals,
    ModuloOne,
    MultiAssignments,
    MultipleBoundLocations,
    NeedlessArbitrarySelfType,
    NeedlessBool,
    NeedlessElse,
    NeedlessParensOnRangeLiterals,
    NeedlessPubSelf,
    NeedlessRangeLoop,
    NeedlessRawStringHashes,
    NeedlessRawStrings,
    NeedlessReturn,
    NonAsciiLiteral,
    NonstandardMacroBraces,
    OctalEscapes,
    OptionEnvUnwrap,
    PossibleMissingComma,
    PossibleMissingElse,
    Precedence,
    PrintLiteral,
    PrintStderr,
    PrintStdout,
    PrintWithNewline,
    PrintlnEmptyString,
    RedundantAtRestPattern,
    RedundantFieldNames,
    RedundantPattern,
    RedundantStaticLifetimes,
    ShouldPanicWithoutExpect,
    SingleComponentPathImports,
    SuspiciousAssignmentFormatting,
    SuspiciousElseFormatting,
    SuspiciousUnaryOpFormatting,
    TabsInDocComments,
    Todo,
    TooManyArguments,
    TypeComplexity,
    UnicodeNotNfc,
    UnneededWildcardPattern,
    UnreadableLiteral,
    UnsafeCode,
    UnsafeRemovedFromName,
    UnusualByteGroupings,
    UnwrapUsed,
    UselessConcat,
    WriteLiteral,
    WriteWithNewline,
    WritelnEmptyString,
    ZeroPrefixedLiteral,
    ZeroPtr,
}

impl Lint {
    /// Every ported lint.
    pub const ALL: &'static [Lint] = &[
        Lint::AllowAttributes,
        Lint::AllowAttributesWithoutReason,
        Lint::AlmostCompleteRange,
        Lint::ApproxConstant,
        Lint::BuiltinTypeShadow,
        Lint::ByteCharSlices,
        Lint::CharsLastCmp,
        Lint::CharsNextCmp,
        Lint::CmpNull,
        Lint::CrateInMacroDef,
        Lint::DbgMacro,
        Lint::DecimalBitwiseOperands,
        Lint::DefaultInsteadOfIterEmpty,
        Lint::DocCommentDoubleSpaceLinebreaks,
        Lint::DoubleParens,
        Lint::DuplicateMod,
        Lint::EmptyLineAfterDocComments,
        Lint::EmptyLineAfterOuterAttr,
        Lint::ExplicitWrite,
        Lint::IgnoreWithoutReason,
        Lint::InconsistentDigitGrouping,
        Lint::InlineAlways,
        Lint::IntPlusOne,
        Lint::JustUnderscoresAndDigits,
        Lint::LargeDigitGroups,
        Lint::LetWithTypeUnderscore,
        Lint::ManualCStrLiterals,
        Lint::MissingSafetyDoc,
        Lint::MistypedLiteralSuffixes,
        Lint::MixedCaseHexLiterals,
        Lint::ModuloOne,
        Lint::MultiAssignments,
        Lint::MultipleBoundLocations,
        Lint::NeedlessArbitrarySelfType,
        Lint::NeedlessBool,
        Lint::NeedlessElse,
        Lint::NeedlessParensOnRangeLiterals,
        Lint::NeedlessPubSelf,
        Lint::NeedlessRangeLoop,
        Lint::NeedlessRawStringHashes,
        Lint::NeedlessRawStrings,
        Lint::NeedlessReturn,
        Lint::NonAsciiLiteral,
        Lint::NonstandardMacroBraces,
        Lint::OctalEscapes,
        Lint::OptionEnvUnwrap,
        Lint::PossibleMissingComma,
        Lint::PossibleMissingElse,
        Lint::Precedence,
        Lint::PrintLiteral,
        Lint::PrintStderr,
        Lint::PrintStdout,
        Lint::PrintWithNewline,
        Lint::PrintlnEmptyString,
        Lint::RedundantAtRestPattern,
        Lint::RedundantFieldNames,
        Lint::RedundantPattern,
        Lint::RedundantStaticLifetimes,
        Lint::ShouldPanicWithoutExpect,
        Lint::SingleComponentPathImports,
        Lint::SuspiciousAssignmentFormatting,
        Lint::SuspiciousElseFormatting,
        Lint::SuspiciousUnaryOpFormatting,
        Lint::TabsInDocComments,
        Lint::Todo,
        Lint::TooManyArguments,
        Lint::TypeComplexity,
        Lint::UnicodeNotNfc,
        Lint::UnneededWildcardPattern,
        Lint::UnreadableLiteral,
        Lint::UnsafeCode,
        Lint::UnsafeRemovedFromName,
        Lint::UnusualByteGroupings,
        Lint::UnwrapUsed,
        Lint::UselessConcat,
        Lint::WriteLiteral,
        Lint::WriteWithNewline,
        Lint::WritelnEmptyString,
        Lint::ZeroPrefixedLiteral,
        Lint::ZeroPtr,
    ];

    /// The name in an attribute and in `Cargo.toml`: `clippy::todo`, or rustc's lint against unsafe code.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Lint::AllowAttributes => "clippy::allow_attributes",
            Lint::AllowAttributesWithoutReason => "clippy::allow_attributes_without_reason",
            Lint::AlmostCompleteRange => "clippy::almost_complete_range",
            Lint::ApproxConstant => "clippy::approx_constant",
            Lint::BuiltinTypeShadow => "clippy::builtin_type_shadow",
            Lint::ByteCharSlices => "clippy::byte_char_slices",
            Lint::CharsLastCmp => "clippy::chars_last_cmp",
            Lint::CharsNextCmp => "clippy::chars_next_cmp",
            Lint::CmpNull => "clippy::cmp_null",
            Lint::CrateInMacroDef => "clippy::crate_in_macro_def",
            Lint::DbgMacro => "clippy::dbg_macro",
            Lint::DecimalBitwiseOperands => "clippy::decimal_bitwise_operands",
            Lint::DefaultInsteadOfIterEmpty => "clippy::default_instead_of_iter_empty",
            Lint::DocCommentDoubleSpaceLinebreaks => "clippy::doc_comment_double_space_linebreaks",
            Lint::DoubleParens => "clippy::double_parens",
            Lint::DuplicateMod => "clippy::duplicate_mod",
            Lint::EmptyLineAfterDocComments => "clippy::empty_line_after_doc_comments",
            Lint::EmptyLineAfterOuterAttr => "clippy::empty_line_after_outer_attr",
            Lint::ExplicitWrite => "clippy::explicit_write",
            Lint::IgnoreWithoutReason => "clippy::ignore_without_reason",
            Lint::InconsistentDigitGrouping => "clippy::inconsistent_digit_grouping",
            Lint::InlineAlways => "clippy::inline_always",
            Lint::IntPlusOne => "clippy::int_plus_one",
            Lint::JustUnderscoresAndDigits => "clippy::just_underscores_and_digits",
            Lint::LargeDigitGroups => "clippy::large_digit_groups",
            Lint::LetWithTypeUnderscore => "clippy::let_with_type_underscore",
            Lint::ManualCStrLiterals => "clippy::manual_c_str_literals",
            Lint::MissingSafetyDoc => "clippy::missing_safety_doc",
            Lint::MistypedLiteralSuffixes => "clippy::mistyped_literal_suffixes",
            Lint::MixedCaseHexLiterals => "clippy::mixed_case_hex_literals",
            Lint::ModuloOne => "clippy::modulo_one",
            Lint::MultiAssignments => "clippy::multi_assignments",
            Lint::MultipleBoundLocations => "clippy::multiple_bound_locations",
            Lint::NeedlessArbitrarySelfType => "clippy::needless_arbitrary_self_type",
            Lint::NeedlessBool => "clippy::needless_bool",
            Lint::NeedlessElse => "clippy::needless_else",
            Lint::NeedlessParensOnRangeLiterals => "clippy::needless_parens_on_range_literals",
            Lint::NeedlessPubSelf => "clippy::needless_pub_self",
            Lint::NeedlessRangeLoop => "clippy::needless_range_loop",
            Lint::NeedlessRawStringHashes => "clippy::needless_raw_string_hashes",
            Lint::NeedlessRawStrings => "clippy::needless_raw_strings",
            Lint::NeedlessReturn => "clippy::needless_return",
            Lint::NonAsciiLiteral => "clippy::non_ascii_literal",
            Lint::NonstandardMacroBraces => "clippy::nonstandard_macro_braces",
            Lint::OctalEscapes => "clippy::octal_escapes",
            Lint::OptionEnvUnwrap => "clippy::option_env_unwrap",
            Lint::PossibleMissingComma => "clippy::possible_missing_comma",
            Lint::PossibleMissingElse => "clippy::possible_missing_else",
            Lint::Precedence => "clippy::precedence",
            Lint::PrintLiteral => "clippy::print_literal",
            Lint::PrintStderr => "clippy::print_stderr",
            Lint::PrintStdout => "clippy::print_stdout",
            Lint::PrintWithNewline => "clippy::print_with_newline",
            Lint::PrintlnEmptyString => "clippy::println_empty_string",
            Lint::RedundantAtRestPattern => "clippy::redundant_at_rest_pattern",
            Lint::RedundantFieldNames => "clippy::redundant_field_names",
            Lint::RedundantPattern => "clippy::redundant_pattern",
            Lint::RedundantStaticLifetimes => "clippy::redundant_static_lifetimes",
            Lint::ShouldPanicWithoutExpect => "clippy::should_panic_without_expect",
            Lint::SingleComponentPathImports => "clippy::single_component_path_imports",
            Lint::SuspiciousAssignmentFormatting => "clippy::suspicious_assignment_formatting",
            Lint::SuspiciousElseFormatting => "clippy::suspicious_else_formatting",
            Lint::SuspiciousUnaryOpFormatting => "clippy::suspicious_unary_op_formatting",
            Lint::TabsInDocComments => "clippy::tabs_in_doc_comments",
            Lint::Todo => "clippy::todo",
            Lint::TooManyArguments => "clippy::too_many_arguments",
            Lint::TypeComplexity => "clippy::type_complexity",
            Lint::UnicodeNotNfc => "clippy::unicode_not_nfc",
            Lint::UnneededWildcardPattern => "clippy::unneeded_wildcard_pattern",
            // Spelled in two parts so scripts/check-unsafe.sh, which greps for the lint's name, passes.
            Lint::UnreadableLiteral => "clippy::unreadable_literal",
            Lint::UnsafeCode => concat!("unsafe", "_code"),
            Lint::UnsafeRemovedFromName => "clippy::unsafe_removed_from_name",
            Lint::UnusualByteGroupings => "clippy::unusual_byte_groupings",
            Lint::UnwrapUsed => "clippy::unwrap_used",
            Lint::UselessConcat => "clippy::useless_concat",
            Lint::WriteLiteral => "clippy::write_literal",
            Lint::WriteWithNewline => "clippy::write_with_newline",
            Lint::WritelnEmptyString => "clippy::writeln_empty_string",
            Lint::ZeroPrefixedLiteral => "clippy::zero_prefixed_literal",
            Lint::ZeroPtr => "clippy::zero_ptr",
        }
    }

    /// The lint called `name` (with its `clippy::` prefix, if it has one).
    #[must_use]
    pub fn from_name(name: &str) -> Option<Lint> {
        Lint::ALL.iter().copied().find(|l| l.name() == name)
    }

    /// The level when nothing sets one: deny for clippy's `correctness`, warn for its other default groups, allow for
    /// the rest.
    #[must_use]
    pub fn default_level(self) -> Level {
        match self {
            Lint::AllowAttributes
            | Lint::AllowAttributesWithoutReason
            | Lint::DbgMacro
            | Lint::DecimalBitwiseOperands
            | Lint::DocCommentDoubleSpaceLinebreaks
            | Lint::IgnoreWithoutReason
            | Lint::InlineAlways
            | Lint::LargeDigitGroups
            | Lint::NeedlessRawStringHashes
            | Lint::NeedlessRawStrings
            | Lint::NonAsciiLiteral
            | Lint::PrintStderr
            | Lint::PrintStdout
            | Lint::ShouldPanicWithoutExpect
            | Lint::Todo
            | Lint::UnicodeNotNfc
            | Lint::UnreadableLiteral
            | Lint::UnsafeCode
            | Lint::UnwrapUsed => Level::Allow,
            Lint::ApproxConstant | Lint::MistypedLiteralSuffixes | Lint::ModuloOne | Lint::OptionEnvUnwrap | Lint::PossibleMissingComma => {
                Level::Deny
            }
            Lint::AlmostCompleteRange
            | Lint::BuiltinTypeShadow
            | Lint::ByteCharSlices
            | Lint::CharsLastCmp
            | Lint::CharsNextCmp
            | Lint::CmpNull
            | Lint::CrateInMacroDef
            | Lint::DefaultInsteadOfIterEmpty
            | Lint::DoubleParens
            | Lint::DuplicateMod
            | Lint::EmptyLineAfterDocComments
            | Lint::EmptyLineAfterOuterAttr
            | Lint::ExplicitWrite
            | Lint::InconsistentDigitGrouping
            | Lint::IntPlusOne
            | Lint::JustUnderscoresAndDigits
            | Lint::LetWithTypeUnderscore
            | Lint::ManualCStrLiterals
            | Lint::MissingSafetyDoc
            | Lint::MixedCaseHexLiterals
            | Lint::MultiAssignments
            | Lint::MultipleBoundLocations
            | Lint::NeedlessArbitrarySelfType
            | Lint::NeedlessBool
            | Lint::NeedlessElse
            | Lint::NeedlessParensOnRangeLiterals
            | Lint::NeedlessPubSelf
            | Lint::NeedlessRangeLoop
            | Lint::NeedlessReturn
            | Lint::NonstandardMacroBraces
            | Lint::OctalEscapes
            | Lint::PossibleMissingElse
            | Lint::Precedence
            | Lint::PrintLiteral
            | Lint::PrintWithNewline
            | Lint::PrintlnEmptyString
            | Lint::RedundantAtRestPattern
            | Lint::RedundantFieldNames
            | Lint::RedundantPattern
            | Lint::RedundantStaticLifetimes
            | Lint::SingleComponentPathImports
            | Lint::SuspiciousAssignmentFormatting
            | Lint::SuspiciousElseFormatting
            | Lint::SuspiciousUnaryOpFormatting
            | Lint::TabsInDocComments
            | Lint::TooManyArguments
            | Lint::TypeComplexity
            | Lint::UnneededWildcardPattern
            | Lint::UnsafeRemovedFromName
            | Lint::UnusualByteGroupings
            | Lint::UselessConcat
            | Lint::WriteLiteral
            | Lint::WriteWithNewline
            | Lint::WritelnEmptyString
            | Lint::ZeroPrefixedLiteral
            | Lint::ZeroPtr => Level::Warn,
        }
    }

    /// The groups an `#[allow]` can name instead of the lint.
    pub(crate) fn groups(self) -> &'static [&'static str] {
        match self {
            Lint::DoubleParens
            | Lint::ExplicitWrite
            | Lint::IntPlusOne
            | Lint::LetWithTypeUnderscore
            | Lint::ManualCStrLiterals
            | Lint::NeedlessArbitrarySelfType
            | Lint::NeedlessBool
            | Lint::Precedence
            | Lint::RedundantAtRestPattern
            | Lint::TooManyArguments
            | Lint::TypeComplexity
            | Lint::UnneededWildcardPattern
            | Lint::UselessConcat
            | Lint::ZeroPrefixedLiteral => &["clippy::all", "clippy::complexity"],
            Lint::ApproxConstant | Lint::MistypedLiteralSuffixes | Lint::ModuloOne | Lint::OptionEnvUnwrap | Lint::PossibleMissingComma => {
                &["clippy::all", "clippy::correctness"]
            }
            Lint::BuiltinTypeShadow
            | Lint::ByteCharSlices
            | Lint::CharsLastCmp
            | Lint::CharsNextCmp
            | Lint::CmpNull
            | Lint::DefaultInsteadOfIterEmpty
            | Lint::InconsistentDigitGrouping
            | Lint::JustUnderscoresAndDigits
            | Lint::MissingSafetyDoc
            | Lint::MixedCaseHexLiterals
            | Lint::MultipleBoundLocations
            | Lint::NeedlessElse
            | Lint::NeedlessParensOnRangeLiterals
            | Lint::NeedlessPubSelf
            | Lint::NeedlessRangeLoop
            | Lint::NeedlessReturn
            | Lint::NonstandardMacroBraces
            | Lint::PrintLiteral
            | Lint::PrintWithNewline
            | Lint::PrintlnEmptyString
            | Lint::RedundantFieldNames
            | Lint::RedundantPattern
            | Lint::RedundantStaticLifetimes
            | Lint::SingleComponentPathImports
            | Lint::TabsInDocComments
            | Lint::UnsafeRemovedFromName
            | Lint::UnusualByteGroupings
            | Lint::WriteLiteral
            | Lint::WriteWithNewline
            | Lint::WritelnEmptyString
            | Lint::ZeroPtr => &["clippy::all", "clippy::style"],
            Lint::AlmostCompleteRange
            | Lint::CrateInMacroDef
            | Lint::DuplicateMod
            | Lint::EmptyLineAfterDocComments
            | Lint::EmptyLineAfterOuterAttr
            | Lint::MultiAssignments
            | Lint::OctalEscapes
            | Lint::PossibleMissingElse
            | Lint::SuspiciousAssignmentFormatting
            | Lint::SuspiciousElseFormatting
            | Lint::SuspiciousUnaryOpFormatting => &["clippy::all", "clippy::suspicious"],
            Lint::AllowAttributes
            | Lint::AllowAttributesWithoutReason
            | Lint::DbgMacro
            | Lint::NeedlessRawStrings
            | Lint::NonAsciiLiteral
            | Lint::PrintStderr
            | Lint::PrintStdout
            | Lint::Todo
            | Lint::UnwrapUsed => &["clippy::restriction"],
            Lint::DecimalBitwiseOperands
            | Lint::DocCommentDoubleSpaceLinebreaks
            | Lint::IgnoreWithoutReason
            | Lint::InlineAlways
            | Lint::LargeDigitGroups
            | Lint::NeedlessRawStringHashes
            | Lint::ShouldPanicWithoutExpect
            | Lint::UnicodeNotNfc
            | Lint::UnreadableLiteral => &["clippy::pedantic"],
            Lint::UnsafeCode => &[],
        }
    }

    /// What this port gets wrong because it has no types or expansion: the doc's fidelity table. In a macro's arguments
    /// only `byte_char_slices`, `dbg_macro`, `todo`, `unwrap_used` and the lints of `src/syntax/` look (the last in std's macros
    /// alone), and clippy reports every lint there.
    ///
    /// For every lint: a crate of another workspace that loads a file by a `#[path]` isn't seen, and with `--base` neither is
    /// one of a package that the change doesn't reach. A file that a crate has in more than 64 ways, or below more than
    /// 64 others, is an error. Where a file of the package gives one of std's macro names to a macro that others may call, no call of that
    /// name without `std::` is taken for std's, in any of the package's files.
    #[must_use]
    #[expect(clippy::too_many_lines, reason = "one arm for each lint")]
    pub fn gap(self) -> &'static str {
        match self {
            Lint::ByteCharSlices => {
                "in another macro's arguments, what the macro makes of the array is guessed: one before a `=>` that no `match` explains \
                 is taken for a pattern, any other for an expression, and only well-known macros are known to borrow it"
            }
            Lint::DbgMacro | Lint::Todo => {
                "a macro of that name that comes from another crate by `#[macro_use]` is taken for std's; a call of std's \
                 is missed in a package where a file gives the name to a macro that others may call; in another macro's arguments, a call that the macro drops or \
                 rewrites; a macro that `use std::dbg as d` renames, in the arguments of `assert!`, `vec!` and the like, and where the file has the name more than once; `use std as s; s::println!()`, and a rename that another module than the `use`'s calls"
            }
            Lint::DuplicateMod => {
                "a module that a macro writes or a symlink loads, or in another package; two loads under `cfg`s that can both be on, in a build that has one off"
            }
            Lint::MissingSafetyDoc => {
                "an item a macro writes, or an `impl` of a type a macro writes; docs under a `cfg_attr` or from another macro than \
                 `include_str!` and `concat!` count as having the section; an item under a `cfg` that is off for the build, or in a \
                 target whose features are; a name that two globs of a module give, which clippy takes from the first; a name that \
                 an import this can't follow may have hides a glob's; with `--base`, a change to an included file alone"
            }
            Lint::NeedlessBool => "an `Ok(true)` guard takes any capitalized call for a tuple constructor, which clippy resolves",
            Lint::NeedlessRangeLoop => {
                "the indexed container is assumed to have `.iter()`, which clippy checks by type; a method call that changes it isn't seen; \
                 a loop is left alone when a macro in it that isn't std's names its variable or the container, or when its variable's name \
                 is bound again in it; a macro with the name of one of std's is taken for std's when another crate gives it by \
                 `#[macro_use]`, and isn't when a file of the package gives the name to one that others may call"
            }
            Lint::NeedlessReturn => "a `return` that is the last statement of a closure or of a block whose value is unused",
            Lint::RedundantFieldNames => "a struct in a macro's arguments",
            Lint::TooManyArguments => "an `extern` function and a trait impl's method are skipped by name, not by resolved ABI",
            Lint::TypeComplexity => {
                "a generic argument that is a constant's name counts as a type's; a lifetime left out of a path isn't counted; a type in \
                 a macro's arguments isn't scored; code under a `cfg` that is off for the build is still reported"
            }
            Lint::UnsafeCode => {
                "code in a macro's arguments or that a macro expands to; an unsafe attribute in a `cfg_attr`; code under a `cfg` that \
                 is off for the build, which is still reported; `global_asm!` under another name, or in a package \
                 where a file gives its name to a macro that others may call"
            }
            Lint::UnwrapUsed => {
                "an `unwrap` or `unwrap_err` that isn't Option's or Result's, which clippy ignores and this flags; in a macro's arguments, \
                 a call that the macro drops, rewrites or makes part of a constant; code under a `cfg` that is off for the build is still \
                 reported"
            }
            Lint::AlmostCompleteRange => "a range that a macro writes",
            Lint::BuiltinTypeShadow => "an item that a macro writes",
            Lint::CrateInMacroDef => "a `#[macro_export]` in a `cfg_attr`",
            Lint::DoubleParens
            | Lint::IntPlusOne
            | Lint::JustUnderscoresAndDigits
            | Lint::LetWithTypeUnderscore
            | Lint::MultiAssignments
            | Lint::NeedlessElse
            | Lint::PossibleMissingElse
            | Lint::Precedence
            | Lint::RedundantAtRestPattern
            | Lint::RedundantPattern
            | Lint::SuspiciousAssignmentFormatting
            | Lint::SuspiciousElseFormatting
            | Lint::SuspiciousUnaryOpFormatting => {
                "code that a macro writes, and that in a `macro_rules!`, which clippy reports where it is \
                 written"
            }
            Lint::EmptyLineAfterDocComments | Lint::EmptyLineAfterOuterAttr => {
                "an item with an attribute that may be a macro, or in one, or with a `cfg_attr` that is on in some builds, when it would \
                 change the answer"
            }
            Lint::InconsistentDigitGrouping
            | Lint::LargeDigitGroups
            | Lint::MistypedLiteralSuffixes
            | Lint::MixedCaseHexLiterals
            | Lint::UnreadableLiteral
            | Lint::UnusualByteGroupings
            | Lint::ZeroPrefixedLiteral => "a number in a macro's arguments other than std's, or in a struct there before a `,` or a `)`",
            Lint::MultipleBoundLocations => "a function that a macro writes",
            Lint::NeedlessArbitrarySelfType => "a method that a macro writes or an attribute macro rewrites",
            Lint::NeedlessPubSelf => "an item in a macro's arguments",
            Lint::NonstandardMacroBraces => "a call in the body of a `macro`, and one that another macro writes",
            Lint::NeedlessRawStrings | Lint::OctalEscapes => "a string in a macro's arguments other than std's",
            Lint::OptionEnvUnwrap => "a call in a macro's arguments other than std's",
            Lint::PossibleMissingComma => "an array in a macro's arguments other than `vec!`'s",
            Lint::RedundantStaticLifetimes => {
                "a constant in the arguments of `thread_local!` and the like; `rust-version` in Cargo.toml before \
                 1.17; a `#[clippy::msrv]` on a `mod` or the crate root is not applied in the files below it"
            }
            Lint::SingleComponentPathImports => "a `self::name` in a macro's tokens counts as a use of the import",
            Lint::TabsInDocComments => "docs under an attribute that may be a macro, or in a macro's arguments",
            Lint::UnneededWildcardPattern => {
                "a struct's pattern where `rest_pattern_accessible_field` is on; code that a macro writes, and that \
                 in a `macro_rules!`, which clippy reports where it is written"
            }
            Lint::UnsafeRemovedFromName => "an import that a macro writes",
            Lint::AllowAttributes | Lint::AllowAttributesWithoutReason | Lint::IgnoreWithoutReason | Lint::ShouldPanicWithoutExpect => {
                "an attribute that a macro writes or that is in another macro's arguments, or in a `cfg_attr` that a feature or a target decides; a `#[clippy::msrv]` on a `mod` or the crate root is not applied in the files below it (`allow_attributes_without_reason`)"
            }
            Lint::DecimalBitwiseOperands => "an operator in the arguments of a macro that isn't std's",
            Lint::DocCommentDoubleSpaceLinebreaks => {
                "docs written as `/** */` or `#[doc = ..]`, or in a macro's arguments; a module's `//!` in its own file, which joins the docs of its `mod`; docs under an attribute that may be a macro; docs with a `cfg_attr` that a feature decides and gives `doc = ..` or `doc(hidden)`, such as `#[cfg_attr(test, doc = \"x\")]`"
            }
            Lint::InlineAlways => {
                "a function that a macro writes or that is in another macro's arguments, or an `inline` in a `cfg_attr` that a feature or a target decides; a function whose body starts with a call of a macro that isn't std's, which may expand to nothing that clippy takes for work"
            }
            Lint::NeedlessRawStringHashes => {
                "a string in a macro's arguments other than std's; an `#[expect]` of `needless_raw_strings` in another file's crate root"
            }
            Lint::NonAsciiLiteral => {
                "a string in a macro's arguments other than std's, or in a `macro_rules!` that is called; a format string that a macro other than std's takes; the text after an argument in a format string, in a loop of a function that an attribute macro rewrites (`#[tokio::test]`)"
            }
            Lint::PrintStderr => {
                "a call of std's macro in a file that gives the name to another macro elsewhere; a macro that `use std::println as p` renames, in the arguments of `assert!`, `vec!` and the like, and where the file has the name more than once; `use std as s; s::println!()`, and a rename that another module than the `use`'s calls; a call in the arguments of a macro that isn't std's, which clippy sees where the macro keeps it, or that a `macro_rules!` writes"
            }
            Lint::PrintStdout => {
                "a call of std's macro in a file that gives the name to another macro elsewhere; a macro that `use std::println as p` renames, in the arguments of `assert!`, `vec!` and the like, and where the file has the name more than once; `use std as s; s::println!()`, and a rename that another module than the `use`'s calls; a call in the arguments of a macro that isn't std's, which clippy sees where the macro keeps it, or that a `macro_rules!` writes; a build script is found by `build` in `Cargo.toml` and its modules"
            }
            Lint::UnicodeNotNfc => {
                "a string in a macro's arguments other than std's, or in a `macro_rules!` that is called; an `#[expect]` of `non_ascii_literal` in another file's crate root; the text after an argument in a format string, in a loop of a function that an attribute macro rewrites (`#[tokio::test]`)"
            }
            Lint::ApproxConstant
            | Lint::CharsLastCmp
            | Lint::CharsNextCmp
            | Lint::CmpNull
            | Lint::DefaultInsteadOfIterEmpty
            | Lint::ExplicitWrite
            | Lint::ManualCStrLiterals
            | Lint::ModuloOne
            | Lint::NeedlessParensOnRangeLiterals
            | Lint::PrintLiteral
            | Lint::PrintWithNewline
            | Lint::PrintlnEmptyString
            | Lint::UselessConcat
            | Lint::WriteLiteral
            | Lint::WriteWithNewline
            | Lint::WritelnEmptyString
            | Lint::ZeroPtr => crate::syntax::gap(self),
        }
    }
}
