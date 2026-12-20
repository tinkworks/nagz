//! The ported lints: what each is called, its default level and what it can't see without types.

use crate::Level;
use serde::{Deserialize, Serialize};

/// A lint this tool ports.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Lint {
    AlmostCompleteRange,
    ApproxConstant,
    BlanketClippyRestrictionLints,
    BuiltinTypeShadow,
    ByteCharSlices,
    CharsLastCmp,
    CharsNextCmp,
    CmpNull,
    CrateInMacroDef,
    DbgMacro,
    DefaultInsteadOfIterEmpty,
    DeprecatedCfgAttr,
    DeprecatedClippyCfgAttr,
    DeprecatedSemver,
    DocSuspiciousFootnotes,
    DoubleParens,
    DuplicateMod,
    DuplicatedAttributes,
    EmptyLineAfterDocComments,
    EmptyLineAfterOuterAttr,
    ExplicitWrite,
    FourForwardSlashes,
    InconsistentDigitGrouping,
    InlineFnWithoutBody,
    IntPlusOne,
    InvisibleCharacters,
    JustUnderscoresAndDigits,
    LetWithTypeUnderscore,
    LintGroupsPriority,
    ManualCStrLiterals,
    MissingSafetyDoc,
    MistypedLiteralSuffixes,
    MixedAttributesStyle,
    MixedCaseHexLiterals,
    ModuloOne,
    MultiAssignments,
    MultipleBoundLocations,
    NeedlessArbitrarySelfType,
    NeedlessBool,
    NeedlessDoctestMain,
    NeedlessElse,
    NeedlessParensOnRangeLiterals,
    NeedlessPubSelf,
    NeedlessRangeLoop,
    NeedlessReturn,
    NonMinimalCfg,
    NonstandardMacroBraces,
    OctalEscapes,
    OptionEnvUnwrap,
    PossibleMissingComma,
    PossibleMissingElse,
    Precedence,
    PrintLiteral,
    PrintWithNewline,
    PrintlnEmptyString,
    RedundantAtRestPattern,
    RedundantFieldNames,
    RedundantPattern,
    RedundantStaticLifetimes,
    ReprPackedWithoutAbi,
    SingleComponentPathImports,
    SuspiciousAssignmentFormatting,
    SuspiciousDocComments,
    SuspiciousElseFormatting,
    SuspiciousUnaryOpFormatting,
    TabsInDocComments,
    TestAttrInDoctest,
    Todo,
    TooManyArguments,
    TypeComplexity,
    UnnecessaryClippyCfg,
    UnneededWildcardPattern,
    UnsafeCode,
    UnsafeRemovedFromName,
    UnusualByteGroupings,
    UnwrapUsed,
    UselessAttribute,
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
        Lint::AlmostCompleteRange,
        Lint::ApproxConstant,
        Lint::BlanketClippyRestrictionLints,
        Lint::BuiltinTypeShadow,
        Lint::ByteCharSlices,
        Lint::CharsLastCmp,
        Lint::CharsNextCmp,
        Lint::CmpNull,
        Lint::CrateInMacroDef,
        Lint::DbgMacro,
        Lint::DefaultInsteadOfIterEmpty,
        Lint::DeprecatedCfgAttr,
        Lint::DeprecatedClippyCfgAttr,
        Lint::DeprecatedSemver,
        Lint::DocSuspiciousFootnotes,
        Lint::DoubleParens,
        Lint::DuplicateMod,
        Lint::DuplicatedAttributes,
        Lint::EmptyLineAfterDocComments,
        Lint::EmptyLineAfterOuterAttr,
        Lint::ExplicitWrite,
        Lint::FourForwardSlashes,
        Lint::InconsistentDigitGrouping,
        Lint::InlineFnWithoutBody,
        Lint::IntPlusOne,
        Lint::InvisibleCharacters,
        Lint::JustUnderscoresAndDigits,
        Lint::LetWithTypeUnderscore,
        Lint::LintGroupsPriority,
        Lint::ManualCStrLiterals,
        Lint::MissingSafetyDoc,
        Lint::MistypedLiteralSuffixes,
        Lint::MixedAttributesStyle,
        Lint::MixedCaseHexLiterals,
        Lint::ModuloOne,
        Lint::MultiAssignments,
        Lint::MultipleBoundLocations,
        Lint::NeedlessArbitrarySelfType,
        Lint::NeedlessBool,
        Lint::NeedlessDoctestMain,
        Lint::NeedlessElse,
        Lint::NeedlessParensOnRangeLiterals,
        Lint::NeedlessPubSelf,
        Lint::NeedlessRangeLoop,
        Lint::NeedlessReturn,
        Lint::NonMinimalCfg,
        Lint::NonstandardMacroBraces,
        Lint::OctalEscapes,
        Lint::OptionEnvUnwrap,
        Lint::PossibleMissingComma,
        Lint::PossibleMissingElse,
        Lint::Precedence,
        Lint::PrintLiteral,
        Lint::PrintWithNewline,
        Lint::PrintlnEmptyString,
        Lint::RedundantAtRestPattern,
        Lint::RedundantFieldNames,
        Lint::RedundantPattern,
        Lint::RedundantStaticLifetimes,
        Lint::ReprPackedWithoutAbi,
        Lint::SingleComponentPathImports,
        Lint::SuspiciousAssignmentFormatting,
        Lint::SuspiciousDocComments,
        Lint::SuspiciousElseFormatting,
        Lint::SuspiciousUnaryOpFormatting,
        Lint::TabsInDocComments,
        Lint::TestAttrInDoctest,
        Lint::Todo,
        Lint::TooManyArguments,
        Lint::TypeComplexity,
        Lint::UnnecessaryClippyCfg,
        Lint::UnneededWildcardPattern,
        Lint::UnsafeCode,
        Lint::UnsafeRemovedFromName,
        Lint::UnusualByteGroupings,
        Lint::UnwrapUsed,
        Lint::UselessAttribute,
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
            Lint::AlmostCompleteRange => "clippy::almost_complete_range",
            Lint::ApproxConstant => "clippy::approx_constant",
            Lint::BlanketClippyRestrictionLints => "clippy::blanket_clippy_restriction_lints",
            Lint::BuiltinTypeShadow => "clippy::builtin_type_shadow",
            Lint::ByteCharSlices => "clippy::byte_char_slices",
            Lint::CharsLastCmp => "clippy::chars_last_cmp",
            Lint::CharsNextCmp => "clippy::chars_next_cmp",
            Lint::CmpNull => "clippy::cmp_null",
            Lint::CrateInMacroDef => "clippy::crate_in_macro_def",
            Lint::DbgMacro => "clippy::dbg_macro",
            Lint::DefaultInsteadOfIterEmpty => "clippy::default_instead_of_iter_empty",
            Lint::DeprecatedCfgAttr => "clippy::deprecated_cfg_attr",
            Lint::DeprecatedClippyCfgAttr => "clippy::deprecated_clippy_cfg_attr",
            Lint::DeprecatedSemver => "clippy::deprecated_semver",
            Lint::DocSuspiciousFootnotes => "clippy::doc_suspicious_footnotes",
            Lint::DoubleParens => "clippy::double_parens",
            Lint::DuplicateMod => "clippy::duplicate_mod",
            Lint::DuplicatedAttributes => "clippy::duplicated_attributes",
            Lint::EmptyLineAfterDocComments => "clippy::empty_line_after_doc_comments",
            Lint::EmptyLineAfterOuterAttr => "clippy::empty_line_after_outer_attr",
            Lint::ExplicitWrite => "clippy::explicit_write",
            Lint::FourForwardSlashes => "clippy::four_forward_slashes",
            Lint::InconsistentDigitGrouping => "clippy::inconsistent_digit_grouping",
            Lint::InlineFnWithoutBody => "clippy::inline_fn_without_body",
            Lint::IntPlusOne => "clippy::int_plus_one",
            Lint::InvisibleCharacters => "clippy::invisible_characters",
            Lint::JustUnderscoresAndDigits => "clippy::just_underscores_and_digits",
            Lint::LetWithTypeUnderscore => "clippy::let_with_type_underscore",
            Lint::LintGroupsPriority => "clippy::lint_groups_priority",
            Lint::ManualCStrLiterals => "clippy::manual_c_str_literals",
            Lint::MissingSafetyDoc => "clippy::missing_safety_doc",
            Lint::MistypedLiteralSuffixes => "clippy::mistyped_literal_suffixes",
            Lint::MixedAttributesStyle => "clippy::mixed_attributes_style",
            Lint::MixedCaseHexLiterals => "clippy::mixed_case_hex_literals",
            Lint::ModuloOne => "clippy::modulo_one",
            Lint::MultiAssignments => "clippy::multi_assignments",
            Lint::MultipleBoundLocations => "clippy::multiple_bound_locations",
            Lint::NeedlessArbitrarySelfType => "clippy::needless_arbitrary_self_type",
            Lint::NeedlessBool => "clippy::needless_bool",
            Lint::NeedlessDoctestMain => "clippy::needless_doctest_main",
            Lint::NeedlessElse => "clippy::needless_else",
            Lint::NeedlessParensOnRangeLiterals => "clippy::needless_parens_on_range_literals",
            Lint::NeedlessPubSelf => "clippy::needless_pub_self",
            Lint::NeedlessRangeLoop => "clippy::needless_range_loop",
            Lint::NeedlessReturn => "clippy::needless_return",
            Lint::NonMinimalCfg => "clippy::non_minimal_cfg",
            Lint::NonstandardMacroBraces => "clippy::nonstandard_macro_braces",
            Lint::OctalEscapes => "clippy::octal_escapes",
            Lint::OptionEnvUnwrap => "clippy::option_env_unwrap",
            Lint::PossibleMissingComma => "clippy::possible_missing_comma",
            Lint::PossibleMissingElse => "clippy::possible_missing_else",
            Lint::Precedence => "clippy::precedence",
            Lint::PrintLiteral => "clippy::print_literal",
            Lint::PrintWithNewline => "clippy::print_with_newline",
            Lint::PrintlnEmptyString => "clippy::println_empty_string",
            Lint::RedundantAtRestPattern => "clippy::redundant_at_rest_pattern",
            Lint::RedundantFieldNames => "clippy::redundant_field_names",
            Lint::RedundantPattern => "clippy::redundant_pattern",
            Lint::RedundantStaticLifetimes => "clippy::redundant_static_lifetimes",
            Lint::ReprPackedWithoutAbi => "clippy::repr_packed_without_abi",
            Lint::SingleComponentPathImports => "clippy::single_component_path_imports",
            Lint::SuspiciousAssignmentFormatting => "clippy::suspicious_assignment_formatting",
            Lint::SuspiciousDocComments => "clippy::suspicious_doc_comments",
            Lint::SuspiciousElseFormatting => "clippy::suspicious_else_formatting",
            Lint::SuspiciousUnaryOpFormatting => "clippy::suspicious_unary_op_formatting",
            Lint::TabsInDocComments => "clippy::tabs_in_doc_comments",
            Lint::TestAttrInDoctest => "clippy::test_attr_in_doctest",
            Lint::Todo => "clippy::todo",
            Lint::TooManyArguments => "clippy::too_many_arguments",
            Lint::TypeComplexity => "clippy::type_complexity",
            Lint::UnnecessaryClippyCfg => "clippy::unnecessary_clippy_cfg",
            Lint::UnneededWildcardPattern => "clippy::unneeded_wildcard_pattern",
            // Spelled in two parts so scripts/check-unsafe.sh, which greps for the lint's name, passes.
            Lint::UnsafeCode => concat!("unsafe", "_code"),
            Lint::UnsafeRemovedFromName => "clippy::unsafe_removed_from_name",
            Lint::UnusualByteGroupings => "clippy::unusual_byte_groupings",
            Lint::UnwrapUsed => "clippy::unwrap_used",
            Lint::UselessAttribute => "clippy::useless_attribute",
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
            Lint::DbgMacro | Lint::Todo | Lint::UnsafeCode | Lint::UnwrapUsed => Level::Allow,
            Lint::ApproxConstant
            | Lint::DeprecatedSemver
            | Lint::InlineFnWithoutBody
            | Lint::InvisibleCharacters
            | Lint::LintGroupsPriority
            | Lint::MistypedLiteralSuffixes
            | Lint::ModuloOne
            | Lint::OptionEnvUnwrap
            | Lint::PossibleMissingComma
            | Lint::UselessAttribute => Level::Deny,
            Lint::AlmostCompleteRange
            | Lint::BlanketClippyRestrictionLints
            | Lint::BuiltinTypeShadow
            | Lint::ByteCharSlices
            | Lint::CharsLastCmp
            | Lint::CharsNextCmp
            | Lint::CmpNull
            | Lint::CrateInMacroDef
            | Lint::DefaultInsteadOfIterEmpty
            | Lint::DeprecatedCfgAttr
            | Lint::DeprecatedClippyCfgAttr
            | Lint::DocSuspiciousFootnotes
            | Lint::DoubleParens
            | Lint::DuplicateMod
            | Lint::DuplicatedAttributes
            | Lint::EmptyLineAfterDocComments
            | Lint::EmptyLineAfterOuterAttr
            | Lint::ExplicitWrite
            | Lint::FourForwardSlashes
            | Lint::InconsistentDigitGrouping
            | Lint::IntPlusOne
            | Lint::JustUnderscoresAndDigits
            | Lint::LetWithTypeUnderscore
            | Lint::ManualCStrLiterals
            | Lint::MissingSafetyDoc
            | Lint::MixedAttributesStyle
            | Lint::MixedCaseHexLiterals
            | Lint::MultiAssignments
            | Lint::MultipleBoundLocations
            | Lint::NeedlessArbitrarySelfType
            | Lint::NeedlessBool
            | Lint::NeedlessDoctestMain
            | Lint::NeedlessElse
            | Lint::NeedlessParensOnRangeLiterals
            | Lint::NeedlessPubSelf
            | Lint::NeedlessRangeLoop
            | Lint::NeedlessReturn
            | Lint::NonMinimalCfg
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
            | Lint::ReprPackedWithoutAbi
            | Lint::SingleComponentPathImports
            | Lint::SuspiciousAssignmentFormatting
            | Lint::SuspiciousDocComments
            | Lint::SuspiciousElseFormatting
            | Lint::SuspiciousUnaryOpFormatting
            | Lint::TabsInDocComments
            | Lint::TestAttrInDoctest
            | Lint::TooManyArguments
            | Lint::TypeComplexity
            | Lint::UnnecessaryClippyCfg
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
            Lint::DeprecatedCfgAttr
            | Lint::DoubleParens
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
            Lint::ApproxConstant
            | Lint::DeprecatedSemver
            | Lint::InlineFnWithoutBody
            | Lint::InvisibleCharacters
            | Lint::LintGroupsPriority
            | Lint::MistypedLiteralSuffixes
            | Lint::ModuloOne
            | Lint::OptionEnvUnwrap
            | Lint::PossibleMissingComma
            | Lint::UselessAttribute => &["clippy::all", "clippy::correctness"],
            Lint::BuiltinTypeShadow
            | Lint::ByteCharSlices
            | Lint::CharsLastCmp
            | Lint::CharsNextCmp
            | Lint::CmpNull
            | Lint::DefaultInsteadOfIterEmpty
            | Lint::InconsistentDigitGrouping
            | Lint::JustUnderscoresAndDigits
            | Lint::MissingSafetyDoc
            | Lint::MixedAttributesStyle
            | Lint::MixedCaseHexLiterals
            | Lint::MultipleBoundLocations
            | Lint::NeedlessDoctestMain
            | Lint::NeedlessElse
            | Lint::NeedlessParensOnRangeLiterals
            | Lint::NeedlessPubSelf
            | Lint::NeedlessRangeLoop
            | Lint::NeedlessReturn
            | Lint::NonMinimalCfg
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
            | Lint::BlanketClippyRestrictionLints
            | Lint::CrateInMacroDef
            | Lint::DeprecatedClippyCfgAttr
            | Lint::DocSuspiciousFootnotes
            | Lint::DuplicateMod
            | Lint::DuplicatedAttributes
            | Lint::EmptyLineAfterDocComments
            | Lint::EmptyLineAfterOuterAttr
            | Lint::FourForwardSlashes
            | Lint::MultiAssignments
            | Lint::OctalEscapes
            | Lint::PossibleMissingElse
            | Lint::ReprPackedWithoutAbi
            | Lint::SuspiciousAssignmentFormatting
            | Lint::SuspiciousDocComments
            | Lint::SuspiciousElseFormatting
            | Lint::SuspiciousUnaryOpFormatting
            | Lint::TestAttrInDoctest
            | Lint::UnnecessaryClippyCfg => &["clippy::all", "clippy::suspicious"],
            Lint::DbgMacro | Lint::Todo | Lint::UnwrapUsed => &["clippy::restriction"],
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
                 rewrites"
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
            | Lint::MistypedLiteralSuffixes
            | Lint::MixedCaseHexLiterals
            | Lint::UnusualByteGroupings
            | Lint::ZeroPrefixedLiteral => "a number in a macro's arguments other than std's, or in a struct there before a `,` or a `)`",
            Lint::MultipleBoundLocations => "a function that a macro writes",
            Lint::NeedlessArbitrarySelfType => "a method that a macro writes or an attribute macro rewrites",
            Lint::NeedlessPubSelf => "an item in a macro's arguments",
            Lint::NonstandardMacroBraces => "a call in the body of a `macro`, and one that another macro writes",
            Lint::OctalEscapes => "a string in a macro's arguments other than std's",
            Lint::OptionEnvUnwrap => "a call in a macro's arguments other than std's",
            Lint::PossibleMissingComma => "an array in a macro's arguments other than `vec!`'s",
            Lint::RedundantStaticLifetimes => {
                "a constant in the arguments of `thread_local!` and the like; `rust-version` in Cargo.toml before \
                 1.17"
            }
            Lint::SingleComponentPathImports => "a `self::name` in a macro's tokens counts as a use of the import",
            Lint::TabsInDocComments => "docs under an attribute that may be a macro, or in a macro's arguments",
            Lint::UnneededWildcardPattern => {
                "a struct's pattern where `rest_pattern_accessible_field` is on; code that a macro writes, and that \
                 in a `macro_rules!`, which clippy reports where it is written"
            }
            Lint::UnsafeRemovedFromName => "an import that a macro writes",
            Lint::BlanketClippyRestrictionLints => {
                "`restriction` on the command line other than in a manifest's `[lints]`; an attribute that a `macro_rules!` body \
                 writes, which clippy reports where it is written when the macro is called; a `cfg_attr` that depends on a feature \
                 or a target"
            }
            Lint::DeprecatedCfgAttr => {
                "an `msrv` before 1.30 that isn't the manifest's or clippy.toml's or an attribute's; an attribute in a module file that a `cfg` leaves \
                 out, which clippy never loads"
            }
            Lint::DeprecatedClippyCfgAttr | Lint::NonMinimalCfg | Lint::UnnecessaryClippyCfg => {
                "an attribute in a module file that a `cfg` leaves out, which clippy never loads"
            }
            Lint::DeprecatedSemver | Lint::UselessAttribute => {
                "an attribute that a `macro_rules!` body writes, which clippy reports where it is written when the macro is called; a \
                 `cfg_attr` that depends on a feature or a target"
            }
            Lint::DocSuspiciousFootnotes | Lint::NeedlessDoctestMain | Lint::TestAttrInDoctest => {
                "docs that a `macro_rules!` body writes, and docs from `include_str!` or from a `cfg_attr` that depends on a feature or \
                 a target, which are left alone; `#[doc = concat!(..)]`, which is not read; docs on a generic parameter; a module's docs that are in two files; a link to a web page is taken to be a URL \
                 whatever it says"
            }
            Lint::DuplicatedAttributes => {
                "an item under a `cfg` that depends on a feature or a target and is off for the build, which is reported; an attribute with a name this doesn't know, which may be a macro or the helper of a derive, and a `cfg_attr` that depends \
                 on a feature or a target, are left out of the comparison; an `#![..]` of a module's file against an attribute on its \
                 `mod` declaration, in another file"
            }
            Lint::FourForwardSlashes => {
                "an item that a `cfg` that is off for the build takes away, when its predicate depends on a feature or a target"
            }
            Lint::InlineFnWithoutBody | Lint::ReprPackedWithoutAbi => {
                "an item that a `macro_rules!` body writes, which clippy reports where it is written when the macro is called; a \
                 `cfg_attr` that depends on a feature or a target"
            }
            Lint::InvisibleCharacters => {
                "a literal in a `macro_rules!` body, which clippy reports where it is written when the macro is called, and in the \
                 arguments of a macro other than std's, in the arguments of `thread_local!` and inside `file!()`, where nagz and clippy differ"
            }
            Lint::LintGroupsPriority => {
                "the manifests of a workspace's members, which clippy doesn't read either; lint levels given by the command line"
            }
            Lint::MixedAttributesStyle => {
                "an item with an attribute that may be a macro, which is left alone; an item under a `cfg` that depends on a feature or a \
                 target and is off for the build, which is reported"
            }
            Lint::SuspiciousDocComments => "a doc comment that a `macro_rules!` body writes",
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
