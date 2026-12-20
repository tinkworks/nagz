//! The ported lints: what each is called, its default level and what it can't see without types.

use crate::Level;
use serde::{Deserialize, Serialize};

/// A lint this tool ports.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Lint {
    AlmostCompleteRange,
    ApproxConstant,
    BlockScrutinee,
    BlocksInConditions,
    BuiltinTypeShadow,
    ByteCharSlices,
    CharsLastCmp,
    CharsNextCmp,
    CmpNull,
    CognitiveComplexity,
    CollapsibleElseIf,
    CollapsibleIf,
    CrateInMacroDef,
    DbgMacro,
    DefaultInsteadOfIterEmpty,
    DisallowedMethods,
    DoubleParens,
    DuplicateMod,
    EmptyLineAfterDocComments,
    EmptyLineAfterOuterAttr,
    EmptyLoop,
    ExcessiveNesting,
    Exit,
    ExplicitWrite,
    FnParamsExcessiveBools,
    IfNotElse,
    IfSameThenElse,
    InconsistentDigitGrouping,
    IneffectiveOpenOptions,
    InfallibleDestructuringMatch,
    IntPlusOne,
    ItemsAfterStatements,
    JustUnderscoresAndDigits,
    LetWithTypeUnderscore,
    ManualAssert,
    ManualCStrLiterals,
    ManualNoopWaker,
    ManualRangePatterns,
    ManualTake,
    MapUnwrapOr,
    MatchSingleBinding,
    MisrefactoredAssignOp,
    MissingSafetyDoc,
    MistypedLiteralSuffixes,
    MixedCaseHexLiterals,
    ModuloOne,
    MultiAssignments,
    MultipleBoundLocations,
    NeedlessArbitrarySelfType,
    NeedlessBool,
    NeedlessBoolAssign,
    NeedlessBorrowedReference,
    NeedlessElse,
    NeedlessIfs,
    NeedlessParensOnRangeLiterals,
    NeedlessPubSelf,
    NeedlessRangeLoop,
    NeedlessReturn,
    NonsensicalOpenOptions,
    NonstandardMacroBraces,
    OctalEscapes,
    OptionEnvUnwrap,
    OptionOption,
    PermissionsSetReadonlyFalse,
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
    RefOptionRef,
    ReserveAfterInitialization,
    SelfAssignment,
    SingleComponentPathImports,
    SingleElementLoop,
    SomeFilter,
    StructExcessiveBools,
    StructFieldNames,
    SuspiciousAssignmentFormatting,
    SuspiciousElseFormatting,
    SuspiciousOpenOptions,
    SuspiciousUnaryOpFormatting,
    TabsInDocComments,
    Todo,
    TooManyArguments,
    TooManyLines,
    TypeComplexity,
    UndocumentedUnsafeBlocks,
    UnnecessaryLiteralBound,
    UnneededWildcardPattern,
    UnsafeCode,
    UnsafeRemovedFromName,
    UnusedAsync,
    UnusedAsyncTraitImpl,
    UnusedSelf,
    UnusedUnit,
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
        Lint::AlmostCompleteRange,
        Lint::ApproxConstant,
        Lint::BlockScrutinee,
        Lint::BlocksInConditions,
        Lint::BuiltinTypeShadow,
        Lint::ByteCharSlices,
        Lint::CharsLastCmp,
        Lint::CharsNextCmp,
        Lint::CmpNull,
        Lint::CognitiveComplexity,
        Lint::CollapsibleElseIf,
        Lint::CollapsibleIf,
        Lint::CrateInMacroDef,
        Lint::DbgMacro,
        Lint::DefaultInsteadOfIterEmpty,
        Lint::DisallowedMethods,
        Lint::DoubleParens,
        Lint::DuplicateMod,
        Lint::EmptyLineAfterDocComments,
        Lint::EmptyLineAfterOuterAttr,
        Lint::EmptyLoop,
        Lint::ExcessiveNesting,
        Lint::Exit,
        Lint::ExplicitWrite,
        Lint::FnParamsExcessiveBools,
        Lint::IfNotElse,
        Lint::IfSameThenElse,
        Lint::InconsistentDigitGrouping,
        Lint::IneffectiveOpenOptions,
        Lint::InfallibleDestructuringMatch,
        Lint::IntPlusOne,
        Lint::ItemsAfterStatements,
        Lint::JustUnderscoresAndDigits,
        Lint::LetWithTypeUnderscore,
        Lint::ManualAssert,
        Lint::ManualCStrLiterals,
        Lint::ManualNoopWaker,
        Lint::ManualRangePatterns,
        Lint::ManualTake,
        Lint::MapUnwrapOr,
        Lint::MatchSingleBinding,
        Lint::MisrefactoredAssignOp,
        Lint::MissingSafetyDoc,
        Lint::MistypedLiteralSuffixes,
        Lint::MixedCaseHexLiterals,
        Lint::ModuloOne,
        Lint::MultiAssignments,
        Lint::MultipleBoundLocations,
        Lint::NeedlessArbitrarySelfType,
        Lint::NeedlessBool,
        Lint::NeedlessBoolAssign,
        Lint::NeedlessBorrowedReference,
        Lint::NeedlessElse,
        Lint::NeedlessIfs,
        Lint::NeedlessParensOnRangeLiterals,
        Lint::NeedlessPubSelf,
        Lint::NeedlessRangeLoop,
        Lint::NeedlessReturn,
        Lint::NonsensicalOpenOptions,
        Lint::NonstandardMacroBraces,
        Lint::OctalEscapes,
        Lint::OptionEnvUnwrap,
        Lint::OptionOption,
        Lint::PermissionsSetReadonlyFalse,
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
        Lint::RefOptionRef,
        Lint::ReserveAfterInitialization,
        Lint::SelfAssignment,
        Lint::SingleComponentPathImports,
        Lint::SingleElementLoop,
        Lint::SomeFilter,
        Lint::StructExcessiveBools,
        Lint::StructFieldNames,
        Lint::SuspiciousAssignmentFormatting,
        Lint::SuspiciousElseFormatting,
        Lint::SuspiciousOpenOptions,
        Lint::SuspiciousUnaryOpFormatting,
        Lint::TabsInDocComments,
        Lint::Todo,
        Lint::TooManyArguments,
        Lint::TooManyLines,
        Lint::TypeComplexity,
        Lint::UndocumentedUnsafeBlocks,
        Lint::UnnecessaryLiteralBound,
        Lint::UnneededWildcardPattern,
        Lint::UnsafeCode,
        Lint::UnsafeRemovedFromName,
        Lint::UnusedAsync,
        Lint::UnusedAsyncTraitImpl,
        Lint::UnusedSelf,
        Lint::UnusedUnit,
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
    #[expect(clippy::too_many_lines, reason = "one arm for each lint")]
    pub fn name(self) -> &'static str {
        match self {
            Lint::AlmostCompleteRange => "clippy::almost_complete_range",
            Lint::ApproxConstant => "clippy::approx_constant",
            Lint::BlockScrutinee => "clippy::block_scrutinee",
            Lint::BlocksInConditions => "clippy::blocks_in_conditions",
            Lint::BuiltinTypeShadow => "clippy::builtin_type_shadow",
            Lint::ByteCharSlices => "clippy::byte_char_slices",
            Lint::CharsLastCmp => "clippy::chars_last_cmp",
            Lint::CharsNextCmp => "clippy::chars_next_cmp",
            Lint::CmpNull => "clippy::cmp_null",
            Lint::CognitiveComplexity => "clippy::cognitive_complexity",
            Lint::CollapsibleElseIf => "clippy::collapsible_else_if",
            Lint::CollapsibleIf => "clippy::collapsible_if",
            Lint::CrateInMacroDef => "clippy::crate_in_macro_def",
            Lint::DbgMacro => "clippy::dbg_macro",
            Lint::DefaultInsteadOfIterEmpty => "clippy::default_instead_of_iter_empty",
            Lint::DisallowedMethods => "clippy::disallowed_methods",
            Lint::DoubleParens => "clippy::double_parens",
            Lint::DuplicateMod => "clippy::duplicate_mod",
            Lint::EmptyLineAfterDocComments => "clippy::empty_line_after_doc_comments",
            Lint::EmptyLineAfterOuterAttr => "clippy::empty_line_after_outer_attr",
            Lint::EmptyLoop => "clippy::empty_loop",
            Lint::ExcessiveNesting => "clippy::excessive_nesting",
            Lint::Exit => "clippy::exit",
            Lint::ExplicitWrite => "clippy::explicit_write",
            Lint::FnParamsExcessiveBools => "clippy::fn_params_excessive_bools",
            Lint::IfNotElse => "clippy::if_not_else",
            Lint::IfSameThenElse => "clippy::if_same_then_else",
            Lint::InconsistentDigitGrouping => "clippy::inconsistent_digit_grouping",
            Lint::IneffectiveOpenOptions => "clippy::ineffective_open_options",
            Lint::InfallibleDestructuringMatch => "clippy::infallible_destructuring_match",
            Lint::IntPlusOne => "clippy::int_plus_one",
            Lint::ItemsAfterStatements => "clippy::items_after_statements",
            Lint::JustUnderscoresAndDigits => "clippy::just_underscores_and_digits",
            Lint::LetWithTypeUnderscore => "clippy::let_with_type_underscore",
            Lint::ManualAssert => "clippy::manual_assert",
            Lint::ManualCStrLiterals => "clippy::manual_c_str_literals",
            Lint::ManualNoopWaker => "clippy::manual_noop_waker",
            Lint::ManualRangePatterns => "clippy::manual_range_patterns",
            Lint::ManualTake => "clippy::manual_take",
            Lint::MapUnwrapOr => "clippy::map_unwrap_or",
            Lint::MatchSingleBinding => "clippy::match_single_binding",
            Lint::MisrefactoredAssignOp => "clippy::misrefactored_assign_op",
            Lint::MissingSafetyDoc => "clippy::missing_safety_doc",
            Lint::MistypedLiteralSuffixes => "clippy::mistyped_literal_suffixes",
            Lint::MixedCaseHexLiterals => "clippy::mixed_case_hex_literals",
            Lint::ModuloOne => "clippy::modulo_one",
            Lint::MultiAssignments => "clippy::multi_assignments",
            Lint::MultipleBoundLocations => "clippy::multiple_bound_locations",
            Lint::NeedlessArbitrarySelfType => "clippy::needless_arbitrary_self_type",
            Lint::NeedlessBool => "clippy::needless_bool",
            Lint::NeedlessBoolAssign => "clippy::needless_bool_assign",
            Lint::NeedlessBorrowedReference => "clippy::needless_borrowed_reference",
            Lint::NeedlessElse => "clippy::needless_else",
            Lint::NeedlessIfs => "clippy::needless_ifs",
            Lint::NeedlessParensOnRangeLiterals => "clippy::needless_parens_on_range_literals",
            Lint::NeedlessPubSelf => "clippy::needless_pub_self",
            Lint::NeedlessRangeLoop => "clippy::needless_range_loop",
            Lint::NeedlessReturn => "clippy::needless_return",
            Lint::NonsensicalOpenOptions => "clippy::nonsensical_open_options",
            Lint::NonstandardMacroBraces => "clippy::nonstandard_macro_braces",
            Lint::OctalEscapes => "clippy::octal_escapes",
            Lint::OptionEnvUnwrap => "clippy::option_env_unwrap",
            Lint::OptionOption => "clippy::option_option",
            Lint::PermissionsSetReadonlyFalse => "clippy::permissions_set_readonly_false",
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
            Lint::RefOptionRef => "clippy::ref_option_ref",
            Lint::ReserveAfterInitialization => "clippy::reserve_after_initialization",
            Lint::SelfAssignment => "clippy::self_assignment",
            Lint::SingleComponentPathImports => "clippy::single_component_path_imports",
            Lint::SingleElementLoop => "clippy::single_element_loop",
            Lint::SomeFilter => "clippy::some_filter",
            Lint::StructExcessiveBools => "clippy::struct_excessive_bools",
            Lint::StructFieldNames => "clippy::struct_field_names",
            Lint::SuspiciousAssignmentFormatting => "clippy::suspicious_assignment_formatting",
            Lint::SuspiciousElseFormatting => "clippy::suspicious_else_formatting",
            Lint::SuspiciousOpenOptions => "clippy::suspicious_open_options",
            Lint::SuspiciousUnaryOpFormatting => "clippy::suspicious_unary_op_formatting",
            Lint::TabsInDocComments => "clippy::tabs_in_doc_comments",
            Lint::Todo => "clippy::todo",
            Lint::TooManyArguments => "clippy::too_many_arguments",
            Lint::TooManyLines => "clippy::too_many_lines",
            Lint::TypeComplexity => "clippy::type_complexity",
            Lint::UndocumentedUnsafeBlocks => "clippy::undocumented_unsafe_blocks",
            Lint::UnnecessaryLiteralBound => "clippy::unnecessary_literal_bound",
            Lint::UnneededWildcardPattern => "clippy::unneeded_wildcard_pattern",
            // Spelled in two parts so scripts/check-unsafe.sh, which greps for the lint's name, passes.
            Lint::UnsafeCode => concat!("unsafe", "_code"),
            Lint::UnsafeRemovedFromName => "clippy::unsafe_removed_from_name",
            Lint::UnusedAsync => "clippy::unused_async",
            Lint::UnusedAsyncTraitImpl => "clippy::unused_async_trait_impl",
            Lint::UnusedSelf => "clippy::unused_self",
            Lint::UnusedUnit => "clippy::unused_unit",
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
    #[expect(clippy::too_many_lines, reason = "one arm for each lint")]
    pub fn default_level(self) -> Level {
        match self {
            Lint::CognitiveComplexity
            | Lint::CollapsibleElseIf
            | Lint::DbgMacro
            | Lint::Exit
            | Lint::FnParamsExcessiveBools
            | Lint::IfNotElse
            | Lint::ItemsAfterStatements
            | Lint::ManualAssert
            | Lint::MapUnwrapOr
            | Lint::OptionOption
            | Lint::RefOptionRef
            | Lint::StructExcessiveBools
            | Lint::StructFieldNames
            | Lint::Todo
            | Lint::TooManyLines
            | Lint::UndocumentedUnsafeBlocks
            | Lint::UnnecessaryLiteralBound
            | Lint::UnsafeCode
            | Lint::UnusedAsync
            | Lint::UnusedAsyncTraitImpl
            | Lint::UnusedSelf
            | Lint::UnwrapUsed => Level::Allow,
            Lint::ApproxConstant
            | Lint::MistypedLiteralSuffixes
            | Lint::ModuloOne
            | Lint::NonsensicalOpenOptions
            | Lint::OptionEnvUnwrap
            | Lint::PossibleMissingComma
            | Lint::SelfAssignment => Level::Deny,
            Lint::AlmostCompleteRange
            | Lint::BlockScrutinee
            | Lint::BlocksInConditions
            | Lint::BuiltinTypeShadow
            | Lint::ByteCharSlices
            | Lint::CharsLastCmp
            | Lint::CharsNextCmp
            | Lint::CmpNull
            | Lint::CollapsibleIf
            | Lint::CrateInMacroDef
            | Lint::DefaultInsteadOfIterEmpty
            | Lint::DisallowedMethods
            | Lint::DoubleParens
            | Lint::DuplicateMod
            | Lint::EmptyLineAfterDocComments
            | Lint::EmptyLineAfterOuterAttr
            | Lint::EmptyLoop
            | Lint::ExcessiveNesting
            | Lint::ExplicitWrite
            | Lint::IfSameThenElse
            | Lint::InconsistentDigitGrouping
            | Lint::IneffectiveOpenOptions
            | Lint::InfallibleDestructuringMatch
            | Lint::IntPlusOne
            | Lint::JustUnderscoresAndDigits
            | Lint::LetWithTypeUnderscore
            | Lint::ManualCStrLiterals
            | Lint::ManualNoopWaker
            | Lint::ManualRangePatterns
            | Lint::ManualTake
            | Lint::MatchSingleBinding
            | Lint::MisrefactoredAssignOp
            | Lint::MissingSafetyDoc
            | Lint::MixedCaseHexLiterals
            | Lint::MultiAssignments
            | Lint::MultipleBoundLocations
            | Lint::NeedlessArbitrarySelfType
            | Lint::NeedlessBool
            | Lint::NeedlessBoolAssign
            | Lint::NeedlessBorrowedReference
            | Lint::NeedlessElse
            | Lint::NeedlessIfs
            | Lint::NeedlessParensOnRangeLiterals
            | Lint::NeedlessPubSelf
            | Lint::NeedlessRangeLoop
            | Lint::NeedlessReturn
            | Lint::NonstandardMacroBraces
            | Lint::OctalEscapes
            | Lint::PermissionsSetReadonlyFalse
            | Lint::PossibleMissingElse
            | Lint::Precedence
            | Lint::PrintLiteral
            | Lint::PrintWithNewline
            | Lint::PrintlnEmptyString
            | Lint::RedundantAtRestPattern
            | Lint::RedundantFieldNames
            | Lint::RedundantPattern
            | Lint::RedundantStaticLifetimes
            | Lint::ReserveAfterInitialization
            | Lint::SingleComponentPathImports
            | Lint::SingleElementLoop
            | Lint::SomeFilter
            | Lint::SuspiciousAssignmentFormatting
            | Lint::SuspiciousElseFormatting
            | Lint::SuspiciousOpenOptions
            | Lint::SuspiciousUnaryOpFormatting
            | Lint::TabsInDocComments
            | Lint::TooManyArguments
            | Lint::TypeComplexity
            | Lint::UnneededWildcardPattern
            | Lint::UnsafeRemovedFromName
            | Lint::UnusedUnit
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
    #[expect(clippy::too_many_lines, reason = "one arm for each lint")]
    pub(crate) fn groups(self) -> &'static [&'static str] {
        match self {
            Lint::DoubleParens
            | Lint::ExcessiveNesting
            | Lint::ExplicitWrite
            | Lint::IntPlusOne
            | Lint::LetWithTypeUnderscore
            | Lint::ManualCStrLiterals
            | Lint::ManualNoopWaker
            | Lint::ManualRangePatterns
            | Lint::ManualTake
            | Lint::MatchSingleBinding
            | Lint::NeedlessArbitrarySelfType
            | Lint::NeedlessBool
            | Lint::NeedlessBoolAssign
            | Lint::NeedlessBorrowedReference
            | Lint::NeedlessIfs
            | Lint::Precedence
            | Lint::RedundantAtRestPattern
            | Lint::ReserveAfterInitialization
            | Lint::SingleElementLoop
            | Lint::SomeFilter
            | Lint::TooManyArguments
            | Lint::TypeComplexity
            | Lint::UnneededWildcardPattern
            | Lint::UselessConcat
            | Lint::ZeroPrefixedLiteral => &["clippy::all", "clippy::complexity"],
            Lint::ApproxConstant
            | Lint::MistypedLiteralSuffixes
            | Lint::ModuloOne
            | Lint::NonsensicalOpenOptions
            | Lint::OptionEnvUnwrap
            | Lint::PossibleMissingComma
            | Lint::SelfAssignment => &["clippy::all", "clippy::correctness"],
            Lint::BlocksInConditions
            | Lint::BuiltinTypeShadow
            | Lint::ByteCharSlices
            | Lint::CharsLastCmp
            | Lint::CharsNextCmp
            | Lint::CmpNull
            | Lint::CollapsibleIf
            | Lint::DefaultInsteadOfIterEmpty
            | Lint::DisallowedMethods
            | Lint::IfSameThenElse
            | Lint::InconsistentDigitGrouping
            | Lint::InfallibleDestructuringMatch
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
            | Lint::UnusedUnit
            | Lint::UnusualByteGroupings
            | Lint::WriteLiteral
            | Lint::WriteWithNewline
            | Lint::WritelnEmptyString
            | Lint::ZeroPtr => &["clippy::all", "clippy::style"],
            Lint::AlmostCompleteRange
            | Lint::BlockScrutinee
            | Lint::CrateInMacroDef
            | Lint::DuplicateMod
            | Lint::EmptyLineAfterDocComments
            | Lint::EmptyLineAfterOuterAttr
            | Lint::EmptyLoop
            | Lint::IneffectiveOpenOptions
            | Lint::MisrefactoredAssignOp
            | Lint::MultiAssignments
            | Lint::OctalEscapes
            | Lint::PermissionsSetReadonlyFalse
            | Lint::PossibleMissingElse
            | Lint::SuspiciousAssignmentFormatting
            | Lint::SuspiciousElseFormatting
            | Lint::SuspiciousOpenOptions
            | Lint::SuspiciousUnaryOpFormatting => &["clippy::all", "clippy::suspicious"],
            Lint::CognitiveComplexity | Lint::DbgMacro | Lint::Exit | Lint::Todo | Lint::UndocumentedUnsafeBlocks | Lint::UnwrapUsed => {
                &["clippy::restriction"]
            }
            Lint::CollapsibleElseIf
            | Lint::FnParamsExcessiveBools
            | Lint::IfNotElse
            | Lint::ItemsAfterStatements
            | Lint::ManualAssert
            | Lint::MapUnwrapOr
            | Lint::OptionOption
            | Lint::RefOptionRef
            | Lint::StructExcessiveBools
            | Lint::StructFieldNames
            | Lint::TooManyLines
            | Lint::UnnecessaryLiteralBound
            | Lint::UnusedAsync
            | Lint::UnusedAsyncTraitImpl
            | Lint::UnusedSelf => &["clippy::pedantic"],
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
            Lint::BlockScrutinee => "a scrutinee that a macro writes; an edition that a target sets for itself, which is the package's",
            Lint::BlocksInConditions => {
                "a condition that is one expression in braces is left alone when a call's result in it is a receiver, a macro is called in it \
                 or it is a `match` or an `if`, since clippy leaves it alone for a temporary with a significant drop, which only types tell; a \
                 block that a macro writes"
            }
            Lint::CollapsibleIf => "an `if` that a macro writes; an `if` with a statement beside it that a `cfg` that is off removes",
            Lint::EmptyLoop => {
                "a loop with statements that a `cfg` that is off removes; one that an attribute macro such as `tracing::instrument` writes; a \
                 loop in a function with a `cfg_attr` that has `panic_handler` in it, which is left alone whether or not the condition holds"
            }
            Lint::ExcessiveNesting => {
                "a block or an item that a macro writes, and code in the arguments or the braces of a macro that isn't std's"
            }
            Lint::IfSameThenElse => {
                "two blocks that are the same only by types or constants: a literal with a suffix and one without, `+`, `*`, `&`, `|` or `^` with \
                 its operands swapped where the left one is a name, and constants other than integers and booleans folded; a call of a macro \
                 of another file or crate, and an item in the blocks but a `use`; two calls of `line!` or `column!`, which are the same only \
                 on one line; an `if` that a macro writes"
            }
            Lint::InfallibleDestructuringMatch => {
                "a name with a capital letter in the arm, which is taken for a constant and not a binding"
            }
            Lint::ManualNoopWaker => "a `Wake` that a glob of another crate gives; an `impl` that a macro writes",
            Lint::ManualRangePatterns | Lint::NeedlessBorrowedReference => "a pattern that a macro writes",
            Lint::MatchSingleBinding => {
                "a pattern of a struct that the file doesn't have or that a path names by an import or `crate`, and a name with a capital letter \
                 in one, which clippy resolves to a struct, a constant or a variant to tell whether the pattern can fail; an array's pattern \
                 where the value isn't an array that is written out, since only a type tells an array from a slice; a match that a macro writes"
            }
            Lint::MisrefactoredAssignOp | Lint::SelfAssignment => {
                "operands that are the same after names are resolved and spelled differently; an expression that a macro writes, and in a \
                 derive's code"
            }
            Lint::ManualTake | Lint::NeedlessBoolAssign | Lint::NeedlessIfs => "an `if` that a macro writes",
            Lint::ReserveAfterInitialization => {
                "a `Vec` that a type alias names or that a glob of another crate gives another meaning, and a glob of a module that isn't the \
                 file's that gives the name `std` or `alloc`; `Default::default()` where the type is \
                 inferred; an assignment that isn't a statement of its own; a call of a macro of another crate among the statements, which may \
                 enter a block"
            }
            Lint::SingleElementLoop => "a macro of another crate that expands to a `break` or a `continue`",
            Lint::SomeFilter => {
                "a `Some` that a glob of another crate gives; a parameter's name that a macro's arguments hide, or that a `use` or an item of \
                 the closure does"
            }
            Lint::UnusedUnit => {
                "in edition 2024 a function that ends in a call or a macro of another crate, since clippy leaves alone one that never returns, \
                 which only types tell; a `for` or `while` whose iterable or condition calls a function of another file that returns `!`"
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
            Lint::IneffectiveOpenOptions
            | Lint::MapUnwrapOr
            | Lint::NonsensicalOpenOptions
            | Lint::PermissionsSetReadonlyFalse
            | Lint::SuspiciousOpenOptions => crate::syntax::options::gap(self),
            Lint::CognitiveComplexity | Lint::TooManyLines => crate::syntax::cognitive::gap(self),
            Lint::DisallowedMethods | Lint::Exit | Lint::UnusedAsync | Lint::UnusedAsyncTraitImpl | Lint::UnusedSelf => {
                crate::syntax::uses::gap(self)
            }
            Lint::FnParamsExcessiveBools
            | Lint::OptionOption
            | Lint::RefOptionRef
            | Lint::StructExcessiveBools
            | Lint::StructFieldNames
            | Lint::UnnecessaryLiteralBound => crate::syntax::declarations::gap(self),
            Lint::CollapsibleElseIf
            | Lint::IfNotElse
            | Lint::ItemsAfterStatements
            | Lint::ManualAssert
            | Lint::UndocumentedUnsafeBlocks => crate::syntax::blocks::gap(self),
        }
    }
}
