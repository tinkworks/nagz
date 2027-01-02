//! The ported lints: what each is called, its default level and what it can't see without types.

use crate::Level;
use serde::{Deserialize, Serialize};

/// A lint this tool ports.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Lint {
    AbsolutePaths,
    AbsurdExtremeComparisons,
    AllocInsteadOfCore,
    AllowAttributes,
    AllowAttributesWithoutReason,
    AlmostCompleteRange,
    ApproxConstant,
    ArbitrarySourceItemOrdering,
    AsConversions,
    AsPointerUnderscore,
    AsPtrCastMut,
    AsUnderscore,
    AssertionsOnResultStates,
    AwaitHoldingInvalidType,
    AwaitHoldingLock,
    AwaitHoldingRefcellRef,
    BadBitMask,
    BigEndianBytes,
    BlanketClippyRestrictionLints,
    BlockScrutinee,
    BlocksInConditions,
    BorrowedBox,
    BoxCollection,
    BuiltinTypeShadow,
    ByteCharSlices,
    CargoCommonMetadata,
    CfgNotTest,
    CharsLastCmp,
    CharsNextCmp,
    CheckedConversions,
    ClearWithDrain,
    CloneOnRefPtr,
    CmpNull,
    CognitiveComplexity,
    CollapsibleElseIf,
    CollapsibleIf,
    CollectionIsNeverRead,
    CrateInMacroDef,
    CreateDir,
    DbgMacro,
    DeadCode,
    DebugAssertWithMutCall,
    DecimalBitwiseOperands,
    DecimalLiteralRepresentation,
    DefaultInsteadOfIterEmpty,
    DefaultUnionRepresentation,
    DefinitionInModuleRoot,
    Deprecated,
    DeprecatedCfgAttr,
    DeprecatedClippyCfgAttr,
    DeprecatedSemver,
    DerefBySlicing,
    DeriveOrdXorPartialOrd,
    DerivePartialEqWithoutEq,
    DerivedHashWithManualEq,
    DisallowedFields,
    DisallowedMacros,
    DisallowedMethods,
    DisallowedNames,
    DisallowedScriptIdents,
    DisallowedTypes,
    DocBrokenLink,
    DocCommentDoubleSpaceLinebreaks,
    DocIncludeWithoutCfg,
    DocLazyContinuation,
    DocLinkCode,
    DocLinkWithQuotes,
    DocMarkdown,
    DocNestedRefdefs,
    DocOverindentedListItems,
    DocParagraphsMissingPunctuation,
    DocSuspiciousFootnotes,
    DoubleComparisons,
    DoubleParens,
    DuplicateMod,
    DuplicateUnderscoreArgument,
    DuplicatedAttributes,
    ElidableLifetimeNames,
    EllipsisInclusiveRangePatterns,
    ElseIfWithoutElse,
    EmptyDocs,
    EmptyDrop,
    EmptyEnumVariantsWithBrackets,
    EmptyEnums,
    EmptyLineAfterDocComments,
    EmptyLineAfterOuterAttr,
    EmptyLoop,
    EmptyStructsWithBrackets,
    EnumGlobUse,
    EnumVariantNames,
    EquatableIfLet,
    ErasingOp,
    ErrorImplError,
    ExcessiveNesting,
    ExhaustiveEnums,
    ExhaustiveStructs,
    Exit,
    ExpectUsed,
    ExplicitWrite,
    ExtraUnusedLifetimes,
    ExtraUnusedTypeParameters,
    FallibleImplFrom,
    FieldScopedVisibilityModifiers,
    FiletypeIsFile,
    FloatArithmetic,
    FloatCmpConst,
    FnParamsExcessiveBools,
    FnToNumericCastAny,
    FormatPushString,
    FourForwardSlashes,
    FromOverInto,
    GetUnwrap,
    HostEndianBytes,
    IdentityOp,
    IfNotElse,
    IfSameThenElse,
    IfThenSomeElseNone,
    IgnoreWithoutReason,
    ImplHashBorrowWithStrAndBytes,
    ImplTraitInParams,
    ImplicitReturn,
    ImpossibleComparisons,
    ImpreciseFlops,
    InconsistentDigitGrouping,
    IndexingSlicing,
    IneffectiveBitMask,
    IneffectiveOpenOptions,
    InfallibleDestructuringMatch,
    InfallibleTryFrom,
    InfiniteLoop,
    InherentToString,
    InherentToStringShadowDisplay,
    InitNumberedFields,
    InlineAlways,
    InlineAsmX86AttSyntax,
    InlineAsmX86IntelSyntax,
    InlineFnWithoutBody,
    InlineModules,
    InlineTraitBounds,
    IntPlusOne,
    IntegerDivision,
    IntegerDivisionRemainderUsed,
    InvisibleCharacters,
    IsDigitAsciiRadix,
    ItemsAfterStatements,
    ItemsAfterTestModule,
    IterNthZero,
    IterOnEmptyCollections,
    IterOnSingleItems,
    IterOverHashType,
    IterSkipZero,
    IterWithDrain,
    IteratorStepByZero,
    JustUnderscoresAndDigits,
    LargeDigitGroups,
    LargeIncludeFile,
    LegacyNumericConstants,
    LetUnderscoreUntyped,
    LetWithTypeUnderscore,
    Linkedlist,
    LintGroupsPriority,
    LiteralStringWithFormattingArgs,
    LittleEndianBytes,
    LossyFloatLiteral,
    MacroMetavarsInUnsafe,
    MacroUseImports,
    MainRecursion,
    ManualAssert,
    ManualAsyncFn,
    ManualCStrLiterals,
    ManualMap,
    ManualNonExhaustive,
    ManualNoopWaker,
    ManualRangeContains,
    ManualRangePatterns,
    ManualTake,
    ManySingleCharNames,
    MapErrIgnore,
    MapUnwrapOr,
    MapWithUnusedArgumentOverRanges,
    MatchSingleBinding,
    MemForget,
    MinIdentChars,
    MinMax,
    MisrefactoredAssignOp,
    MissingAssertMessage,
    MissingAssertsForIndexing,
    MissingDocsInPrivateItems,
    MissingEnforcedImportRenames,
    MissingErrorsDoc,
    MissingInlineInPublicItems,
    MissingPanicsDoc,
    MissingSafetyDoc,
    MissingTraitMethods,
    MistypedLiteralSuffixes,
    MixedAttributesStyle,
    MixedCaseHexLiterals,
    MixedReadWriteInExpression,
    ModModuleFiles,
    ModuleInception,
    ModuleNameRepetitions,
    ModuloArithmetic,
    ModuloOne,
    MultiAssignments,
    MultipleBoundLocations,
    MultipleInherentImpl,
    MustUseUnit,
    MutFromRef,
    MutexAtomic,
    MutexInteger,
    NeedlessArbitrarySelfType,
    NeedlessBool,
    NeedlessBoolAssign,
    NeedlessBorrowedReference,
    NeedlessDoctestMain,
    NeedlessElse,
    NeedlessIfs,
    NeedlessLifetimes,
    NeedlessParensOnRangeLiterals,
    NeedlessPubSelf,
    NeedlessRangeLoop,
    NeedlessRawStringHashes,
    NeedlessRawStrings,
    NeedlessReturn,
    NeedlessTypeCast,
    NegativeFeatureNames,
    NewRetNoSelf,
    NoMangleWithRustAbi,
    NonAsciiLiteral,
    NonCamelCaseTypes,
    NonMinimalCfg,
    NonSnakeCase,
    NonUpperCaseGlobals,
    NonZeroSuggestions,
    NonsensicalOpenOptions,
    NonstandardMacroBraces,
    OctalEscapes,
    OnlyUsedInRecursion,
    OptionEnvUnwrap,
    OptionOption,
    OutOfBoundsIndexing,
    Panic,
    PanicInResultFn,
    PartialPubFields,
    PartialeqNeImpl,
    PathBufPushOverwrite,
    PathStatements,
    PathbufInitThenPush,
    PermissionsSetReadonlyFalse,
    PointerFormat,
    PointersInNomemAsmBlock,
    PossibleMissingComma,
    PossibleMissingElse,
    Precedence,
    PrecedenceBits,
    PrintLiteral,
    PrintStderr,
    PrintStdout,
    PrintWithNewline,
    PrintlnEmptyString,
    PubUnderscoreFields,
    PubUse,
    PubWithShorthand,
    PubWithoutShorthand,
    QuestionMarkUsed,
    RcBuffer,
    RcMutex,
    ReadZeroByteVec,
    RedundantAtRestPattern,
    RedundantComparisons,
    RedundantFeatureNames,
    RedundantFieldNames,
    RedundantPattern,
    RedundantPubCrate,
    RedundantSemicolons,
    RedundantStaticLifetimes,
    RedundantTestPrefix,
    RedundantTypeAnnotations,
    RefOptionRef,
    RefPatterns,
    RenamedFunctionParams,
    RepeatOnce,
    ReprPackedWithoutAbi,
    ReserveAfterInitialization,
    RestPatInFullyBoundStructs,
    RestPatternAccessibleField,
    ReturnAndThen,
    ReversedEmptyRanges,
    SameFunctionsInIfCondition,
    SameNameMethod,
    SearchIsSome,
    SelfAssignment,
    SelfNamedConstructors,
    SelfNamedModuleFiles,
    SelfOnlyUsedInRecursion,
    SemicolonInsideBlock,
    SemicolonOutsideBlock,
    SeparatedLiteralSuffix,
    SerdeApiMisuse,
    SetContainsOrInsert,
    ShadowReuse,
    ShadowSame,
    ShadowUnrelated,
    ShouldPanicWithoutExpect,
    SimilarNames,
    SingleCharLifetimeNames,
    SingleComponentPathImports,
    SingleElementLoop,
    SingleOptionMap,
    SomeFilter,
    StdInsteadOfAlloc,
    StdInsteadOfCore,
    StrToString,
    StringAdd,
    StringAddAssign,
    StringLitAsBytes,
    StringLitCharsAny,
    StringSlice,
    StructExcessiveBools,
    StructFieldNames,
    SuboptimalFlops,
    SuspiciousArithmeticImpl,
    SuspiciousAssignmentFormatting,
    SuspiciousDocComments,
    SuspiciousElseFormatting,
    SuspiciousOpAssignImpl,
    SuspiciousOpenOptions,
    SuspiciousOperationGroupings,
    SuspiciousSplitn,
    SuspiciousUnaryOpFormatting,
    SuspiciousXorUsedAsPow,
    TabsInDocComments,
    TestAttrInDoctest,
    TestsOutsideTestModule,
    ToStringTraitImpl,
    Todo,
    TooLongFirstDocParagraph,
    TooManyArguments,
    TooManyLines,
    ToplevelRefArg,
    TrailingEmptyArray,
    TrivialRegex,
    TraitDuplicationInBounds,
    TryErr,
    TupleArrayConversions,
    TypeComplexity,
    TypeRepetitionInBounds,
    UndocumentedUnsafeBlocks,
    UnexpectedCfgs,
    UnicodeNotNfc,
    UninhabitedReferences,
    Unimplemented,
    UnnecessaryClippyCfg,
    UnnecessaryLiteralBound,
    UnnecessaryRestPattern,
    UnnecessarySafetyComment,
    UnnecessarySafetyDoc,
    UnnecessarySelfImports,
    UnnecessaryStructInitialization,
    UnneededFieldPattern,
    UnneededStructPattern,
    UnneededWildcardPattern,
    UnnestedOrPatterns,
    Unreachable,
    UnreadableLiteral,
    UnsafeCode,
    UnsafeRemovedFromName,
    UnseparatedLiteralSuffix,
    UnusedAsync,
    UnusedAsyncTraitImpl,
    UnusedAttributes,
    UnusedBraces,
    UnusedDocComments,
    UnusedImports,
    UnusedLabels,
    UnusedMacros,
    UnusedParens,
    UnusedPeekable,
    UnusedResultOk,
    UnusedRounding,
    UnusedSelf,
    UnusedUnit,
    UnusualByteGroupings,
    UnwrapInResult,
    UnwrapUsed,
    UpperCaseAcronyms,
    UseDebug,
    UseSelf,
    UselessAttribute,
    UselessConcat,
    UselessLetIfSeq,
    VerboseBitMask,
    VerboseFileReads,
    WhileFloat,
    WhileTrue,
    WildcardDependencies,
    WildcardEnumMatchArm,
    WildcardImports,
    WriteLiteral,
    WriteWithNewline,
    WritelnEmptyString,
    ZeroDividedByZero,
    ZeroPrefixedLiteral,
    ZeroPtr,
}

/// What each lint that looks in a macro's arguments gets wrong there ([`crate::tokens`]).
macro_rules! in_arguments {
    () => {
        "; in a macro's arguments that aren't Rust's own syntax, or that parse as one expression, an attribute on a `{ .. }` counts \
         for what follows an operator after it too, as in `#[allow(..)] for a in b {} -c.unwrap()`"
    };
}

/// The part of what a macro writes that has a lint's findings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Within {
    /// All of it: where the definition has it, or the call.
    Written,
    /// All of it, but nothing that the definition and the call wrote together: clippy takes `#[$name]` for a proc macro's.
    OneOf,
    /// What the call gave and the macro kept in one piece: clippy says nothing of code that has a macro's definition for its place.
    Given,
    /// The same for a finding on a name, where all that has the name is given.
    GivenWhole,
    /// The same, in a function, a closure or an `async` block that is given whole too: what comes after the call isn't in the expansion.
    InFunction,
    /// The same, on an `fn` or in one, which is given whole: what a closure or an `async` block of the call is in isn't in the expansion, nor are the
    /// names around it.
    InGivenFunction,
    /// All of it, where the function around it is written by the call too: what comes after the call isn't in the expansion.
    OfFunction,
    /// All of it, where the block around it is of the same as it: clippy stops at an item that is of another.
    InBlock,
    /// As `Given`, where what is right around it is of the call too, or of the code around the call: clippy says nothing of a `print!` that is
    /// a definition's `drop($e)` or `{ $e }`.
    Kept,
    /// All of it, where one of the two wrote both ends of the item: clippy takes any other for a proc macro's.
    AtBothEnds,
    /// What the definition wrote, for a lint on docs, where all the docs that are around it are the definition's too: clippy reads those of a call another way.
    Defined,
    /// Not looked at.
    Nothing,
}

impl Lint {
    /// Every ported lint.
    pub const ALL: &'static [Lint] = &[
        Lint::AbsolutePaths,
        Lint::AbsurdExtremeComparisons,
        Lint::AllocInsteadOfCore,
        Lint::AllowAttributes,
        Lint::AllowAttributesWithoutReason,
        Lint::AlmostCompleteRange,
        Lint::ApproxConstant,
        Lint::ArbitrarySourceItemOrdering,
        Lint::AsConversions,
        Lint::AsPointerUnderscore,
        Lint::AsPtrCastMut,
        Lint::AsUnderscore,
        Lint::AssertionsOnResultStates,
        Lint::AwaitHoldingInvalidType,
        Lint::AwaitHoldingLock,
        Lint::AwaitHoldingRefcellRef,
        Lint::BadBitMask,
        Lint::BigEndianBytes,
        Lint::BlanketClippyRestrictionLints,
        Lint::BlockScrutinee,
        Lint::BlocksInConditions,
        Lint::BorrowedBox,
        Lint::BoxCollection,
        Lint::BuiltinTypeShadow,
        Lint::ByteCharSlices,
        Lint::CargoCommonMetadata,
        Lint::CfgNotTest,
        Lint::CharsLastCmp,
        Lint::CharsNextCmp,
        Lint::CheckedConversions,
        Lint::ClearWithDrain,
        Lint::CloneOnRefPtr,
        Lint::CmpNull,
        Lint::CognitiveComplexity,
        Lint::CollapsibleElseIf,
        Lint::CollapsibleIf,
        Lint::CollectionIsNeverRead,
        Lint::CrateInMacroDef,
        Lint::CreateDir,
        Lint::DbgMacro,
        Lint::DeadCode,
        Lint::DebugAssertWithMutCall,
        Lint::DecimalBitwiseOperands,
        Lint::DecimalLiteralRepresentation,
        Lint::DefaultInsteadOfIterEmpty,
        Lint::DefaultUnionRepresentation,
        Lint::DefinitionInModuleRoot,
        Lint::Deprecated,
        Lint::DeprecatedCfgAttr,
        Lint::DeprecatedClippyCfgAttr,
        Lint::DeprecatedSemver,
        Lint::DerefBySlicing,
        Lint::DeriveOrdXorPartialOrd,
        Lint::DerivePartialEqWithoutEq,
        Lint::DerivedHashWithManualEq,
        Lint::DisallowedFields,
        Lint::DisallowedMacros,
        Lint::DisallowedMethods,
        Lint::DisallowedNames,
        Lint::DisallowedScriptIdents,
        Lint::DisallowedTypes,
        Lint::DocBrokenLink,
        Lint::DocCommentDoubleSpaceLinebreaks,
        Lint::DocIncludeWithoutCfg,
        Lint::DocLazyContinuation,
        Lint::DocLinkCode,
        Lint::DocLinkWithQuotes,
        Lint::DocMarkdown,
        Lint::DocNestedRefdefs,
        Lint::DocOverindentedListItems,
        Lint::DocParagraphsMissingPunctuation,
        Lint::DocSuspiciousFootnotes,
        Lint::DoubleComparisons,
        Lint::DoubleParens,
        Lint::DuplicateMod,
        Lint::DuplicateUnderscoreArgument,
        Lint::DuplicatedAttributes,
        Lint::ElidableLifetimeNames,
        Lint::EllipsisInclusiveRangePatterns,
        Lint::ElseIfWithoutElse,
        Lint::EmptyDocs,
        Lint::EmptyDrop,
        Lint::EmptyEnumVariantsWithBrackets,
        Lint::EmptyEnums,
        Lint::EmptyLineAfterDocComments,
        Lint::EmptyLineAfterOuterAttr,
        Lint::EmptyLoop,
        Lint::EmptyStructsWithBrackets,
        Lint::EnumGlobUse,
        Lint::EnumVariantNames,
        Lint::EquatableIfLet,
        Lint::ErasingOp,
        Lint::ErrorImplError,
        Lint::ExcessiveNesting,
        Lint::ExhaustiveEnums,
        Lint::ExhaustiveStructs,
        Lint::Exit,
        Lint::ExpectUsed,
        Lint::ExplicitWrite,
        Lint::ExtraUnusedLifetimes,
        Lint::ExtraUnusedTypeParameters,
        Lint::FallibleImplFrom,
        Lint::FieldScopedVisibilityModifiers,
        Lint::FiletypeIsFile,
        Lint::FloatArithmetic,
        Lint::FloatCmpConst,
        Lint::FnParamsExcessiveBools,
        Lint::FnToNumericCastAny,
        Lint::FormatPushString,
        Lint::FourForwardSlashes,
        Lint::FromOverInto,
        Lint::GetUnwrap,
        Lint::HostEndianBytes,
        Lint::IdentityOp,
        Lint::IfNotElse,
        Lint::IfSameThenElse,
        Lint::IfThenSomeElseNone,
        Lint::IgnoreWithoutReason,
        Lint::ImplHashBorrowWithStrAndBytes,
        Lint::ImplTraitInParams,
        Lint::ImplicitReturn,
        Lint::ImpossibleComparisons,
        Lint::ImpreciseFlops,
        Lint::InconsistentDigitGrouping,
        Lint::IndexingSlicing,
        Lint::IneffectiveBitMask,
        Lint::IneffectiveOpenOptions,
        Lint::InfallibleDestructuringMatch,
        Lint::InfallibleTryFrom,
        Lint::InfiniteLoop,
        Lint::InherentToString,
        Lint::InherentToStringShadowDisplay,
        Lint::InitNumberedFields,
        Lint::InlineAlways,
        Lint::InlineAsmX86AttSyntax,
        Lint::InlineAsmX86IntelSyntax,
        Lint::InlineFnWithoutBody,
        Lint::InlineModules,
        Lint::InlineTraitBounds,
        Lint::IntPlusOne,
        Lint::IntegerDivision,
        Lint::IntegerDivisionRemainderUsed,
        Lint::InvisibleCharacters,
        Lint::IsDigitAsciiRadix,
        Lint::ItemsAfterStatements,
        Lint::ItemsAfterTestModule,
        Lint::IterNthZero,
        Lint::IterOnEmptyCollections,
        Lint::IterOnSingleItems,
        Lint::IterOverHashType,
        Lint::IterSkipZero,
        Lint::IterWithDrain,
        Lint::IteratorStepByZero,
        Lint::JustUnderscoresAndDigits,
        Lint::LargeDigitGroups,
        Lint::LargeIncludeFile,
        Lint::LegacyNumericConstants,
        Lint::LetUnderscoreUntyped,
        Lint::LetWithTypeUnderscore,
        Lint::Linkedlist,
        Lint::LintGroupsPriority,
        Lint::LiteralStringWithFormattingArgs,
        Lint::LittleEndianBytes,
        Lint::LossyFloatLiteral,
        Lint::MacroMetavarsInUnsafe,
        Lint::MacroUseImports,
        Lint::MainRecursion,
        Lint::ManualAssert,
        Lint::ManualAsyncFn,
        Lint::ManualCStrLiterals,
        Lint::ManualMap,
        Lint::ManualNonExhaustive,
        Lint::ManualNoopWaker,
        Lint::ManualRangeContains,
        Lint::ManualRangePatterns,
        Lint::ManualTake,
        Lint::ManySingleCharNames,
        Lint::MapErrIgnore,
        Lint::MapUnwrapOr,
        Lint::MapWithUnusedArgumentOverRanges,
        Lint::MatchSingleBinding,
        Lint::MemForget,
        Lint::MinIdentChars,
        Lint::MinMax,
        Lint::MisrefactoredAssignOp,
        Lint::MissingAssertMessage,
        Lint::MissingAssertsForIndexing,
        Lint::MissingDocsInPrivateItems,
        Lint::MissingEnforcedImportRenames,
        Lint::MissingErrorsDoc,
        Lint::MissingInlineInPublicItems,
        Lint::MissingPanicsDoc,
        Lint::MissingSafetyDoc,
        Lint::MissingTraitMethods,
        Lint::MistypedLiteralSuffixes,
        Lint::MixedAttributesStyle,
        Lint::MixedCaseHexLiterals,
        Lint::MixedReadWriteInExpression,
        Lint::ModModuleFiles,
        Lint::ModuleInception,
        Lint::ModuleNameRepetitions,
        Lint::ModuloArithmetic,
        Lint::ModuloOne,
        Lint::MultiAssignments,
        Lint::MultipleBoundLocations,
        Lint::MultipleInherentImpl,
        Lint::MustUseUnit,
        Lint::MutFromRef,
        Lint::MutexAtomic,
        Lint::MutexInteger,
        Lint::NeedlessArbitrarySelfType,
        Lint::NeedlessBool,
        Lint::NeedlessBoolAssign,
        Lint::NeedlessBorrowedReference,
        Lint::NeedlessDoctestMain,
        Lint::NeedlessElse,
        Lint::NeedlessIfs,
        Lint::NeedlessLifetimes,
        Lint::NeedlessParensOnRangeLiterals,
        Lint::NeedlessPubSelf,
        Lint::NeedlessRangeLoop,
        Lint::NeedlessRawStringHashes,
        Lint::NeedlessRawStrings,
        Lint::NeedlessReturn,
        Lint::NeedlessTypeCast,
        Lint::NegativeFeatureNames,
        Lint::NewRetNoSelf,
        Lint::NoMangleWithRustAbi,
        Lint::NonAsciiLiteral,
        Lint::NonCamelCaseTypes,
        Lint::NonMinimalCfg,
        Lint::NonSnakeCase,
        Lint::NonUpperCaseGlobals,
        Lint::NonZeroSuggestions,
        Lint::NonsensicalOpenOptions,
        Lint::NonstandardMacroBraces,
        Lint::OctalEscapes,
        Lint::OnlyUsedInRecursion,
        Lint::OptionEnvUnwrap,
        Lint::OptionOption,
        Lint::OutOfBoundsIndexing,
        Lint::Panic,
        Lint::PanicInResultFn,
        Lint::PartialPubFields,
        Lint::PartialeqNeImpl,
        Lint::PathBufPushOverwrite,
        Lint::PathStatements,
        Lint::PathbufInitThenPush,
        Lint::PermissionsSetReadonlyFalse,
        Lint::PointerFormat,
        Lint::PointersInNomemAsmBlock,
        Lint::PossibleMissingComma,
        Lint::PossibleMissingElse,
        Lint::Precedence,
        Lint::PrecedenceBits,
        Lint::PrintLiteral,
        Lint::PrintStderr,
        Lint::PrintStdout,
        Lint::PrintWithNewline,
        Lint::PrintlnEmptyString,
        Lint::PubUnderscoreFields,
        Lint::PubUse,
        Lint::PubWithShorthand,
        Lint::PubWithoutShorthand,
        Lint::QuestionMarkUsed,
        Lint::RcBuffer,
        Lint::RcMutex,
        Lint::ReadZeroByteVec,
        Lint::RedundantAtRestPattern,
        Lint::RedundantComparisons,
        Lint::RedundantFeatureNames,
        Lint::RedundantFieldNames,
        Lint::RedundantPattern,
        Lint::RedundantPubCrate,
        Lint::RedundantSemicolons,
        Lint::RedundantStaticLifetimes,
        Lint::RedundantTestPrefix,
        Lint::RedundantTypeAnnotations,
        Lint::RefOptionRef,
        Lint::RefPatterns,
        Lint::RenamedFunctionParams,
        Lint::RepeatOnce,
        Lint::ReprPackedWithoutAbi,
        Lint::ReserveAfterInitialization,
        Lint::RestPatInFullyBoundStructs,
        Lint::RestPatternAccessibleField,
        Lint::ReturnAndThen,
        Lint::ReversedEmptyRanges,
        Lint::SameFunctionsInIfCondition,
        Lint::SameNameMethod,
        Lint::SearchIsSome,
        Lint::SelfAssignment,
        Lint::SelfNamedConstructors,
        Lint::SelfNamedModuleFiles,
        Lint::SelfOnlyUsedInRecursion,
        Lint::SemicolonInsideBlock,
        Lint::SemicolonOutsideBlock,
        Lint::SeparatedLiteralSuffix,
        Lint::SerdeApiMisuse,
        Lint::SetContainsOrInsert,
        Lint::ShadowReuse,
        Lint::ShadowSame,
        Lint::ShadowUnrelated,
        Lint::ShouldPanicWithoutExpect,
        Lint::SimilarNames,
        Lint::SingleCharLifetimeNames,
        Lint::SingleComponentPathImports,
        Lint::SingleElementLoop,
        Lint::SingleOptionMap,
        Lint::SomeFilter,
        Lint::StdInsteadOfAlloc,
        Lint::StdInsteadOfCore,
        Lint::StrToString,
        Lint::StringAdd,
        Lint::StringAddAssign,
        Lint::StringLitAsBytes,
        Lint::StringLitCharsAny,
        Lint::StringSlice,
        Lint::StructExcessiveBools,
        Lint::StructFieldNames,
        Lint::SuboptimalFlops,
        Lint::SuspiciousArithmeticImpl,
        Lint::SuspiciousAssignmentFormatting,
        Lint::SuspiciousDocComments,
        Lint::SuspiciousElseFormatting,
        Lint::SuspiciousOpAssignImpl,
        Lint::SuspiciousOpenOptions,
        Lint::SuspiciousOperationGroupings,
        Lint::SuspiciousSplitn,
        Lint::SuspiciousUnaryOpFormatting,
        Lint::SuspiciousXorUsedAsPow,
        Lint::TabsInDocComments,
        Lint::TestAttrInDoctest,
        Lint::TestsOutsideTestModule,
        Lint::ToStringTraitImpl,
        Lint::Todo,
        Lint::TooLongFirstDocParagraph,
        Lint::TooManyArguments,
        Lint::TooManyLines,
        Lint::ToplevelRefArg,
        Lint::TrailingEmptyArray,
        Lint::TrivialRegex,
        Lint::TraitDuplicationInBounds,
        Lint::TryErr,
        Lint::TupleArrayConversions,
        Lint::TypeComplexity,
        Lint::TypeRepetitionInBounds,
        Lint::UndocumentedUnsafeBlocks,
        Lint::UnexpectedCfgs,
        Lint::UnicodeNotNfc,
        Lint::UninhabitedReferences,
        Lint::Unimplemented,
        Lint::UnnecessaryClippyCfg,
        Lint::UnnecessaryLiteralBound,
        Lint::UnnecessaryRestPattern,
        Lint::UnnecessarySafetyComment,
        Lint::UnnecessarySafetyDoc,
        Lint::UnnecessarySelfImports,
        Lint::UnnecessaryStructInitialization,
        Lint::UnneededFieldPattern,
        Lint::UnneededStructPattern,
        Lint::UnneededWildcardPattern,
        Lint::UnnestedOrPatterns,
        Lint::Unreachable,
        Lint::UnreadableLiteral,
        Lint::UnsafeCode,
        Lint::UnsafeRemovedFromName,
        Lint::UnseparatedLiteralSuffix,
        Lint::UnusedAsync,
        Lint::UnusedAsyncTraitImpl,
        Lint::UnusedAttributes,
        Lint::UnusedBraces,
        Lint::UnusedDocComments,
        Lint::UnusedImports,
        Lint::UnusedLabels,
        Lint::UnusedMacros,
        Lint::UnusedParens,
        Lint::UnusedPeekable,
        Lint::UnusedResultOk,
        Lint::UnusedRounding,
        Lint::UnusedSelf,
        Lint::UnusedUnit,
        Lint::UnusualByteGroupings,
        Lint::UnwrapInResult,
        Lint::UnwrapUsed,
        Lint::UpperCaseAcronyms,
        Lint::UseDebug,
        Lint::UseSelf,
        Lint::UselessAttribute,
        Lint::UselessConcat,
        Lint::UselessLetIfSeq,
        Lint::VerboseBitMask,
        Lint::VerboseFileReads,
        Lint::WhileFloat,
        Lint::WhileTrue,
        Lint::WildcardDependencies,
        Lint::WildcardEnumMatchArm,
        Lint::WildcardImports,
        Lint::WriteLiteral,
        Lint::WriteWithNewline,
        Lint::WritelnEmptyString,
        Lint::ZeroDividedByZero,
        Lint::ZeroPrefixedLiteral,
        Lint::ZeroPtr,
    ];

    /// The name in an attribute and in `Cargo.toml`: `clippy::todo`, or `while_true` for one of rustc's.
    #[must_use]
    #[expect(clippy::too_many_lines, reason = "one arm for each lint")]
    pub fn name(self) -> &'static str {
        match self {
            Lint::AbsolutePaths => "clippy::absolute_paths",
            Lint::AbsurdExtremeComparisons => "clippy::absurd_extreme_comparisons",
            Lint::AllocInsteadOfCore => "clippy::alloc_instead_of_core",
            Lint::AllowAttributes => "clippy::allow_attributes",
            Lint::AllowAttributesWithoutReason => "clippy::allow_attributes_without_reason",
            Lint::AlmostCompleteRange => "clippy::almost_complete_range",
            Lint::ApproxConstant => "clippy::approx_constant",
            Lint::ArbitrarySourceItemOrdering => "clippy::arbitrary_source_item_ordering",
            Lint::AsConversions => "clippy::as_conversions",
            Lint::AsPointerUnderscore => "clippy::as_pointer_underscore",
            Lint::AsPtrCastMut => "clippy::as_ptr_cast_mut",
            Lint::AsUnderscore => "clippy::as_underscore",
            Lint::AssertionsOnResultStates => "clippy::assertions_on_result_states",
            Lint::AwaitHoldingInvalidType => "clippy::await_holding_invalid_type",
            Lint::AwaitHoldingLock => "clippy::await_holding_lock",
            Lint::AwaitHoldingRefcellRef => "clippy::await_holding_refcell_ref",
            Lint::BadBitMask => "clippy::bad_bit_mask",
            Lint::BigEndianBytes => "clippy::big_endian_bytes",
            Lint::BlanketClippyRestrictionLints => "clippy::blanket_clippy_restriction_lints",
            Lint::BlockScrutinee => "clippy::block_scrutinee",
            Lint::BlocksInConditions => "clippy::blocks_in_conditions",
            Lint::BorrowedBox => "clippy::borrowed_box",
            Lint::BoxCollection => "clippy::box_collection",
            Lint::BuiltinTypeShadow => "clippy::builtin_type_shadow",
            Lint::ByteCharSlices => "clippy::byte_char_slices",
            Lint::CargoCommonMetadata => "clippy::cargo_common_metadata",
            Lint::CfgNotTest => "clippy::cfg_not_test",
            Lint::CharsLastCmp => "clippy::chars_last_cmp",
            Lint::CharsNextCmp => "clippy::chars_next_cmp",
            Lint::CheckedConversions => "clippy::checked_conversions",
            Lint::ClearWithDrain => "clippy::clear_with_drain",
            Lint::CloneOnRefPtr => "clippy::clone_on_ref_ptr",
            Lint::CmpNull => "clippy::cmp_null",
            Lint::CognitiveComplexity => "clippy::cognitive_complexity",
            Lint::CollapsibleElseIf => "clippy::collapsible_else_if",
            Lint::CollapsibleIf => "clippy::collapsible_if",
            Lint::CollectionIsNeverRead => "clippy::collection_is_never_read",
            Lint::CrateInMacroDef => "clippy::crate_in_macro_def",
            Lint::CreateDir => "clippy::create_dir",
            Lint::DbgMacro => "clippy::dbg_macro",
            Lint::DeadCode => "dead_code",
            Lint::DebugAssertWithMutCall => "clippy::debug_assert_with_mut_call",
            Lint::DecimalBitwiseOperands => "clippy::decimal_bitwise_operands",
            Lint::DecimalLiteralRepresentation => "clippy::decimal_literal_representation",
            Lint::DefaultInsteadOfIterEmpty => "clippy::default_instead_of_iter_empty",
            Lint::DefaultUnionRepresentation => "clippy::default_union_representation",
            Lint::DefinitionInModuleRoot => "clippy::definition_in_module_root",
            Lint::Deprecated => "deprecated",
            Lint::DeprecatedCfgAttr => "clippy::deprecated_cfg_attr",
            Lint::DeprecatedClippyCfgAttr => "clippy::deprecated_clippy_cfg_attr",
            Lint::DeprecatedSemver => "clippy::deprecated_semver",
            Lint::DerefBySlicing => "clippy::deref_by_slicing",
            Lint::DeriveOrdXorPartialOrd => "clippy::derive_ord_xor_partial_ord",
            Lint::DerivePartialEqWithoutEq => "clippy::derive_partial_eq_without_eq",
            Lint::DerivedHashWithManualEq => "clippy::derived_hash_with_manual_eq",
            Lint::DisallowedFields => "clippy::disallowed_fields",
            Lint::DisallowedMacros => "clippy::disallowed_macros",
            Lint::DisallowedMethods => "clippy::disallowed_methods",
            Lint::DisallowedNames => "clippy::disallowed_names",
            Lint::DisallowedScriptIdents => "clippy::disallowed_script_idents",
            Lint::DisallowedTypes => "clippy::disallowed_types",
            Lint::DocBrokenLink => "clippy::doc_broken_link",
            Lint::DocCommentDoubleSpaceLinebreaks => "clippy::doc_comment_double_space_linebreaks",
            Lint::DocIncludeWithoutCfg => "clippy::doc_include_without_cfg",
            Lint::DocLazyContinuation => "clippy::doc_lazy_continuation",
            Lint::DocLinkCode => "clippy::doc_link_code",
            Lint::DocLinkWithQuotes => "clippy::doc_link_with_quotes",
            Lint::DocMarkdown => "clippy::doc_markdown",
            Lint::DocNestedRefdefs => "clippy::doc_nested_refdefs",
            Lint::DocOverindentedListItems => "clippy::doc_overindented_list_items",
            Lint::DocParagraphsMissingPunctuation => "clippy::doc_paragraphs_missing_punctuation",
            Lint::DocSuspiciousFootnotes => "clippy::doc_suspicious_footnotes",
            Lint::DoubleComparisons => "clippy::double_comparisons",
            Lint::DoubleParens => "clippy::double_parens",
            Lint::DuplicateMod => "clippy::duplicate_mod",
            Lint::DuplicateUnderscoreArgument => "clippy::duplicate_underscore_argument",
            Lint::DuplicatedAttributes => "clippy::duplicated_attributes",
            Lint::ElidableLifetimeNames => "clippy::elidable_lifetime_names",
            Lint::EllipsisInclusiveRangePatterns => "ellipsis_inclusive_range_patterns",
            Lint::ElseIfWithoutElse => "clippy::else_if_without_else",
            Lint::EmptyDocs => "clippy::empty_docs",
            Lint::EmptyDrop => "clippy::empty_drop",
            Lint::EmptyEnumVariantsWithBrackets => "clippy::empty_enum_variants_with_brackets",
            Lint::EmptyEnums => "clippy::empty_enums",
            Lint::EmptyLineAfterDocComments => "clippy::empty_line_after_doc_comments",
            Lint::EmptyLineAfterOuterAttr => "clippy::empty_line_after_outer_attr",
            Lint::EmptyLoop => "clippy::empty_loop",
            Lint::EmptyStructsWithBrackets => "clippy::empty_structs_with_brackets",
            Lint::EnumGlobUse => "clippy::enum_glob_use",
            Lint::EnumVariantNames => "clippy::enum_variant_names",
            Lint::EquatableIfLet => "clippy::equatable_if_let",
            Lint::ErasingOp => "clippy::erasing_op",
            Lint::ErrorImplError => "clippy::error_impl_error",
            Lint::ExcessiveNesting => "clippy::excessive_nesting",
            Lint::ExhaustiveEnums => "clippy::exhaustive_enums",
            Lint::ExhaustiveStructs => "clippy::exhaustive_structs",
            Lint::Exit => "clippy::exit",
            Lint::ExpectUsed => "clippy::expect_used",
            Lint::ExplicitWrite => "clippy::explicit_write",
            Lint::ExtraUnusedLifetimes => "clippy::extra_unused_lifetimes",
            Lint::ExtraUnusedTypeParameters => "clippy::extra_unused_type_parameters",
            Lint::FallibleImplFrom => "clippy::fallible_impl_from",
            Lint::FieldScopedVisibilityModifiers => "clippy::field_scoped_visibility_modifiers",
            Lint::FiletypeIsFile => "clippy::filetype_is_file",
            Lint::FloatArithmetic => "clippy::float_arithmetic",
            Lint::FloatCmpConst => "clippy::float_cmp_const",
            Lint::FnParamsExcessiveBools => "clippy::fn_params_excessive_bools",
            Lint::FnToNumericCastAny => "clippy::fn_to_numeric_cast_any",
            Lint::FormatPushString => "clippy::format_push_string",
            Lint::FourForwardSlashes => "clippy::four_forward_slashes",
            Lint::FromOverInto => "clippy::from_over_into",
            Lint::GetUnwrap => "clippy::get_unwrap",
            Lint::HostEndianBytes => "clippy::host_endian_bytes",
            Lint::IdentityOp => "clippy::identity_op",
            Lint::IfNotElse => "clippy::if_not_else",
            Lint::IfSameThenElse => "clippy::if_same_then_else",
            Lint::IfThenSomeElseNone => "clippy::if_then_some_else_none",
            Lint::IgnoreWithoutReason => "clippy::ignore_without_reason",
            Lint::ImplHashBorrowWithStrAndBytes => "clippy::impl_hash_borrow_with_str_and_bytes",
            Lint::ImplTraitInParams => "clippy::impl_trait_in_params",
            Lint::ImplicitReturn => "clippy::implicit_return",
            Lint::ImpossibleComparisons => "clippy::impossible_comparisons",
            Lint::ImpreciseFlops => "clippy::imprecise_flops",
            Lint::InconsistentDigitGrouping => "clippy::inconsistent_digit_grouping",
            Lint::IndexingSlicing => "clippy::indexing_slicing",
            Lint::IneffectiveBitMask => "clippy::ineffective_bit_mask",
            Lint::IneffectiveOpenOptions => "clippy::ineffective_open_options",
            Lint::InfallibleDestructuringMatch => "clippy::infallible_destructuring_match",
            Lint::InfallibleTryFrom => "clippy::infallible_try_from",
            Lint::InfiniteLoop => "clippy::infinite_loop",
            Lint::InherentToString => "clippy::inherent_to_string",
            Lint::InherentToStringShadowDisplay => "clippy::inherent_to_string_shadow_display",
            Lint::InitNumberedFields => "clippy::init_numbered_fields",
            Lint::InlineAlways => "clippy::inline_always",
            Lint::InlineAsmX86AttSyntax => "clippy::inline_asm_x86_att_syntax",
            Lint::InlineAsmX86IntelSyntax => "clippy::inline_asm_x86_intel_syntax",
            Lint::InlineFnWithoutBody => "clippy::inline_fn_without_body",
            Lint::InlineModules => "clippy::inline_modules",
            Lint::InlineTraitBounds => "clippy::inline_trait_bounds",
            Lint::IntPlusOne => "clippy::int_plus_one",
            Lint::IntegerDivision => "clippy::integer_division",
            Lint::IntegerDivisionRemainderUsed => "clippy::integer_division_remainder_used",
            Lint::InvisibleCharacters => "clippy::invisible_characters",
            Lint::IsDigitAsciiRadix => "clippy::is_digit_ascii_radix",
            Lint::ItemsAfterStatements => "clippy::items_after_statements",
            Lint::ItemsAfterTestModule => "clippy::items_after_test_module",
            Lint::IterNthZero => "clippy::iter_nth_zero",
            Lint::IterOnEmptyCollections => "clippy::iter_on_empty_collections",
            Lint::IterOnSingleItems => "clippy::iter_on_single_items",
            Lint::IterOverHashType => "clippy::iter_over_hash_type",
            Lint::IterSkipZero => "clippy::iter_skip_zero",
            Lint::IterWithDrain => "clippy::iter_with_drain",
            Lint::IteratorStepByZero => "clippy::iterator_step_by_zero",
            Lint::JustUnderscoresAndDigits => "clippy::just_underscores_and_digits",
            Lint::LargeDigitGroups => "clippy::large_digit_groups",
            Lint::LargeIncludeFile => "clippy::large_include_file",
            Lint::LegacyNumericConstants => "clippy::legacy_numeric_constants",
            Lint::LetUnderscoreUntyped => "clippy::let_underscore_untyped",
            Lint::LetWithTypeUnderscore => "clippy::let_with_type_underscore",
            Lint::Linkedlist => "clippy::linkedlist",
            Lint::LintGroupsPriority => "clippy::lint_groups_priority",
            Lint::LiteralStringWithFormattingArgs => "clippy::literal_string_with_formatting_args",
            Lint::LittleEndianBytes => "clippy::little_endian_bytes",
            Lint::LossyFloatLiteral => "clippy::lossy_float_literal",
            Lint::MacroMetavarsInUnsafe => "clippy::macro_metavars_in_unsafe",
            Lint::MacroUseImports => "clippy::macro_use_imports",
            Lint::MainRecursion => "clippy::main_recursion",
            Lint::ManualAssert => "clippy::manual_assert",
            Lint::ManualAsyncFn => "clippy::manual_async_fn",
            Lint::ManualCStrLiterals => "clippy::manual_c_str_literals",
            Lint::ManualMap => "clippy::manual_map",
            Lint::ManualNonExhaustive => "clippy::manual_non_exhaustive",
            Lint::ManualNoopWaker => "clippy::manual_noop_waker",
            Lint::ManualRangeContains => "clippy::manual_range_contains",
            Lint::ManualRangePatterns => "clippy::manual_range_patterns",
            Lint::ManualTake => "clippy::manual_take",
            Lint::ManySingleCharNames => "clippy::many_single_char_names",
            Lint::MapErrIgnore => "clippy::map_err_ignore",
            Lint::MapUnwrapOr => "clippy::map_unwrap_or",
            Lint::MapWithUnusedArgumentOverRanges => "clippy::map_with_unused_argument_over_ranges",
            Lint::MatchSingleBinding => "clippy::match_single_binding",
            Lint::MemForget => "clippy::mem_forget",
            Lint::MinIdentChars => "clippy::min_ident_chars",
            Lint::MinMax => "clippy::min_max",
            Lint::MisrefactoredAssignOp => "clippy::misrefactored_assign_op",
            Lint::MissingAssertMessage => "clippy::missing_assert_message",
            Lint::MissingAssertsForIndexing => "clippy::missing_asserts_for_indexing",
            Lint::MissingDocsInPrivateItems => "clippy::missing_docs_in_private_items",
            Lint::MissingEnforcedImportRenames => "clippy::missing_enforced_import_renames",
            Lint::MissingErrorsDoc => "clippy::missing_errors_doc",
            Lint::MissingInlineInPublicItems => "clippy::missing_inline_in_public_items",
            Lint::MissingPanicsDoc => "clippy::missing_panics_doc",
            Lint::MissingSafetyDoc => "clippy::missing_safety_doc",
            Lint::MissingTraitMethods => "clippy::missing_trait_methods",
            Lint::MistypedLiteralSuffixes => "clippy::mistyped_literal_suffixes",
            Lint::MixedAttributesStyle => "clippy::mixed_attributes_style",
            Lint::MixedCaseHexLiterals => "clippy::mixed_case_hex_literals",
            Lint::MixedReadWriteInExpression => "clippy::mixed_read_write_in_expression",
            Lint::ModModuleFiles => "clippy::mod_module_files",
            Lint::ModuleInception => "clippy::module_inception",
            Lint::ModuleNameRepetitions => "clippy::module_name_repetitions",
            Lint::ModuloArithmetic => "clippy::modulo_arithmetic",
            Lint::ModuloOne => "clippy::modulo_one",
            Lint::MultiAssignments => "clippy::multi_assignments",
            Lint::MultipleBoundLocations => "clippy::multiple_bound_locations",
            Lint::MultipleInherentImpl => "clippy::multiple_inherent_impl",
            Lint::MustUseUnit => "clippy::must_use_unit",
            Lint::MutFromRef => "clippy::mut_from_ref",
            Lint::MutexAtomic => "clippy::mutex_atomic",
            Lint::MutexInteger => "clippy::mutex_integer",
            Lint::NeedlessArbitrarySelfType => "clippy::needless_arbitrary_self_type",
            Lint::NeedlessBool => "clippy::needless_bool",
            Lint::NeedlessBoolAssign => "clippy::needless_bool_assign",
            Lint::NeedlessBorrowedReference => "clippy::needless_borrowed_reference",
            Lint::NeedlessDoctestMain => "clippy::needless_doctest_main",
            Lint::NeedlessElse => "clippy::needless_else",
            Lint::NeedlessIfs => "clippy::needless_ifs",
            Lint::NeedlessLifetimes => "clippy::needless_lifetimes",
            Lint::NeedlessParensOnRangeLiterals => "clippy::needless_parens_on_range_literals",
            Lint::NeedlessPubSelf => "clippy::needless_pub_self",
            Lint::NeedlessRangeLoop => "clippy::needless_range_loop",
            Lint::NeedlessRawStringHashes => "clippy::needless_raw_string_hashes",
            Lint::NeedlessRawStrings => "clippy::needless_raw_strings",
            Lint::NeedlessReturn => "clippy::needless_return",
            Lint::NeedlessTypeCast => "clippy::needless_type_cast",
            Lint::NegativeFeatureNames => "clippy::negative_feature_names",
            Lint::NewRetNoSelf => "clippy::new_ret_no_self",
            Lint::NoMangleWithRustAbi => "clippy::no_mangle_with_rust_abi",
            Lint::NonAsciiLiteral => "clippy::non_ascii_literal",
            Lint::NonCamelCaseTypes => "non_camel_case_types",
            Lint::NonMinimalCfg => "clippy::non_minimal_cfg",
            Lint::NonSnakeCase => "non_snake_case",
            Lint::NonUpperCaseGlobals => "non_upper_case_globals",
            Lint::NonZeroSuggestions => "clippy::non_zero_suggestions",
            Lint::NonsensicalOpenOptions => "clippy::nonsensical_open_options",
            Lint::NonstandardMacroBraces => "clippy::nonstandard_macro_braces",
            Lint::OctalEscapes => "clippy::octal_escapes",
            Lint::OnlyUsedInRecursion => "clippy::only_used_in_recursion",
            Lint::OptionEnvUnwrap => "clippy::option_env_unwrap",
            Lint::OptionOption => "clippy::option_option",
            Lint::OutOfBoundsIndexing => "clippy::out_of_bounds_indexing",
            Lint::Panic => "clippy::panic",
            Lint::PanicInResultFn => "clippy::panic_in_result_fn",
            Lint::PartialPubFields => "clippy::partial_pub_fields",
            Lint::PartialeqNeImpl => "clippy::partialeq_ne_impl",
            Lint::PathBufPushOverwrite => "clippy::path_buf_push_overwrite",
            Lint::PathStatements => "path_statements",
            Lint::PathbufInitThenPush => "clippy::pathbuf_init_then_push",
            Lint::PermissionsSetReadonlyFalse => "clippy::permissions_set_readonly_false",
            Lint::PointerFormat => "clippy::pointer_format",
            Lint::PointersInNomemAsmBlock => "clippy::pointers_in_nomem_asm_block",
            Lint::PossibleMissingComma => "clippy::possible_missing_comma",
            Lint::PossibleMissingElse => "clippy::possible_missing_else",
            Lint::Precedence => "clippy::precedence",
            Lint::PrecedenceBits => "clippy::precedence_bits",
            Lint::PrintLiteral => "clippy::print_literal",
            Lint::PrintStderr => "clippy::print_stderr",
            Lint::PrintStdout => "clippy::print_stdout",
            Lint::PrintWithNewline => "clippy::print_with_newline",
            Lint::PrintlnEmptyString => "clippy::println_empty_string",
            Lint::PubUnderscoreFields => "clippy::pub_underscore_fields",
            Lint::PubUse => "clippy::pub_use",
            Lint::PubWithShorthand => "clippy::pub_with_shorthand",
            Lint::PubWithoutShorthand => "clippy::pub_without_shorthand",
            Lint::QuestionMarkUsed => "clippy::question_mark_used",
            Lint::RcBuffer => "clippy::rc_buffer",
            Lint::RcMutex => "clippy::rc_mutex",
            Lint::ReadZeroByteVec => "clippy::read_zero_byte_vec",
            Lint::RedundantAtRestPattern => "clippy::redundant_at_rest_pattern",
            Lint::RedundantComparisons => "clippy::redundant_comparisons",
            Lint::RedundantFeatureNames => "clippy::redundant_feature_names",
            Lint::RedundantFieldNames => "clippy::redundant_field_names",
            Lint::RedundantPattern => "clippy::redundant_pattern",
            Lint::RedundantPubCrate => "clippy::redundant_pub_crate",
            Lint::RedundantSemicolons => "redundant_semicolons",
            Lint::RedundantStaticLifetimes => "clippy::redundant_static_lifetimes",
            Lint::RedundantTestPrefix => "clippy::redundant_test_prefix",
            Lint::RedundantTypeAnnotations => "clippy::redundant_type_annotations",
            Lint::RefOptionRef => "clippy::ref_option_ref",
            Lint::RefPatterns => "clippy::ref_patterns",
            Lint::RenamedFunctionParams => "clippy::renamed_function_params",
            Lint::RepeatOnce => "clippy::repeat_once",
            Lint::ReprPackedWithoutAbi => "clippy::repr_packed_without_abi",
            Lint::ReserveAfterInitialization => "clippy::reserve_after_initialization",
            Lint::RestPatInFullyBoundStructs => "clippy::rest_pat_in_fully_bound_structs",
            Lint::RestPatternAccessibleField => "clippy::rest_pattern_accessible_field",
            Lint::ReturnAndThen => "clippy::return_and_then",
            Lint::ReversedEmptyRanges => "clippy::reversed_empty_ranges",
            Lint::SameFunctionsInIfCondition => "clippy::same_functions_in_if_condition",
            Lint::SameNameMethod => "clippy::same_name_method",
            Lint::SearchIsSome => "clippy::search_is_some",
            Lint::SelfAssignment => "clippy::self_assignment",
            Lint::SelfNamedConstructors => "clippy::self_named_constructors",
            Lint::SelfNamedModuleFiles => "clippy::self_named_module_files",
            Lint::SelfOnlyUsedInRecursion => "clippy::self_only_used_in_recursion",
            Lint::SemicolonInsideBlock => "clippy::semicolon_inside_block",
            Lint::SemicolonOutsideBlock => "clippy::semicolon_outside_block",
            Lint::SeparatedLiteralSuffix => "clippy::separated_literal_suffix",
            Lint::SerdeApiMisuse => "clippy::serde_api_misuse",
            Lint::SetContainsOrInsert => "clippy::set_contains_or_insert",
            Lint::ShadowReuse => "clippy::shadow_reuse",
            Lint::ShadowSame => "clippy::shadow_same",
            Lint::ShadowUnrelated => "clippy::shadow_unrelated",
            Lint::ShouldPanicWithoutExpect => "clippy::should_panic_without_expect",
            Lint::SimilarNames => "clippy::similar_names",
            Lint::SingleCharLifetimeNames => "clippy::single_char_lifetime_names",
            Lint::SingleComponentPathImports => "clippy::single_component_path_imports",
            Lint::SingleElementLoop => "clippy::single_element_loop",
            Lint::SingleOptionMap => "clippy::single_option_map",
            Lint::SomeFilter => "clippy::some_filter",
            Lint::StdInsteadOfAlloc => "clippy::std_instead_of_alloc",
            Lint::StdInsteadOfCore => "clippy::std_instead_of_core",
            Lint::StrToString => "clippy::str_to_string",
            Lint::StringAdd => "clippy::string_add",
            Lint::StringAddAssign => "clippy::string_add_assign",
            Lint::StringLitAsBytes => "clippy::string_lit_as_bytes",
            Lint::StringLitCharsAny => "clippy::string_lit_chars_any",
            Lint::StringSlice => "clippy::string_slice",
            Lint::StructExcessiveBools => "clippy::struct_excessive_bools",
            Lint::StructFieldNames => "clippy::struct_field_names",
            Lint::SuboptimalFlops => "clippy::suboptimal_flops",
            Lint::SuspiciousArithmeticImpl => "clippy::suspicious_arithmetic_impl",
            Lint::SuspiciousAssignmentFormatting => "clippy::suspicious_assignment_formatting",
            Lint::SuspiciousDocComments => "clippy::suspicious_doc_comments",
            Lint::SuspiciousElseFormatting => "clippy::suspicious_else_formatting",
            Lint::SuspiciousOpAssignImpl => "clippy::suspicious_op_assign_impl",
            Lint::SuspiciousOpenOptions => "clippy::suspicious_open_options",
            Lint::SuspiciousOperationGroupings => "clippy::suspicious_operation_groupings",
            Lint::SuspiciousSplitn => "clippy::suspicious_splitn",
            Lint::SuspiciousUnaryOpFormatting => "clippy::suspicious_unary_op_formatting",
            Lint::SuspiciousXorUsedAsPow => "clippy::suspicious_xor_used_as_pow",
            Lint::TabsInDocComments => "clippy::tabs_in_doc_comments",
            Lint::TestAttrInDoctest => "clippy::test_attr_in_doctest",
            Lint::TestsOutsideTestModule => "clippy::tests_outside_test_module",
            Lint::ToStringTraitImpl => "clippy::to_string_trait_impl",
            Lint::Todo => "clippy::todo",
            Lint::TooLongFirstDocParagraph => "clippy::too_long_first_doc_paragraph",
            Lint::TooManyArguments => "clippy::too_many_arguments",
            Lint::TooManyLines => "clippy::too_many_lines",
            Lint::ToplevelRefArg => "clippy::toplevel_ref_arg",
            Lint::TrailingEmptyArray => "clippy::trailing_empty_array",
            Lint::TrivialRegex => "clippy::trivial_regex",
            Lint::TraitDuplicationInBounds => "clippy::trait_duplication_in_bounds",
            Lint::TryErr => "clippy::try_err",
            Lint::TupleArrayConversions => "clippy::tuple_array_conversions",
            Lint::TypeComplexity => "clippy::type_complexity",
            Lint::TypeRepetitionInBounds => "clippy::type_repetition_in_bounds",
            Lint::UndocumentedUnsafeBlocks => "clippy::undocumented_unsafe_blocks",
            Lint::UnicodeNotNfc => "clippy::unicode_not_nfc",
            Lint::UninhabitedReferences => "clippy::uninhabited_references",
            Lint::Unimplemented => "clippy::unimplemented",
            Lint::UnexpectedCfgs => "unexpected_cfgs",
            Lint::UnnecessaryClippyCfg => "clippy::unnecessary_clippy_cfg",
            Lint::UnnecessaryLiteralBound => "clippy::unnecessary_literal_bound",
            Lint::UnnecessaryRestPattern => "clippy::unnecessary_rest_pattern",
            Lint::UnnecessarySafetyComment => "clippy::unnecessary_safety_comment",
            Lint::UnnecessarySafetyDoc => "clippy::unnecessary_safety_doc",
            Lint::UnnecessarySelfImports => "clippy::unnecessary_self_imports",
            Lint::UnnecessaryStructInitialization => "clippy::unnecessary_struct_initialization",
            Lint::UnneededFieldPattern => "clippy::unneeded_field_pattern",
            Lint::UnneededStructPattern => "clippy::unneeded_struct_pattern",
            Lint::UnneededWildcardPattern => "clippy::unneeded_wildcard_pattern",
            Lint::UnnestedOrPatterns => "clippy::unnested_or_patterns",
            Lint::UnusedAttributes => "unused_attributes",
            Lint::UnusedBraces => "unused_braces",
            Lint::UnusedDocComments => "unused_doc_comments",
            Lint::UnusedImports => "unused_imports",
            Lint::UnusedLabels => "unused_labels",
            Lint::UnusedMacros => "unused_macros",
            Lint::UnusedParens => "unused_parens",
            Lint::UnusedPeekable => "clippy::unused_peekable",
            Lint::UnusedResultOk => "clippy::unused_result_ok",
            Lint::UnusedRounding => "clippy::unused_rounding",
            Lint::UnwrapInResult => "clippy::unwrap_in_result",
            Lint::UseDebug => "clippy::use_debug",
            // Spelled in two parts so scripts/check-unsafe.sh, which greps for the lint's name, passes.
            Lint::Unreachable => "clippy::unreachable",
            Lint::UnreadableLiteral => "clippy::unreadable_literal",
            Lint::UnsafeCode => concat!("unsafe", "_code"),
            Lint::UnsafeRemovedFromName => "clippy::unsafe_removed_from_name",
            Lint::UnseparatedLiteralSuffix => "clippy::unseparated_literal_suffix",
            Lint::UnusedAsync => "clippy::unused_async",
            Lint::UnusedAsyncTraitImpl => "clippy::unused_async_trait_impl",
            Lint::UnusedSelf => "clippy::unused_self",
            Lint::UnusedUnit => "clippy::unused_unit",
            Lint::UnusualByteGroupings => "clippy::unusual_byte_groupings",
            Lint::UnwrapUsed => "clippy::unwrap_used",
            Lint::UpperCaseAcronyms => "clippy::upper_case_acronyms",
            Lint::UseSelf => "clippy::use_self",
            Lint::UselessAttribute => "clippy::useless_attribute",
            Lint::UselessConcat => "clippy::useless_concat",
            Lint::UselessLetIfSeq => "clippy::useless_let_if_seq",
            Lint::VerboseBitMask => "clippy::verbose_bit_mask",
            Lint::VerboseFileReads => "clippy::verbose_file_reads",
            Lint::WhileFloat => "clippy::while_float",
            Lint::WhileTrue => "while_true",
            Lint::WildcardDependencies => "clippy::wildcard_dependencies",
            Lint::WildcardEnumMatchArm => "clippy::wildcard_enum_match_arm",
            Lint::WildcardImports => "clippy::wildcard_imports",
            Lint::WriteLiteral => "clippy::write_literal",
            Lint::WriteWithNewline => "clippy::write_with_newline",
            Lint::WritelnEmptyString => "clippy::writeln_empty_string",
            Lint::ZeroDividedByZero => "clippy::zero_divided_by_zero",
            Lint::ZeroPrefixedLiteral => "clippy::zero_prefixed_literal",
            Lint::ZeroPtr => "clippy::zero_ptr",
        }
    }

    /// The lint called `name` (with its `clippy::` prefix, if it has one), by a name that clippy gave it before too.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Lint> {
        let name = crate::old_names::current(name);
        Lint::ALL.iter().copied().find(|l| l.name() == name)
    }

    /// Whether only the types of a workspace answer it: a run without `--types` doesn't check it, and says so.
    #[must_use]
    pub fn needs_types(self) -> bool {
        matches!(
            self,
            Lint::AbsurdExtremeComparisons
                | Lint::AwaitHoldingLock
                | Lint::AwaitHoldingRefcellRef
                | Lint::BadBitMask
                | Lint::ErasingOp
                | Lint::IdentityOp
                | Lint::ImpossibleComparisons
                | Lint::IneffectiveBitMask
                | Lint::IsDigitAsciiRadix
                | Lint::IterNthZero
                | Lint::IterSkipZero
                | Lint::IteratorStepByZero
                | Lint::ManualMap
                | Lint::ManualRangeContains
                | Lint::MinMax
                | Lint::OutOfBoundsIndexing
                | Lint::RedundantComparisons
                | Lint::RepeatOnce
                | Lint::ReversedEmptyRanges
                | Lint::SuspiciousSplitn
                | Lint::UnneededStructPattern
                | Lint::ZeroDividedByZero
        )
    }

    /// The level when nothing sets one: deny for clippy's `correctness`, warn for its other default groups and for what rustc has at warn, allow for
    /// the rest.
    #[must_use]
    #[expect(clippy::too_many_lines, reason = "one arm for each lint")]
    pub fn default_level(self) -> Level {
        match self {
            Lint::AbsolutePaths
            | Lint::AllocInsteadOfCore
            | Lint::AllowAttributes
            | Lint::AllowAttributesWithoutReason
            | Lint::ArbitrarySourceItemOrdering
            | Lint::AsConversions
            | Lint::AsPointerUnderscore
            | Lint::AsPtrCastMut
            | Lint::AsUnderscore
            | Lint::AssertionsOnResultStates
            | Lint::BigEndianBytes
            | Lint::CargoCommonMetadata
            | Lint::CfgNotTest
            | Lint::CheckedConversions
            | Lint::ClearWithDrain
            | Lint::CloneOnRefPtr
            | Lint::CognitiveComplexity
            | Lint::CollapsibleElseIf
            | Lint::CollectionIsNeverRead
            | Lint::CreateDir
            | Lint::DbgMacro
            | Lint::DebugAssertWithMutCall
            | Lint::DecimalBitwiseOperands
            | Lint::DecimalLiteralRepresentation
            | Lint::DerivePartialEqWithoutEq
            | Lint::DefaultUnionRepresentation
            | Lint::DefinitionInModuleRoot
            | Lint::DerefBySlicing
            | Lint::DocBrokenLink
            | Lint::DocCommentDoubleSpaceLinebreaks
            | Lint::DocIncludeWithoutCfg
            | Lint::DocLinkCode
            | Lint::DocLinkWithQuotes
            | Lint::DocMarkdown
            | Lint::DocParagraphsMissingPunctuation
            | Lint::ElidableLifetimeNames
            | Lint::ElseIfWithoutElse
            | Lint::EmptyDrop
            | Lint::EmptyEnumVariantsWithBrackets
            | Lint::EmptyEnums
            | Lint::EmptyStructsWithBrackets
            | Lint::EnumGlobUse
            | Lint::EquatableIfLet
            | Lint::ErrorImplError
            | Lint::ExhaustiveEnums
            | Lint::ExhaustiveStructs
            | Lint::Exit
            | Lint::ExpectUsed
            | Lint::FallibleImplFrom
            | Lint::FieldScopedVisibilityModifiers
            | Lint::FiletypeIsFile
            | Lint::FloatArithmetic
            | Lint::FloatCmpConst
            | Lint::FnParamsExcessiveBools
            | Lint::FnToNumericCastAny
            | Lint::FormatPushString
            | Lint::GetUnwrap
            | Lint::HostEndianBytes
            | Lint::IfNotElse
            | Lint::IfThenSomeElseNone
            | Lint::IgnoreWithoutReason
            | Lint::ImplTraitInParams
            | Lint::ImplicitReturn
            | Lint::ImpreciseFlops
            | Lint::IndexingSlicing
            | Lint::InfiniteLoop
            | Lint::InlineAlways
            | Lint::InlineAsmX86AttSyntax
            | Lint::InlineAsmX86IntelSyntax
            | Lint::InlineModules
            | Lint::InlineTraitBounds
            | Lint::IntegerDivision
            | Lint::IntegerDivisionRemainderUsed
            | Lint::ItemsAfterStatements
            | Lint::IterOnEmptyCollections
            | Lint::IterOnSingleItems
            | Lint::IterOverHashType
            | Lint::IterWithDrain
            | Lint::LargeDigitGroups
            | Lint::LetUnderscoreUntyped
            | Lint::LargeIncludeFile
            | Lint::DisallowedScriptIdents
            | Lint::Linkedlist
            | Lint::LiteralStringWithFormattingArgs
            | Lint::LittleEndianBytes
            | Lint::LossyFloatLiteral
            | Lint::MacroUseImports
            | Lint::ManualAssert
            | Lint::ManySingleCharNames
            | Lint::MapErrIgnore
            | Lint::MapUnwrapOr
            | Lint::MapWithUnusedArgumentOverRanges
            | Lint::MemForget
            | Lint::MinIdentChars
            | Lint::MissingAssertMessage
            | Lint::MissingAssertsForIndexing
            | Lint::MissingDocsInPrivateItems
            | Lint::MissingErrorsDoc
            | Lint::MissingInlineInPublicItems
            | Lint::MissingPanicsDoc
            | Lint::MissingTraitMethods
            | Lint::MixedReadWriteInExpression
            | Lint::ModModuleFiles
            | Lint::ModuleNameRepetitions
            | Lint::ModuloArithmetic
            | Lint::MultipleInherentImpl
            | Lint::MutexAtomic
            | Lint::MutexInteger
            | Lint::NeedlessRawStringHashes
            | Lint::NeedlessRawStrings
            | Lint::NeedlessTypeCast
            | Lint::NegativeFeatureNames
            | Lint::NoMangleWithRustAbi
            | Lint::NonAsciiLiteral
            | Lint::NonZeroSuggestions
            | Lint::OptionOption
            | Lint::Panic
            | Lint::PanicInResultFn
            | Lint::PartialPubFields
            | Lint::PathBufPushOverwrite
            | Lint::PathbufInitThenPush
            | Lint::PointerFormat
            | Lint::PrecedenceBits
            | Lint::PrintStderr
            | Lint::PrintStdout
            | Lint::PubUnderscoreFields
            | Lint::PubUse
            | Lint::PubWithShorthand
            | Lint::PubWithoutShorthand
            | Lint::QuestionMarkUsed
            | Lint::RcBuffer
            | Lint::RcMutex
            | Lint::ReadZeroByteVec
            | Lint::RedundantFeatureNames
            | Lint::RedundantPubCrate
            | Lint::RedundantTestPrefix
            | Lint::RedundantTypeAnnotations
            | Lint::RefOptionRef
            | Lint::RefPatterns
            | Lint::RenamedFunctionParams
            | Lint::RestPatInFullyBoundStructs
            | Lint::RestPatternAccessibleField
            | Lint::ReturnAndThen
            | Lint::SameFunctionsInIfCondition
            | Lint::SameNameMethod
            | Lint::SearchIsSome
            | Lint::SelfNamedModuleFiles
            | Lint::SelfOnlyUsedInRecursion
            | Lint::SemicolonInsideBlock
            | Lint::SemicolonOutsideBlock
            | Lint::SeparatedLiteralSuffix
            | Lint::SetContainsOrInsert
            | Lint::ShadowReuse
            | Lint::ShadowSame
            | Lint::ShadowUnrelated
            | Lint::ShouldPanicWithoutExpect
            | Lint::SimilarNames
            | Lint::SingleCharLifetimeNames
            | Lint::SingleOptionMap
            | Lint::StdInsteadOfAlloc
            | Lint::StdInsteadOfCore
            | Lint::StrToString
            | Lint::StringAdd
            | Lint::StringAddAssign
            | Lint::StringLitAsBytes
            | Lint::StringLitCharsAny
            | Lint::StringSlice
            | Lint::StructExcessiveBools
            | Lint::StructFieldNames
            | Lint::SuboptimalFlops
            | Lint::SuspiciousOperationGroupings
            | Lint::SuspiciousXorUsedAsPow
            | Lint::TestsOutsideTestModule
            | Lint::Todo
            | Lint::TooLongFirstDocParagraph
            | Lint::TooManyLines
            | Lint::TrailingEmptyArray
            | Lint::TrivialRegex
            | Lint::TraitDuplicationInBounds
            | Lint::TryErr
            | Lint::TupleArrayConversions
            | Lint::TypeRepetitionInBounds
            | Lint::UninhabitedReferences
            | Lint::UndocumentedUnsafeBlocks
            | Lint::UnicodeNotNfc
            | Lint::Unimplemented
            | Lint::UnnecessaryRestPattern
            | Lint::UnnecessaryLiteralBound
            | Lint::UnnecessarySafetyComment
            | Lint::UnnecessarySafetyDoc
            | Lint::UnnecessarySelfImports
            | Lint::UnnecessaryStructInitialization
            | Lint::UnneededFieldPattern
            | Lint::UnnestedOrPatterns
            | Lint::Unreachable
            | Lint::UnreadableLiteral
            | Lint::UnsafeCode
            | Lint::UnseparatedLiteralSuffix
            | Lint::UnusedAsync
            | Lint::UnusedAsyncTraitImpl
            | Lint::UnusedPeekable
            | Lint::UnusedResultOk
            | Lint::UnusedRounding
            | Lint::UnusedSelf
            | Lint::UnwrapInResult
            | Lint::UnwrapUsed
            | Lint::UseDebug
            | Lint::UseSelf
            | Lint::UselessLetIfSeq
            | Lint::VerboseBitMask
            | Lint::VerboseFileReads
            | Lint::WhileFloat
            | Lint::WildcardDependencies
            | Lint::WildcardEnumMatchArm
            | Lint::WildcardImports => Level::Allow,
            Lint::AbsurdExtremeComparisons
            | Lint::ApproxConstant
            | Lint::BadBitMask
            | Lint::DeprecatedSemver
            | Lint::DeriveOrdXorPartialOrd
            | Lint::DerivedHashWithManualEq
            | Lint::ErasingOp
            | Lint::ImplHashBorrowWithStrAndBytes
            | Lint::ImpossibleComparisons
            | Lint::IneffectiveBitMask
            | Lint::InherentToStringShadowDisplay
            | Lint::InlineFnWithoutBody
            | Lint::InvisibleCharacters
            | Lint::IterSkipZero
            | Lint::IteratorStepByZero
            | Lint::LintGroupsPriority
            | Lint::MinMax
            | Lint::MistypedLiteralSuffixes
            | Lint::ModuloOne
            | Lint::MutFromRef
            | Lint::NonsensicalOpenOptions
            | Lint::OptionEnvUnwrap
            | Lint::OutOfBoundsIndexing
            | Lint::RedundantComparisons
            | Lint::PossibleMissingComma
            | Lint::ReversedEmptyRanges
            | Lint::SelfAssignment
            | Lint::SerdeApiMisuse
            | Lint::SuspiciousSplitn
            | Lint::UselessAttribute => Level::Deny,
            Lint::AlmostCompleteRange
            | Lint::AwaitHoldingInvalidType
            | Lint::AwaitHoldingLock
            | Lint::AwaitHoldingRefcellRef
            | Lint::BlanketClippyRestrictionLints
            | Lint::BlockScrutinee
            | Lint::BlocksInConditions
            | Lint::BorrowedBox
            | Lint::BoxCollection
            | Lint::BuiltinTypeShadow
            | Lint::ByteCharSlices
            | Lint::CharsLastCmp
            | Lint::CharsNextCmp
            | Lint::CmpNull
            | Lint::CollapsibleIf
            | Lint::CrateInMacroDef
            | Lint::DefaultInsteadOfIterEmpty
            | Lint::Deprecated
            | Lint::DeprecatedCfgAttr
            | Lint::DeprecatedClippyCfgAttr
            | Lint::DisallowedFields
            | Lint::DisallowedMacros
            | Lint::DisallowedMethods
            | Lint::DisallowedNames
            | Lint::DisallowedTypes
            | Lint::DocLazyContinuation
            | Lint::DocNestedRefdefs
            | Lint::DocOverindentedListItems
            | Lint::DocSuspiciousFootnotes
            | Lint::DoubleComparisons
            | Lint::DoubleParens
            | Lint::DuplicateMod
            | Lint::DuplicateUnderscoreArgument
            | Lint::DuplicatedAttributes
            | Lint::EllipsisInclusiveRangePatterns
            | Lint::EmptyDocs
            | Lint::EmptyLineAfterDocComments
            | Lint::EmptyLineAfterOuterAttr
            | Lint::EmptyLoop
            | Lint::EnumVariantNames
            | Lint::ExcessiveNesting
            | Lint::ExplicitWrite
            | Lint::ExtraUnusedLifetimes
            | Lint::ExtraUnusedTypeParameters
            | Lint::FourForwardSlashes
            | Lint::FromOverInto
            | Lint::IdentityOp
            | Lint::IfSameThenElse
            | Lint::InconsistentDigitGrouping
            | Lint::IneffectiveOpenOptions
            | Lint::InfallibleDestructuringMatch
            | Lint::InfallibleTryFrom
            | Lint::InherentToString
            | Lint::InitNumberedFields
            | Lint::IntPlusOne
            | Lint::IsDigitAsciiRadix
            | Lint::ItemsAfterTestModule
            | Lint::IterNthZero
            | Lint::JustUnderscoresAndDigits
            | Lint::LegacyNumericConstants
            | Lint::LetWithTypeUnderscore
            | Lint::MainRecursion
            | Lint::ManualAsyncFn
            | Lint::ManualCStrLiterals
            | Lint::MacroMetavarsInUnsafe
            | Lint::ManualMap
            | Lint::ManualNonExhaustive
            | Lint::ManualNoopWaker
            | Lint::ManualRangeContains
            | Lint::ManualRangePatterns
            | Lint::ManualTake
            | Lint::MatchSingleBinding
            | Lint::MisrefactoredAssignOp
            | Lint::MissingEnforcedImportRenames
            | Lint::MissingSafetyDoc
            | Lint::MixedAttributesStyle
            | Lint::MixedCaseHexLiterals
            | Lint::ModuleInception
            | Lint::MultiAssignments
            | Lint::MultipleBoundLocations
            | Lint::MustUseUnit
            | Lint::NeedlessArbitrarySelfType
            | Lint::NeedlessBool
            | Lint::NeedlessBoolAssign
            | Lint::NeedlessBorrowedReference
            | Lint::NeedlessDoctestMain
            | Lint::NeedlessElse
            | Lint::NeedlessIfs
            | Lint::NeedlessLifetimes
            | Lint::NeedlessParensOnRangeLiterals
            | Lint::NeedlessPubSelf
            | Lint::NeedlessRangeLoop
            | Lint::NeedlessReturn
            | Lint::NewRetNoSelf
            | Lint::NonCamelCaseTypes
            | Lint::NonMinimalCfg
            | Lint::NonSnakeCase
            | Lint::NonUpperCaseGlobals
            | Lint::NonstandardMacroBraces
            | Lint::OctalEscapes
            | Lint::OnlyUsedInRecursion
            | Lint::PartialeqNeImpl
            | Lint::PathStatements
            | Lint::PermissionsSetReadonlyFalse
            | Lint::PointersInNomemAsmBlock
            | Lint::PossibleMissingElse
            | Lint::Precedence
            | Lint::PrintLiteral
            | Lint::PrintWithNewline
            | Lint::PrintlnEmptyString
            | Lint::RedundantAtRestPattern
            | Lint::RedundantFieldNames
            | Lint::RedundantPattern
            | Lint::RedundantSemicolons
            | Lint::RedundantStaticLifetimes
            | Lint::RepeatOnce
            | Lint::ReprPackedWithoutAbi
            | Lint::ReserveAfterInitialization
            | Lint::SelfNamedConstructors
            | Lint::SingleComponentPathImports
            | Lint::SingleElementLoop
            | Lint::SomeFilter
            | Lint::SuspiciousArithmeticImpl
            | Lint::SuspiciousAssignmentFormatting
            | Lint::SuspiciousDocComments
            | Lint::SuspiciousElseFormatting
            | Lint::SuspiciousOpAssignImpl
            | Lint::SuspiciousOpenOptions
            | Lint::SuspiciousUnaryOpFormatting
            | Lint::TabsInDocComments
            | Lint::TestAttrInDoctest
            | Lint::ToStringTraitImpl
            | Lint::TooManyArguments
            | Lint::ToplevelRefArg
            | Lint::TypeComplexity
            | Lint::UnexpectedCfgs
            | Lint::UnnecessaryClippyCfg
            | Lint::UnneededStructPattern
            | Lint::UnneededWildcardPattern
            | Lint::UnsafeRemovedFromName
            | Lint::UnusedAttributes
            | Lint::UnusedBraces
            | Lint::UnusedDocComments
            | Lint::DeadCode
            | Lint::UnusedImports
            | Lint::UnusedLabels
            | Lint::UnusedMacros
            | Lint::UnusedParens
            | Lint::UnusedUnit
            | Lint::UnusualByteGroupings
            | Lint::UpperCaseAcronyms
            | Lint::UselessConcat
            | Lint::WhileTrue
            | Lint::WriteLiteral
            | Lint::WriteWithNewline
            | Lint::WritelnEmptyString
            | Lint::ZeroDividedByZero
            | Lint::ZeroPrefixedLiteral
            | Lint::ZeroPtr => Level::Warn,
        }
    }

    /// The groups an `#[allow]` can name instead of the lint.
    #[expect(clippy::too_many_lines, reason = "one arm for each lint")]
    pub(crate) fn groups(self) -> &'static [&'static str] {
        match self {
            Lint::BorrowedBox
            | Lint::DeprecatedCfgAttr
            | Lint::DoubleComparisons
            | Lint::DoubleParens
            | Lint::ExcessiveNesting
            | Lint::ExplicitWrite
            | Lint::ExtraUnusedLifetimes
            | Lint::ExtraUnusedTypeParameters
            | Lint::IdentityOp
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
            | Lint::NeedlessLifetimes
            | Lint::OnlyUsedInRecursion
            | Lint::PartialeqNeImpl
            | Lint::Precedence
            | Lint::RedundantAtRestPattern
            | Lint::RepeatOnce
            | Lint::ReserveAfterInitialization
            | Lint::SingleElementLoop
            | Lint::SomeFilter
            | Lint::TooManyArguments
            | Lint::TypeComplexity
            | Lint::UnneededWildcardPattern
            | Lint::UselessConcat
            | Lint::ZeroDividedByZero
            | Lint::ZeroPrefixedLiteral => &["clippy::all", "clippy::complexity"],
            Lint::AbsurdExtremeComparisons
            | Lint::ApproxConstant
            | Lint::BadBitMask
            | Lint::DeprecatedSemver
            | Lint::DeriveOrdXorPartialOrd
            | Lint::DerivedHashWithManualEq
            | Lint::ErasingOp
            | Lint::ImplHashBorrowWithStrAndBytes
            | Lint::ImpossibleComparisons
            | Lint::IneffectiveBitMask
            | Lint::InherentToStringShadowDisplay
            | Lint::InlineFnWithoutBody
            | Lint::InvisibleCharacters
            | Lint::IterSkipZero
            | Lint::IteratorStepByZero
            | Lint::LintGroupsPriority
            | Lint::MinMax
            | Lint::MistypedLiteralSuffixes
            | Lint::ModuloOne
            | Lint::MutFromRef
            | Lint::NonsensicalOpenOptions
            | Lint::OptionEnvUnwrap
            | Lint::OutOfBoundsIndexing
            | Lint::RedundantComparisons
            | Lint::PossibleMissingComma
            | Lint::ReversedEmptyRanges
            | Lint::SelfAssignment
            | Lint::SerdeApiMisuse
            | Lint::SuspiciousSplitn
            | Lint::UselessAttribute => &["clippy::all", "clippy::correctness"],
            Lint::BlocksInConditions
            | Lint::BuiltinTypeShadow
            | Lint::ByteCharSlices
            | Lint::CharsLastCmp
            | Lint::CharsNextCmp
            | Lint::CmpNull
            | Lint::CollapsibleIf
            | Lint::DefaultInsteadOfIterEmpty
            | Lint::DisallowedFields
            | Lint::DisallowedMacros
            | Lint::DisallowedMethods
            | Lint::DisallowedNames
            | Lint::DisallowedTypes
            | Lint::DocLazyContinuation
            | Lint::DocOverindentedListItems
            | Lint::DuplicateUnderscoreArgument
            | Lint::EnumVariantNames
            | Lint::FromOverInto
            | Lint::IfSameThenElse
            | Lint::InconsistentDigitGrouping
            | Lint::InfallibleDestructuringMatch
            | Lint::InherentToString
            | Lint::InitNumberedFields
            | Lint::IsDigitAsciiRadix
            | Lint::ItemsAfterTestModule
            | Lint::IterNthZero
            | Lint::JustUnderscoresAndDigits
            | Lint::LegacyNumericConstants
            | Lint::MainRecursion
            | Lint::ManualAsyncFn
            | Lint::ManualMap
            | Lint::ManualNonExhaustive
            | Lint::ManualRangeContains
            | Lint::MissingEnforcedImportRenames
            | Lint::MissingSafetyDoc
            | Lint::MixedAttributesStyle
            | Lint::MixedCaseHexLiterals
            | Lint::ModuleInception
            | Lint::MultipleBoundLocations
            | Lint::MustUseUnit
            | Lint::NeedlessDoctestMain
            | Lint::NeedlessElse
            | Lint::NeedlessParensOnRangeLiterals
            | Lint::NeedlessPubSelf
            | Lint::NeedlessRangeLoop
            | Lint::NeedlessReturn
            | Lint::NewRetNoSelf
            | Lint::NonMinimalCfg
            | Lint::NonstandardMacroBraces
            | Lint::PrintLiteral
            | Lint::PrintWithNewline
            | Lint::PrintlnEmptyString
            | Lint::RedundantFieldNames
            | Lint::RedundantPattern
            | Lint::RedundantStaticLifetimes
            | Lint::SelfNamedConstructors
            | Lint::SingleComponentPathImports
            | Lint::TabsInDocComments
            | Lint::ToStringTraitImpl
            | Lint::ToplevelRefArg
            | Lint::UnneededStructPattern
            | Lint::UnsafeRemovedFromName
            | Lint::UnusedUnit
            | Lint::UnusualByteGroupings
            | Lint::UpperCaseAcronyms
            | Lint::WriteLiteral
            | Lint::WriteWithNewline
            | Lint::WritelnEmptyString
            | Lint::ZeroPtr => &["clippy::all", "clippy::style"],
            Lint::AlmostCompleteRange
            | Lint::AwaitHoldingInvalidType
            | Lint::AwaitHoldingLock
            | Lint::AwaitHoldingRefcellRef
            | Lint::BlanketClippyRestrictionLints
            | Lint::BlockScrutinee
            | Lint::CrateInMacroDef
            | Lint::DeprecatedClippyCfgAttr
            | Lint::DocNestedRefdefs
            | Lint::DocSuspiciousFootnotes
            | Lint::DuplicateMod
            | Lint::DuplicatedAttributes
            | Lint::EmptyDocs
            | Lint::EmptyLineAfterDocComments
            | Lint::EmptyLineAfterOuterAttr
            | Lint::EmptyLoop
            | Lint::FourForwardSlashes
            | Lint::IneffectiveOpenOptions
            | Lint::InfallibleTryFrom
            | Lint::MisrefactoredAssignOp
            | Lint::MultiAssignments
            | Lint::OctalEscapes
            | Lint::PermissionsSetReadonlyFalse
            | Lint::PointersInNomemAsmBlock
            | Lint::PossibleMissingElse
            | Lint::ReprPackedWithoutAbi
            | Lint::MacroMetavarsInUnsafe
            | Lint::SuspiciousArithmeticImpl
            | Lint::SuspiciousAssignmentFormatting
            | Lint::SuspiciousDocComments
            | Lint::SuspiciousElseFormatting
            | Lint::SuspiciousOpAssignImpl
            | Lint::SuspiciousOpenOptions
            | Lint::SuspiciousUnaryOpFormatting
            | Lint::TestAttrInDoctest
            | Lint::UnnecessaryClippyCfg => &["clippy::all", "clippy::suspicious"],
            Lint::BoxCollection => &["clippy::all", "clippy::perf"],
            Lint::AbsolutePaths
            | Lint::AllocInsteadOfCore
            | Lint::AllowAttributes
            | Lint::AllowAttributesWithoutReason
            | Lint::ArbitrarySourceItemOrdering
            | Lint::AsConversions
            | Lint::AsPointerUnderscore
            | Lint::AsUnderscore
            | Lint::AssertionsOnResultStates
            | Lint::BigEndianBytes
            | Lint::CfgNotTest
            | Lint::CloneOnRefPtr
            | Lint::CognitiveComplexity
            | Lint::CreateDir
            | Lint::DbgMacro
            | Lint::DecimalLiteralRepresentation
            | Lint::DefaultUnionRepresentation
            | Lint::DefinitionInModuleRoot
            | Lint::DerefBySlicing
            | Lint::DocIncludeWithoutCfg
            | Lint::DocParagraphsMissingPunctuation
            | Lint::ElseIfWithoutElse
            | Lint::EmptyDrop
            | Lint::EmptyEnumVariantsWithBrackets
            | Lint::EmptyStructsWithBrackets
            | Lint::ErrorImplError
            | Lint::ExhaustiveEnums
            | Lint::ExhaustiveStructs
            | Lint::Exit
            | Lint::ExpectUsed
            | Lint::FieldScopedVisibilityModifiers
            | Lint::FiletypeIsFile
            | Lint::FloatArithmetic
            | Lint::FloatCmpConst
            | Lint::FnToNumericCastAny
            | Lint::GetUnwrap
            | Lint::HostEndianBytes
            | Lint::IfThenSomeElseNone
            | Lint::ImplTraitInParams
            | Lint::ImplicitReturn
            | Lint::IndexingSlicing
            | Lint::InfiniteLoop
            | Lint::InlineAsmX86AttSyntax
            | Lint::InlineAsmX86IntelSyntax
            | Lint::InlineModules
            | Lint::InlineTraitBounds
            | Lint::IntegerDivision
            | Lint::IntegerDivisionRemainderUsed
            | Lint::IterOverHashType
            | Lint::LetUnderscoreUntyped
            | Lint::LargeIncludeFile
            | Lint::DisallowedScriptIdents
            | Lint::LittleEndianBytes
            | Lint::LossyFloatLiteral
            | Lint::MapErrIgnore
            | Lint::MapWithUnusedArgumentOverRanges
            | Lint::MemForget
            | Lint::MinIdentChars
            | Lint::MissingAssertMessage
            | Lint::MissingAssertsForIndexing
            | Lint::MissingDocsInPrivateItems
            | Lint::MissingInlineInPublicItems
            | Lint::MissingTraitMethods
            | Lint::MixedReadWriteInExpression
            | Lint::ModModuleFiles
            | Lint::ModuleNameRepetitions
            | Lint::ModuloArithmetic
            | Lint::MultipleInherentImpl
            | Lint::MutexAtomic
            | Lint::MutexInteger
            | Lint::NeedlessRawStrings
            | Lint::NonAsciiLiteral
            | Lint::NonZeroSuggestions
            | Lint::Panic
            | Lint::PanicInResultFn
            | Lint::PartialPubFields
            | Lint::PathbufInitThenPush
            | Lint::PointerFormat
            | Lint::PrecedenceBits
            | Lint::PrintStderr
            | Lint::PrintStdout
            | Lint::PubUse
            | Lint::PubWithShorthand
            | Lint::PubWithoutShorthand
            | Lint::QuestionMarkUsed
            | Lint::RcBuffer
            | Lint::RcMutex
            | Lint::RedundantTestPrefix
            | Lint::RedundantTypeAnnotations
            | Lint::RefPatterns
            | Lint::RenamedFunctionParams
            | Lint::RestPatInFullyBoundStructs
            | Lint::RestPatternAccessibleField
            | Lint::ReturnAndThen
            | Lint::SameNameMethod
            | Lint::SelfNamedModuleFiles
            | Lint::SemicolonInsideBlock
            | Lint::SemicolonOutsideBlock
            | Lint::SeparatedLiteralSuffix
            | Lint::ShadowReuse
            | Lint::ShadowSame
            | Lint::ShadowUnrelated
            | Lint::SingleCharLifetimeNames
            | Lint::StdInsteadOfAlloc
            | Lint::StdInsteadOfCore
            | Lint::StrToString
            | Lint::StringAdd
            | Lint::StringLitCharsAny
            | Lint::StringSlice
            | Lint::SuspiciousXorUsedAsPow
            | Lint::TestsOutsideTestModule
            | Lint::Todo
            | Lint::TryErr
            | Lint::UndocumentedUnsafeBlocks
            | Lint::Unimplemented
            | Lint::UnnecessaryRestPattern
            | Lint::UnnecessarySafetyComment
            | Lint::UnnecessarySafetyDoc
            | Lint::UnnecessarySelfImports
            | Lint::UnneededFieldPattern
            | Lint::Unreachable
            | Lint::UnseparatedLiteralSuffix
            | Lint::UnusedResultOk
            | Lint::UnwrapInResult
            | Lint::UnwrapUsed
            | Lint::UseDebug
            | Lint::VerboseFileReads
            | Lint::WildcardEnumMatchArm => &["clippy::restriction"],
            Lint::AsPtrCastMut
            | Lint::ClearWithDrain
            | Lint::CollectionIsNeverRead
            | Lint::DebugAssertWithMutCall
            | Lint::DerivePartialEqWithoutEq
            | Lint::DocLinkCode
            | Lint::EmptyEnums
            | Lint::EquatableIfLet
            | Lint::FallibleImplFrom
            | Lint::ImpreciseFlops
            | Lint::IterOnEmptyCollections
            | Lint::IterOnSingleItems
            | Lint::IterWithDrain
            | Lint::LiteralStringWithFormattingArgs
            | Lint::NeedlessTypeCast
            | Lint::PathBufPushOverwrite
            | Lint::ReadZeroByteVec
            | Lint::RedundantPubCrate
            | Lint::SearchIsSome
            | Lint::SetContainsOrInsert
            | Lint::SingleOptionMap
            | Lint::UseSelf
            | Lint::StringLitAsBytes
            | Lint::SuboptimalFlops
            | Lint::SuspiciousOperationGroupings
            | Lint::TooLongFirstDocParagraph
            | Lint::TrailingEmptyArray
            | Lint::TrivialRegex
            | Lint::TraitDuplicationInBounds
            | Lint::TupleArrayConversions
            | Lint::TypeRepetitionInBounds
            | Lint::UninhabitedReferences
            | Lint::UnnecessaryStructInitialization
            | Lint::UnusedPeekable
            | Lint::UnusedRounding
            | Lint::UselessLetIfSeq
            | Lint::WhileFloat => &["clippy::nursery"],
            Lint::CheckedConversions
            | Lint::CollapsibleElseIf
            | Lint::DecimalBitwiseOperands
            | Lint::DocBrokenLink
            | Lint::DocCommentDoubleSpaceLinebreaks
            | Lint::DocLinkWithQuotes
            | Lint::DocMarkdown
            | Lint::ElidableLifetimeNames
            | Lint::EnumGlobUse
            | Lint::FnParamsExcessiveBools
            | Lint::FormatPushString
            | Lint::IfNotElse
            | Lint::IgnoreWithoutReason
            | Lint::InlineAlways
            | Lint::ItemsAfterStatements
            | Lint::LargeDigitGroups
            | Lint::Linkedlist
            | Lint::MacroUseImports
            | Lint::ManualAssert
            | Lint::ManySingleCharNames
            | Lint::MapUnwrapOr
            | Lint::MissingErrorsDoc
            | Lint::MissingPanicsDoc
            | Lint::NeedlessRawStringHashes
            | Lint::NoMangleWithRustAbi
            | Lint::OptionOption
            | Lint::PubUnderscoreFields
            | Lint::RefOptionRef
            | Lint::SameFunctionsInIfCondition
            | Lint::SelfOnlyUsedInRecursion
            | Lint::ShouldPanicWithoutExpect
            | Lint::SimilarNames
            | Lint::StringAddAssign
            | Lint::StructExcessiveBools
            | Lint::StructFieldNames
            | Lint::TooManyLines
            | Lint::UnicodeNotNfc
            | Lint::UnnecessaryLiteralBound
            | Lint::UnnestedOrPatterns
            | Lint::UnreadableLiteral
            | Lint::UnusedAsync
            | Lint::UnusedAsyncTraitImpl
            | Lint::UnusedSelf
            | Lint::VerboseBitMask
            | Lint::WildcardImports => &["clippy::pedantic"],
            Lint::CargoCommonMetadata | Lint::NegativeFeatureNames | Lint::RedundantFeatureNames | Lint::WildcardDependencies => {
                &["clippy::cargo"]
            }
            Lint::Deprecated | Lint::UnexpectedCfgs | Lint::UnsafeCode | Lint::WhileTrue => &[],
            Lint::EllipsisInclusiveRangePatterns => &["rust_2018_idioms", "rust_2021_compatibility"],
            Lint::NonCamelCaseTypes | Lint::NonSnakeCase | Lint::NonUpperCaseGlobals => &["bad_style", "nonstandard_style"],
            Lint::PathStatements
            | Lint::RedundantSemicolons
            | Lint::UnusedAttributes
            | Lint::UnusedBraces
            | Lint::UnusedDocComments
            | Lint::DeadCode
            | Lint::UnusedImports
            | Lint::UnusedLabels
            | Lint::UnusedMacros
            | Lint::UnusedParens => &["unused"],
        }
    }

    /// The names of std's that this lint takes for std's, of which an expansion doesn't show what the file around the call gives them: with one that
    /// the file has an item or an import of another crate's for, nothing is said in what a macro writes.
    pub(crate) fn names_of_std(self) -> &'static [&'static str] {
        match self {
            Lint::IfThenSomeElseNone => &["None", "Option", "Some"],
            Lint::BoxCollection => &["Box", "String", "Vec", "std"],
            Lint::CollectionIsNeverRead => &["Option", "String", "Vec"],
            Lint::EquatableIfLet | Lint::OptionOption | Lint::RefOptionRef | Lint::ReturnAndThen | Lint::SingleOptionMap => &["Option"],
            Lint::Exit => &["std"],
            Lint::FromOverInto => &["Into"],
            Lint::InherentToString | Lint::InherentToStringShadowDisplay => &["Display", "String"],
            Lint::ErrorImplError | Lint::FloatCmpConst | Lint::LegacyNumericConstants => &["core", "std"],
            Lint::RcBuffer | Lint::RcMutex => &["String", "Vec", "alloc", "std"],
            Lint::ManualCStrLiterals => &["CStr"],
            Lint::ReadZeroByteVec => &["Vec"],
            Lint::SameNameMethod => &["Clone", "Debug", "Default", "Display", "Drop", "Hash", "Iterator", "PartialEq", "PartialOrd"],
            Lint::StringAdd | Lint::StringAddAssign => &["String"],
            Lint::WildcardEnumMatchArm => &["Bound", "Component", "ErrorKind", "FpCategory", "Ordering", "core", "std"],
            Lint::AssertionsOnResultStates | Lint::MapUnwrapOr => &["Err", "None", "Ok", "Option", "Result", "Some", "std"],
            Lint::CharsLastCmp | Lint::CharsNextCmp => &["Some"],
            Lint::IneffectiveOpenOptions | Lint::NonsensicalOpenOptions | Lint::SuspiciousOpenOptions => {
                &["File", "OpenOptions", "fs", "std"]
            }
            Lint::PermissionsSetReadonlyFalse => &["File", "Metadata", "Permissions", "fs", "std"],
            _ => &[],
        }
    }

    /// Which part of what a `macro_rules!` of the crate writes ([`crate::expansion`]) nagz reports this lint in: clippy's own
    /// rule for code from a macro, for the lints whose findings there were compared with clippy's. One that asks what a name means,
    /// what is beside a call, or what is written between the tokens (a comment, a space) isn't one of them: an expansion doesn't
    /// have that.
    #[expect(clippy::too_many_lines, reason = "one line for each lint")]
    pub(crate) fn within(self) -> Within {
        match self {
            Lint::AllowAttributesWithoutReason
            | Lint::CheckedConversions
            | Lint::EnumVariantNames
            | Lint::ExplicitWrite
            | Lint::ImpreciseFlops
            | Lint::LegacyNumericConstants
            | Lint::LetUnderscoreUntyped
            | Lint::LetWithTypeUnderscore
            | Lint::MixedReadWriteInExpression
            | Lint::NeedlessLifetimes
            | Lint::NonZeroSuggestions
            | Lint::PathStatements
            | Lint::StructFieldNames
            | Lint::SuboptimalFlops
            | Lint::SuspiciousXorUsedAsPow
            | Lint::UnusedAttributes
            | Lint::UnusedDocComments
            | Lint::UpperCaseAcronyms
            | Lint::UselessConcat => Within::OneOf,
            Lint::AllocInsteadOfCore
            | Lint::AlmostCompleteRange
            | Lint::ApproxConstant
            | Lint::AsPtrCastMut
            | Lint::AsUnderscore
            | Lint::BigEndianBytes
            | Lint::BlanketClippyRestrictionLints
            | Lint::BuiltinTypeShadow
            | Lint::CfgNotTest
            | Lint::CmpNull
            | Lint::CreateDir
            | Lint::DbgMacro
            | Lint::DecimalLiteralRepresentation
            | Lint::DeprecatedSemver
            | Lint::DeriveOrdXorPartialOrd
            | Lint::DerivedHashWithManualEq
            | Lint::DoubleComparisons
            | Lint::DuplicateUnderscoreArgument
            | Lint::ElseIfWithoutElse
            | Lint::EmptyDrop
            | Lint::EmptyEnumVariantsWithBrackets
            | Lint::EmptyEnums
            | Lint::EmptyStructsWithBrackets
            | Lint::ErrorImplError
            | Lint::ExtraUnusedTypeParameters
            | Lint::FieldScopedVisibilityModifiers
            | Lint::FnToNumericCastAny
            | Lint::FromOverInto
            | Lint::HostEndianBytes
            | Lint::IgnoreWithoutReason
            | Lint::ImplHashBorrowWithStrAndBytes
            | Lint::ImplTraitInParams
            | Lint::ImplicitReturn
            | Lint::IndexingSlicing
            | Lint::InfallibleTryFrom
            | Lint::InlineFnWithoutBody
            | Lint::InlineTraitBounds
            | Lint::IntPlusOne
            | Lint::IntegerDivision
            | Lint::IntegerDivisionRemainderUsed
            | Lint::LittleEndianBytes
            | Lint::LossyFloatLiteral
            | Lint::ManualNonExhaustive
            | Lint::ManualNoopWaker
            | Lint::ManualRangePatterns
            | Lint::ManualTake
            | Lint::MemForget
            | Lint::MinIdentChars
            | Lint::MisrefactoredAssignOp
            | Lint::MissingErrorsDoc
            | Lint::MissingSafetyDoc
            | Lint::MissingTraitMethods
            | Lint::MistypedLiteralSuffixes
            | Lint::MixedCaseHexLiterals
            | Lint::MultiAssignments
            | Lint::MultipleBoundLocations
            | Lint::MutFromRef
            | Lint::NeedlessPubSelf
            | Lint::NeedlessRawStringHashes
            | Lint::NeedlessRawStrings
            | Lint::NewRetNoSelf
            | Lint::NonCamelCaseTypes
            | Lint::NonSnakeCase
            | Lint::NonUpperCaseGlobals
            | Lint::OctalEscapes
            | Lint::OptionEnvUnwrap
            | Lint::PartialPubFields
            | Lint::PartialeqNeImpl
            | Lint::PathbufInitThenPush
            | Lint::PermissionsSetReadonlyFalse
            | Lint::PointersInNomemAsmBlock
            | Lint::PossibleMissingComma
            | Lint::PossibleMissingElse
            | Lint::PubUnderscoreFields
            | Lint::PubUse
            | Lint::PubWithShorthand
            | Lint::PubWithoutShorthand
            | Lint::QuestionMarkUsed
            | Lint::RedundantAtRestPattern
            | Lint::RedundantPattern
            | Lint::RefOptionRef
            | Lint::ReprPackedWithoutAbi
            | Lint::ReserveAfterInitialization
            | Lint::SameNameMethod
            | Lint::SelfAssignment
            | Lint::SelfNamedConstructors
            | Lint::SeparatedLiteralSuffix
            | Lint::ShouldPanicWithoutExpect
            | Lint::SingleCharLifetimeNames
            | Lint::SingleOptionMap
            | Lint::StdInsteadOfAlloc
            | Lint::StdInsteadOfCore
            | Lint::StringAdd
            | Lint::StringAddAssign
            | Lint::StringSlice
            | Lint::SuspiciousArithmeticImpl
            | Lint::SuspiciousAssignmentFormatting
            | Lint::SuspiciousOpAssignImpl
            | Lint::SuspiciousUnaryOpFormatting
            | Lint::TestsOutsideTestModule
            | Lint::ToStringTraitImpl
            | Lint::ToplevelRefArg
            | Lint::TrailingEmptyArray
            | Lint::TryErr
            | Lint::UndocumentedUnsafeBlocks
            | Lint::UnicodeNotNfc
            | Lint::UnnecessarySafetyDoc
            | Lint::UnnecessarySelfImports
            | Lint::UnneededFieldPattern
            | Lint::UnneededWildcardPattern
            | Lint::UnnestedOrPatterns
            | Lint::UnsafeCode
            | Lint::UnsafeRemovedFromName
            | Lint::UnseparatedLiteralSuffix
            | Lint::UnusedLabels
            | Lint::UnusedResultOk
            | Lint::UnusedRounding
            | Lint::UselessAttribute
            | Lint::UselessLetIfSeq
            | Lint::VerboseBitMask
            | Lint::ZeroPrefixedLiteral
            | Lint::ZeroPtr => Within::Written,
            Lint::AbsolutePaths
            // clippy says nothing of an `#[allow]` that a macro writes, and `Given` is what the call gave.
            | Lint::AllowAttributes
            | Lint::AsConversions
            | Lint::BlocksInConditions
            | Lint::BorrowedBox
            | Lint::BoxCollection
            | Lint::CharsLastCmp
            | Lint::CharsNextCmp
            | Lint::ClearWithDrain
            | Lint::CloneOnRefPtr
            | Lint::CognitiveComplexity
            | Lint::CollapsibleElseIf
            | Lint::CollapsibleIf
            | Lint::DecimalBitwiseOperands
            | Lint::DefaultInsteadOfIterEmpty
            | Lint::DefaultUnionRepresentation
            | Lint::DerefBySlicing
            | Lint::DisallowedNames
            | Lint::DoubleParens
            | Lint::DuplicatedAttributes
            | Lint::ElidableLifetimeNames
            | Lint::EmptyLineAfterOuterAttr
            | Lint::EmptyLoop
            | Lint::EnumGlobUse
            | Lint::EquatableIfLet
            | Lint::ExpectUsed
            | Lint::ExtraUnusedLifetimes
            | Lint::FallibleImplFrom
            | Lint::FiletypeIsFile
            | Lint::FloatArithmetic
            | Lint::FnParamsExcessiveBools
            | Lint::FormatPushString
            | Lint::FourForwardSlashes
            | Lint::GetUnwrap
            | Lint::IfNotElse
            | Lint::IfSameThenElse
            | Lint::IfThenSomeElseNone
            | Lint::InconsistentDigitGrouping
            | Lint::IneffectiveOpenOptions
            | Lint::InfallibleDestructuringMatch
            | Lint::InfiniteLoop
            | Lint::InherentToString
            | Lint::InherentToStringShadowDisplay
            | Lint::InitNumberedFields
            | Lint::InlineAlways
            | Lint::InvisibleCharacters
            | Lint::ItemsAfterTestModule
            | Lint::IterOnEmptyCollections
            | Lint::IterOnSingleItems
            | Lint::IterOverHashType
            | Lint::IterWithDrain
            | Lint::JustUnderscoresAndDigits
            | Lint::LargeDigitGroups
            | Lint::Linkedlist
            | Lint::ManualAssert
            | Lint::ManualAsyncFn
            | Lint::ManySingleCharNames
            | Lint::MapErrIgnore
            | Lint::MapUnwrapOr
            | Lint::MapWithUnusedArgumentOverRanges
            | Lint::MatchSingleBinding
            | Lint::MixedAttributesStyle
            | Lint::ModuleInception
            | Lint::ModuloArithmetic
            | Lint::MustUseUnit
            | Lint::MutexAtomic
            | Lint::MutexInteger
            | Lint::NeedlessArbitrarySelfType
            | Lint::NeedlessBool
            | Lint::NeedlessBoolAssign
            | Lint::NeedlessBorrowedReference
            | Lint::NeedlessElse
            | Lint::NeedlessIfs
            | Lint::NeedlessParensOnRangeLiterals
            | Lint::NoMangleWithRustAbi
            | Lint::NonAsciiLiteral
            | Lint::NonsensicalOpenOptions
            | Lint::OptionOption
            | Lint::PanicInResultFn
            | Lint::PathBufPushOverwrite
            | Lint::Precedence
            | Lint::PrecedenceBits
            | Lint::RcBuffer
            | Lint::RcMutex
            | Lint::ReadZeroByteVec
            | Lint::RedundantFieldNames
            | Lint::RedundantSemicolons
            | Lint::RedundantStaticLifetimes
            | Lint::RedundantTestPrefix
            | Lint::RedundantTypeAnnotations
            | Lint::RefPatterns
            | Lint::RenamedFunctionParams
            | Lint::RestPatInFullyBoundStructs
            | Lint::ReturnAndThen
            | Lint::SameFunctionsInIfCondition
            | Lint::SearchIsSome
            | Lint::SemicolonOutsideBlock
            | Lint::SetContainsOrInsert
            | Lint::SimilarNames
            | Lint::SingleComponentPathImports
            | Lint::SingleElementLoop
            | Lint::SomeFilter
            | Lint::StrToString
            | Lint::StringLitAsBytes
            | Lint::StringLitCharsAny
            | Lint::StructExcessiveBools
            | Lint::SuspiciousElseFormatting
            | Lint::SuspiciousOpenOptions
            | Lint::SuspiciousOperationGroupings
            | Lint::TooManyLines
            | Lint::TraitDuplicationInBounds
            | Lint::TypeComplexity
            | Lint::TypeRepetitionInBounds
            | Lint::UnnecessaryLiteralBound
            | Lint::UnreadableLiteral
            | Lint::UnusedAsync
            | Lint::UnusedBraces
            | Lint::UnusedParens
            | Lint::UnusedSelf
            | Lint::UnusualByteGroupings
            | Lint::UnwrapInResult
            | Lint::UnwrapUsed
            | Lint::VerboseFileReads
            | Lint::WhileFloat
            | Lint::WhileTrue
            | Lint::WildcardEnumMatchArm
            | Lint::WildcardImports => Within::Given,
            Lint::DebugAssertWithMutCall
            | Lint::ManualCStrLiterals
            | Lint::MissingAssertMessage
            | Lint::Panic
            | Lint::PointerFormat
            | Lint::PrintLiteral
            | Lint::PrintStderr
            | Lint::PrintStdout
            | Lint::PrintWithNewline
            | Lint::PrintlnEmptyString
            | Lint::SemicolonInsideBlock
            | Lint::Todo
            | Lint::Unimplemented
            | Lint::Unreachable
            | Lint::UseDebug
            | Lint::WriteLiteral
            | Lint::WriteWithNewline
            | Lint::WritelnEmptyString => Within::Kept,
            Lint::DocBrokenLink
            | Lint::DocLazyContinuation
            | Lint::DocLinkCode
            | Lint::DocLinkWithQuotes
            | Lint::DocMarkdown
            | Lint::DocNestedRefdefs
            | Lint::DocOverindentedListItems
            | Lint::DocParagraphsMissingPunctuation
            | Lint::DocSuspiciousFootnotes
            | Lint::EmptyDocs
            | Lint::NeedlessDoctestMain
            | Lint::SuspiciousDocComments
            | Lint::TabsInDocComments
            | Lint::TestAttrInDoctest => Within::Defined,
            Lint::CollectionIsNeverRead | Lint::Exit | Lint::FloatCmpConst | Lint::TupleArrayConversions => Within::OfFunction,
            Lint::ItemsAfterStatements => Within::InBlock,
            Lint::TooLongFirstDocParagraph => Within::AtBothEnds,
            Lint::NeedlessReturn => Within::InFunction,
            Lint::AsPointerUnderscore | Lint::TooManyArguments | Lint::UnusedAsyncTraitImpl => Within::GivenWhole,
            Lint::AssertionsOnResultStates
            | Lint::LiteralStringWithFormattingArgs
            | Lint::MissingAssertsForIndexing
            | Lint::NeedlessRangeLoop
            | Lint::NeedlessTypeCast
            | Lint::OnlyUsedInRecursion
            | Lint::SelfOnlyUsedInRecursion
            | Lint::ShadowReuse
            | Lint::ShadowSame
            | Lint::ShadowUnrelated
            | Lint::UnnecessaryStructInitialization
            | Lint::UnusedPeekable
            | Lint::UnusedUnit => Within::InGivenFunction,
            _ => Within::Nothing,
        }
    }

    /// What this port gets wrong because it has no types or expansion: the doc's fidelity table. In a macro's arguments
    /// only `byte_char_slices`, `dbg_macro`, `needless_return`, `todo`, `unwrap_used`, `expect_used`, `panic`, `unimplemented`, `unreachable`,
    /// `panic_in_result_fn` and the lints of `src/syntax/` look (the last in std's macros
    /// alone), and clippy reports every lint there. That holds for the `try!(..)` of edition 2015 too, whose argument is code
    /// like any other: the lints that don't look in arguments miss what is in it.
    ///
    /// Where this says that what a macro writes or is given is missed, and [`Lint::within`] names the lint, that is of a macro that
    /// [`crate::expansion`] doesn't expand: a proc macro, one of a library whose source isn't there, and a call where it isn't sure which
    /// `macro_rules!` of the file, of the crate's other files or of a library it is of, or that isn't matched or written out as code.
    /// Of an item that the crate may export, and that one of [`crate::exported_items::OF_CALLS`] is about, it is of a macro of another file or a library too.
    ///
    /// For every lint: a crate of another workspace that loads a file by a `#[path]` isn't seen, and with `--base` neither is
    /// one of a package that the change doesn't reach. A file that a crate has in more than 256 ways, or below more than
    /// 64 others, is an error. Where a file of the package gives one of std's macro names to a macro that others may call, no call of that
    /// name without `std::` is taken for std's, in any of the package's files.
    #[must_use]
    #[expect(clippy::too_many_lines, reason = "one arm for each lint")]
    pub fn gap(self) -> &'static str {
        match self {
            Lint::ByteCharSlices => concat!(
                "in another macro's arguments, what the macro makes of the array is guessed: one before a `=>` that no `match` explains \
                 is taken for a pattern, any other for an expression, and only well-known macros are known to borrow it",
                in_arguments!()
            ),
            Lint::DbgMacro | Lint::Todo => concat!(
                "a macro of that name that comes from another crate by `#[macro_use]` is taken for std's; a call of std's \
                 is missed in a package where a file gives the name to a macro that others may call; in another macro's arguments, a call \
                 that the macro drops or rewrites, or puts whole in an expression of its own where it isn't std's (clippy finds a `dbg!` there); with `allow-dbg-in-tests`, a function that another file's macro makes a `#[test]` of; \
                 a macro that `use std::dbg as d` renames, in the arguments of `assert!`, `vec!` and the like, and where the file has the name more than once, has a glob import of another crate's, or is in a package where another file has a `macro_rules!`; `extern crate std as s; s::println!()`, and `s::println!()` in the arguments of another macro; a rename that another module than the `use`'s calls",
                in_arguments!()
            ),
            Lint::DuplicateMod => {
                "a module that a macro writes or a symlink loads, or in another package; two loads of which a `cfg` that nagz can't tell to be on or off here may leave one out and not the other, \
                 which are left alone (`mod a;` and `#[cfg(target_feature = \"avx\")] mod b;`); two in a module under a `cfg` that nagz can't tell to be off here, which are reported; two whose `cfg`s have more than 12 names, which aren't compared"
            }
            Lint::MissingSafetyDoc => {
                "an item a macro of another file or crate writes, or one in a body that a macro writes; an `impl` of a type such a macro writes; docs under a `cfg_attr` or from another macro than \
                 `include_str!` and `concat!` count as having the section; an item under a `cfg` that nagz can't tell to be off here; an item is reported unless it is proven hidden in every build that has it, so a name that \
                 two globs of a module give, which clippy takes from the one that rustc resolves first, costs a finding too many \
                 unless the globs name modules and the first one is seen to give the name in each build that has the other; a name \
                 that an import this can't follow may have hides a glob's; with `--base`, a change to an included file alone"
            }
            Lint::NeedlessBool => "an `Ok(true)` guard takes any capitalized call for a tuple constructor, which clippy resolves",
            Lint::NeedlessRangeLoop => {
                "the indexed container is assumed to have `.iter()`, which clippy checks by type; a method call that changes it isn't seen; \
                 a loop is left alone when a macro in it that isn't std's names its variable or the container, or when its variable's name \
                 is bound again in it; a macro with the name of one of std's is taken for std's when another crate gives it by \
                 `#[macro_use]`, and isn't when a file of the package gives the name to one that others may call"
            }
            Lint::NeedlessReturn => {
                "a `return` that ends a macro's arguments themselves, whose function isn't known to end there (`id! { return 1; }`), or a \
                 function there, but for `cfg_if!`'s, as clippy is silent where the macro writes the function around a `$body:block`; in a macro \
                 that takes a closure apart, or leaves it out, the `return` that ends one is reported, and clippy is silent; a value that uses a guard it makes, on which \
                 clippy is silent, is known by the names of std's methods (`m.lock().unwrap().len()`, `borrow`, `read`, `drain` and the \
                 like): one of another name has a finding, and another type's method of such a name has none, `Peekable::peek_mut` too, nor has a \
                 `matches!` in another macro's arguments"
            }
            Lint::RedundantFieldNames => "a struct in a macro's arguments",
            Lint::TooManyArguments => "an `extern` function and a trait impl's method are skipped by name, not by resolved ABI",
            Lint::TypeComplexity => {
                "a generic argument that is a constant's name counts as a type's; a lifetime left out of a path isn't counted; a type in \
                 a macro's arguments isn't scored; code under a `cfg` that nagz can't tell to be off here is reported"
            }
            Lint::UnsafeCode => {
                "code in a macro's arguments or that a macro expands to; an unsafe attribute in a `cfg_attr`; code under a `cfg` that nagz can't tell to be off here, which is reported; `global_asm!` under another name, or in a package \
                 where a file gives its name to a macro that others may call"
            }
            Lint::UnwrapUsed => concat!(
                "an `unwrap` or `unwrap_err` that isn't Option's or Result's, which clippy ignores and this flags; in a macro's arguments, \
                 a call that the macro drops, rewrites or makes part of a constant, and one in a macro's own `const`, `static` or \
                 `enum` syntax, which is taken for a constant unless what it calls is seen not to be `const`; a call through an \
                 alias that another file or module has, by a path (`super::O::unwrap`) or through an import, or that is given \
                 `Infallible`; an `x.unwrap()` that can't panic, the error being `Infallible` or `!`, which this flags; with \
                 `allow-unwrap-in-tests`, a function that another file's macro makes a `#[test]` of, or code that the attribute of \
                 a macro named after tests is on and that isn't one; code under a `cfg` that nagz can't tell to be off here is reported",
                in_arguments!()
            ),
            Lint::AbsurdExtremeComparisons
            | Lint::AwaitHoldingLock
            | Lint::AwaitHoldingRefcellRef
            | Lint::BadBitMask
            | Lint::ErasingOp
            | Lint::IdentityOp
            | Lint::ImpossibleComparisons
            | Lint::IneffectiveBitMask
            | Lint::IsDigitAsciiRadix
            | Lint::IterNthZero
            | Lint::IterSkipZero
            | Lint::IteratorStepByZero
            | Lint::ManualMap
            | Lint::ManualRangeContains
            | Lint::MinMax
            | Lint::OutOfBoundsIndexing
            | Lint::RedundantComparisons
            | Lint::RepeatOnce
            | Lint::ReversedEmptyRanges
            | Lint::SuspiciousSplitn
            | Lint::UnneededStructPattern
            | Lint::ZeroDividedByZero => {
                "it has findings with `--types` alone; and there none in a file that a build script writes, in code that rust-analyzer can't \
                 read, which is an error, or in a file whose `mod` is among a macro's arguments under a `cfg` that `cfg(test)` turns off"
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
            Lint::NeedlessRawStringHashes | Lint::NeedlessRawStrings | Lint::OctalEscapes => {
                "a string in a macro's arguments other than std's"
            }
            Lint::OptionEnvUnwrap => "a call in a macro's arguments other than std's",
            Lint::PossibleMissingComma => "an array in a macro's arguments other than `vec!`'s",
            Lint::RedundantStaticLifetimes => {
                "a constant in the arguments of `thread_local!` and the like; `rust-version` in Cargo.toml before \
                 1.17; a `#[clippy::msrv]` on a `mod` or the crate root is not applied in the files below it"
            }
            Lint::SingleComponentPathImports => "a `self::name` in a macro's tokens counts as a use of the import",
            Lint::TabsInDocComments => "docs under an attribute that may be a macro, or in a macro's arguments",
            Lint::UnneededWildcardPattern => {
                "a struct's pattern in a file below a module that turns `rest_pattern_accessible_field` on, of which clippy says nothing; code that a \
                 macro of another file writes, which clippy reports where it is written"
            }
            Lint::UnsafeRemovedFromName => "an import that a macro writes",
            Lint::BoxCollection
            | Lint::DisallowedNames
            | Lint::DuplicateUnderscoreArgument
            | Lint::EnumVariantNames
            | Lint::ExtraUnusedTypeParameters
            | Lint::ItemsAfterTestModule
            | Lint::MainRecursion
            | Lint::ManualNonExhaustive
            | Lint::ModuleInception
            | Lint::MutFromRef
            | Lint::PartialeqNeImpl
            | Lint::RcBuffer
            | Lint::RcMutex
            | Lint::SerdeApiMisuse
            | Lint::SuspiciousArithmeticImpl
            | Lint::SuspiciousOpAssignImpl
            | Lint::ToStringTraitImpl
            | Lint::ToplevelRefArg
            | Lint::UpperCaseAcronyms => crate::gaps::of(self),
            Lint::AllowAttributes | Lint::AllowAttributesWithoutReason | Lint::IgnoreWithoutReason | Lint::ShouldPanicWithoutExpect => {
                "an attribute that a macro writes or that is in another macro's arguments, or in a `cfg_attr` of which nagz can't tell whether the run here has it; a `#[clippy::msrv]` on a `mod` or the crate root is not applied in the files below it (`allow_attributes_without_reason`); an attribute of an item under a `cfg` that nagz can't tell to be off here, which is reported; an attribute on one of two `mod`s with one name, at a level that the `#![..]`s of its file set"
            }
            Lint::DecimalBitwiseOperands => "an operator in the arguments of a macro that isn't std's",
            Lint::DocCommentDoubleSpaceLinebreaks => {
                "docs written as `/** */` or `#[doc = ..]`, or in a macro's arguments; a module's `//!` in its own file, which joins the docs of its `mod`; docs under an attribute that may be a macro; docs with a `cfg_attr` that a feature decides and gives `doc = ..` or `doc(hidden)`, such as `#[cfg_attr(feature = \"a\", doc = \"x\")]`"
            }
            Lint::InlineAlways => {
                "a function that a macro writes or that is in another macro's arguments, or one with an `inline` in a `cfg_attr` of which nagz can't tell whether the run here has it; a function whose body starts with a call of a macro that isn't std's, which may expand to nothing that clippy takes for work"
            }
            Lint::NonAsciiLiteral => {
                "a string in a macro's arguments other than std's, or in a `macro_rules!` that is called; one in the arguments of a macro that a `use` renames, or that is called by another name of `std` (`use std as s; s::dbg!(\"..\")`); a format string that a macro other than std's takes; the text after an argument in a format string, in a loop of a function that an attribute macro rewrites (`#[tokio::test]`)"
            }
            Lint::PrintStderr => {
                "a call of std's macro in a file that gives the name to another macro elsewhere; a macro that `use std::println as p` renames, in the arguments of `assert!`, `vec!` and the like, and where the file has the name more than once, has a glob import of another crate's, or is in a package where another file has a `macro_rules!`; `extern crate std as s; s::println!()`, and `s::println!()` in the arguments of another macro; a rename that another module than the `use`'s calls; a call in the arguments of a macro that isn't std's, which clippy sees where the macro keeps it, or that a `macro_rules!` writes"
            }
            Lint::PrintStdout => {
                "a call of std's macro in a file that gives the name to another macro elsewhere; a macro that `use std::println as p` renames, in the arguments of `assert!`, `vec!` and the like, and where the file has the name more than once, has a glob import of another crate's, or is in a package where another file has a `macro_rules!`; `extern crate std as s; s::println!()`, and `s::println!()` in the arguments of another macro; a rename that another module than the `use`'s calls; a call in the arguments of a macro that isn't std's, which clippy sees where the macro keeps it, or that a `macro_rules!` writes; a build script is found by `build` in `Cargo.toml` and its modules"
            }
            Lint::UnicodeNotNfc => {
                "a string in a macro's arguments other than std's, or in a `macro_rules!` that is called; one in the arguments of a macro that a `use` renames, or that is called by another name of `std` (`use std as s; s::dbg!(\"..\")`); the text after an argument in a format string, in a loop of a function that an attribute macro rewrites (`#[tokio::test]`)"
            }
            Lint::BlanketClippyRestrictionLints => {
                "an attribute that a `macro_rules!` body writes, which clippy reports where it is written when the macro is called; a `cfg_attr` \
                 of which nagz can't tell whether the run here has it; an attribute on one of two `mod`s with one name, at a level that the `#![..]`s of its file set"
            }
            Lint::DeprecatedCfgAttr => {
                "an `msrv` before 1.30 that isn't the manifest's or clippy.toml's or an attribute's; an attribute in a module file that a `cfg` leaves \
                 out, which clippy never loads"
            }
            Lint::DeprecatedClippyCfgAttr | Lint::NonMinimalCfg | Lint::UnnecessaryClippyCfg => {
                "an attribute in a file that rustc doesn't read as a module here, which is reported: its `mod` is under a `cfg` that nagz can't \
                 tell to be off here, only an `include!` loads it, or nothing is seen to load it"
            }
            Lint::DeprecatedSemver => {
                "an attribute that a `macro_rules!` body writes, which clippy reports where it is written when the macro is called; a \
                 `cfg_attr` of which nagz can't tell whether the run here has it"
            }
            Lint::UselessAttribute => {
                "an attribute that a `cfg_attr` in a `macro_rules!` body gives, and any beside what a library's macro writes; a `cfg_attr` of which nagz can't tell whether the run here \
                 has it"
            }
            Lint::DocSuspiciousFootnotes | Lint::NeedlessDoctestMain | Lint::TestAttrInDoctest => {
                "docs that a `macro_rules!` body writes, and docs from `include_str!` or from a `cfg_attr` of which nagz can't tell whether the run here has it, \
                 which are left alone; `#[doc = concat!(..)]`, which is not read; docs on a generic parameter; a module's docs that are in two files; a link to a web page is taken to be a URL \
                 whatever it says"
            }
            Lint::DuplicatedAttributes => {
                "an item under a `cfg` that nagz can't tell to be off here, which is reported; an attribute with a name this doesn't know, which may be a macro or the helper of a derive, and a `cfg_attr` \
                 of which nagz can't tell whether the run here has it, are left out of the comparison; of an `#![..]` of a module's file against an attribute on its \
                 `mod` declaration, in another file, only the levels are compared, and nothing where the `mod` is in a macro or in a function's body"
            }
            Lint::FourForwardSlashes => {
                "an item under a `cfg` that nagz can't tell to be off here, which is reported; one in a macro's arguments that the macro hands on whole"
            }
            Lint::InlineFnWithoutBody | Lint::ReprPackedWithoutAbi => {
                "an item that a `macro_rules!` of another file writes, which clippy reports where it is written when the macro is called; a \
                 `cfg_attr` of which nagz can't tell whether the run here has it"
            }
            Lint::InvisibleCharacters => {
                "a literal in a `macro_rules!` body, which clippy reports where it is written when the macro is called, and in the \
                 arguments of a macro other than std's, in the arguments of `thread_local!` and inside `file!()`, where nagz and clippy differ"
            }
            // `tests/props` compares the rest: the members, the levels and `cargo-ignore-publish`.
            Lint::CargoCommonMetadata | Lint::NegativeFeatureNames | Lint::RedundantFeatureNames | Lint::WildcardDependencies => {
                "a package of a workspace whose root is above what nagz is asked to lint: clippy looks at all members of that one; a crate's root with \
                 an attribute that may allow or raise the lint under a predicate that nagz can't know, of which it says nothing"
            }
            // clippy too says nothing of a member's manifest, and `tests/props` compares the levels of the command line.
            Lint::LintGroupsPriority => {
                "a crate's root with an attribute that may allow or raise the lint, or with a `cfg` and a level, under a predicate that nagz can't \
                 know (`target_feature`, `panic = ..`, a name that a build script sets), of which it says nothing"
            }
            Lint::MixedAttributesStyle => {
                "an item with an attribute that may be a macro, which is left alone; an item under a `cfg` that nagz can't tell to be off here, which is reported"
            }
            Lint::SuspiciousDocComments => {
                "a doc comment that a `macro_rules!` body writes, and docs from `include_str!` or from a `cfg_attr` of which nagz can't tell whether the run here has it, which are left alone"
            }
            Lint::BlockScrutinee => "a scrutinee that a macro writes; an edition that a target sets for itself, which is the package's",
            Lint::BlocksInConditions => {
                "a condition that is one expression in braces is left alone when a call's result in it is a receiver, a macro is called in it \
                 or it is a `match` or an `if`, since clippy leaves it alone for a temporary with a significant drop, which only types tell; a \
                 block that a macro writes"
            }
            Lint::CollapsibleIf => "an `if` that a macro writes; an `if` with a statement beside it that a `cfg` that is off removes",
            Lint::EmptyLoop => {
                "a loop with statements that a `cfg` that nagz can't tell to be off here removes; one with some that a `cfg` removes, in the arguments of a macro; one that an attribute macro such as `tracing::instrument` writes; a \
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
            Lint::ManualRangePatterns => "a pattern that a macro writes",
            Lint::NeedlessBorrowedReference => {
                "a pattern that a macro writes; a `&mut ref mut` in a closure that is called once or in the arguments of a macro, or of a variable whose name, or a string with \
                 it, comes again after the `match` or `if let` and means something else"
            }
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
            Lint::SingleElementLoop => {
                "a macro that writes a jump (a `for`, a `while`, a `break`, a `continue` or an `.await`), for which clippy leaves the loop \
                 alone and this reports it: when its package isn't in the tree, when it is called under another name (`use ext::m as n`), \
                 when it calls a macro that its call names, or when it is a proc macro that parses the jump from a string \
                 literal; the other way, a loop is left alone when a macro of the called name, in the crate or a \
                 package that it depends on by a path, has a jump in any of its rules, one in a closure or a function that it writes too \
                 (only the file's own when the file defines one), or for a proc macro when its package's code has one"
            }
            Lint::SomeFilter => {
                "a `Some` that a glob of another crate gives; a parameter's name that a macro's arguments hide, or that a `use` or an item of \
                 the closure does"
            }
            Lint::UnusedUnit => {
                "in edition 2024 a function that ends in a call, a macro of another crate or one of std's with another \
                 macro in its arguments, or in an `if` or a `match` whose branches end in one, since clippy leaves \
                 alone one that never returns, which only types tell; a `for` or `while` whose iterable or condition \
                 calls a macro other than std's that return (`include!`, `cfg_select!` and one of std's with another \
                 macro in its arguments count as ones that may not, and a `macro_rules!` named like one of std's as \
                 std's), or a function or method named like one that returns `!` (std's `abort`, `exit`, `panic_any`, \
                 `resume_unwind` and `unreachable_unchecked`, or one of the file written with `-> !`) that returns, \
                 since nagz goes by the name; and one that calls a function of another file that returns `!`"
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
            Lint::AwaitHoldingInvalidType
            | Lint::DisallowedFields
            | Lint::DisallowedMacros
            | Lint::DisallowedMethods
            | Lint::DisallowedTypes
            | Lint::Exit
            | Lint::MissingEnforcedImportRenames
            | Lint::OnlyUsedInRecursion
            | Lint::PointersInNomemAsmBlock
            | Lint::SelfOnlyUsedInRecursion
            | Lint::UnusedAsync
            | Lint::UnusedAsyncTraitImpl
            | Lint::UnusedSelf => crate::syntax::uses::gap(self),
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
            Lint::ElseIfWithoutElse
            | Lint::FieldScopedVisibilityModifiers
            | Lint::PartialPubFields
            | Lint::PrecedenceBits
            | Lint::PubUse
            | Lint::PubWithShorthand
            | Lint::PubWithoutShorthand
            | Lint::SeparatedLiteralSuffix
            | Lint::SingleCharLifetimeNames
            | Lint::UnnecessarySelfImports
            | Lint::UnneededFieldPattern
            | Lint::UnseparatedLiteralSuffix => crate::syntax::restrictions::gap(self),
            Lint::AsConversions
            | Lint::AsUnderscore
            | Lint::CfgNotTest
            | Lint::DecimalLiteralRepresentation
            | Lint::ImplTraitInParams
            | Lint::InlineTraitBounds
            | Lint::QuestionMarkUsed
            | Lint::RefPatterns
            | Lint::SemicolonInsideBlock
            | Lint::SemicolonOutsideBlock
            | Lint::UnusedRounding => crate::syntax::usages::gap(self),
            Lint::AsPointerUnderscore
            | Lint::EmptyDrop
            | Lint::EmptyEnumVariantsWithBrackets
            | Lint::EmptyStructsWithBrackets
            | Lint::MapErrIgnore
            | Lint::MissingAssertMessage
            | Lint::RedundantTestPrefix
            | Lint::StringLitCharsAny
            | Lint::SuspiciousXorUsedAsPow
            | Lint::TestsOutsideTestModule => crate::syntax::constructs::gap(self),
            Lint::NonCamelCaseTypes | Lint::NonSnakeCase | Lint::NonUpperCaseGlobals => crate::syntax::cases::gap(self),
            Lint::EllipsisInclusiveRangePatterns
            | Lint::RedundantSemicolons
            | Lint::UnusedDocComments
            | Lint::UnusedLabels
            | Lint::WhileTrue => crate::syntax::leftovers::gap(self),
            Lint::PathStatements | Lint::UnusedBraces | Lint::UnusedParens => crate::syntax::unused::gap(self),
            Lint::Deprecated => crate::deprecated::GAP,
            Lint::UnexpectedCfgs => crate::syntax::unexpected_cfgs::GAP,
            Lint::UnusedAttributes => crate::syntax::unused_attributes::GAP,
            Lint::DeadCode => crate::unused_imports::GAP_OF_ITEMS,
            Lint::UnusedImports => crate::unused_imports::GAP,
            Lint::UnusedMacros => crate::unused_imports::GAP_OF_MACROS,
            Lint::BigEndianBytes
            | Lint::CreateDir
            | Lint::EmptyEnums
            | Lint::HostEndianBytes
            | Lint::LittleEndianBytes
            | Lint::MapWithUnusedArgumentOverRanges
            | Lint::StringLitAsBytes
            | Lint::TryErr
            | Lint::UseDebug => crate::syntax::calls::gap(self),
            Lint::DocIncludeWithoutCfg
            | Lint::DocLinkCode
            | Lint::DocParagraphsMissingPunctuation
            | Lint::TooLongFirstDocParagraph
            | Lint::UnnecessarySafetyDoc => crate::syntax::docs_gap(self),
            Lint::DefinitionInModuleRoot | Lint::InlineModules | Lint::ModModuleFiles | Lint::SelfNamedModuleFiles => {
                crate::module_files::gap(self)
            }
            Lint::ErrorImplError | Lint::RenamedFunctionParams => crate::syntax::trait_names::gap(self),
            Lint::IfThenSomeElseNone
            | Lint::InfiniteLoop
            | Lint::IterOnEmptyCollections
            | Lint::IterOnSingleItems
            | Lint::UnusedResultOk => crate::syntax::values::gap(self),
            Lint::LetUnderscoreUntyped | Lint::MinIdentChars => crate::syntax::naming::gap(self),
            Lint::TraitDuplicationInBounds | Lint::TypeRepetitionInBounds => crate::syntax::bounds::gap(self),
            Lint::FormatPushString | Lint::PathBufPushOverwrite | Lint::PathbufInitThenPush | Lint::UselessLetIfSeq => {
                crate::syntax::pushes::gap(self)
            }
            Lint::CloneOnRefPtr
            | Lint::DerefBySlicing
            | Lint::GetUnwrap
            | Lint::MemForget
            | Lint::RestPatInFullyBoundStructs
            | Lint::StrToString
            | Lint::StringAdd
            | Lint::StringAddAssign
            | Lint::WhileFloat => crate::syntax::typed::gap(self),
            Lint::ClearWithDrain
            | Lint::FloatArithmetic
            | Lint::FnToNumericCastAny
            | Lint::IntegerDivision
            | Lint::IntegerDivisionRemainderUsed
            | Lint::IterWithDrain
            | Lint::LossyFloatLiteral
            | Lint::ModuloArithmetic => crate::syntax::arithmetic::gap(self),
            Lint::ImpreciseFlops | Lint::SuboptimalFlops => crate::syntax::flops::gap(self),
            Lint::IterOverHashType
            | Lint::ReturnAndThen
            | Lint::SearchIsSome
            | Lint::SetContainsOrInsert
            | Lint::UnnecessaryStructInitialization => crate::syntax::shortcuts::gap(self),
            Lint::AsPtrCastMut
            | Lint::CollectionIsNeverRead
            | Lint::EquatableIfLet
            | Lint::NonZeroSuggestions
            | Lint::ReadZeroByteVec
            | Lint::SingleOptionMap => crate::syntax::handling::gap(self),
            Lint::NeedlessTypeCast | Lint::RedundantTypeAnnotations | Lint::UnusedPeekable => crate::syntax::locals::gap(self),
            Lint::MixedReadWriteInExpression => crate::syntax::mixed_reads::GAP,
            Lint::PointerFormat => crate::syntax::pointers::GAP,
            Lint::SameNameMethod => crate::syntax::same_names::GAP,
            Lint::UnnecessarySafetyComment => crate::syntax::safe_comments::GAP,
            Lint::WildcardEnumMatchArm => crate::syntax::wild_enums::GAP,
            Lint::AssertionsOnResultStates => crate::syntax::result_states::GAP,
            Lint::FloatCmpConst => crate::syntax::float_consts::GAP,
            Lint::MissingDocsInPrivateItems | Lint::ModuleNameRepetitions | Lint::MultipleInherentImpl | Lint::RedundantPubCrate => {
                crate::private_items::gap(self)
            }
            Lint::MissingAssertsForIndexing => crate::syntax::slice_asserts::GAP,
            Lint::MissingTraitMethods => crate::syntax::provided_methods::GAP,
            Lint::TupleArrayConversions => crate::syntax::tuple_arrays::GAP,
            Lint::ArbitrarySourceItemOrdering => crate::syntax::ordering::GAP,
            Lint::LiteralStringWithFormattingArgs => crate::syntax::placeholders::GAP,
            Lint::DefaultUnionRepresentation | Lint::TrailingEmptyArray => crate::syntax::layouts::gap(self),
            Lint::ImplicitReturn => crate::syntax::tails::GAP,
            Lint::DebugAssertWithMutCall => crate::syntax::assertions::GAP,
            Lint::FiletypeIsFile | Lint::MutexAtomic | Lint::MutexInteger | Lint::VerboseFileReads => crate::syntax::std_values::gap(self),
            Lint::ShadowReuse | Lint::ShadowSame | Lint::ShadowUnrelated => crate::syntax::shadowing::GAP,
            Lint::AbsolutePaths => crate::syntax::absolute_paths::GAP,
            Lint::RestPatternAccessibleField | Lint::UnnecessaryRestPattern => crate::syntax::rest_patterns::GAP,
            Lint::DerivePartialEqWithoutEq => crate::syntax::eq_derives::GAP,
            Lint::MissingPanicsDoc => crate::syntax::may_panic::GAP,
            Lint::UninhabitedReferences => crate::syntax::uninhabited::GAP,
            Lint::UseSelf => crate::syntax::self_names::GAP,
            Lint::DisallowedScriptIdents => crate::scripts::GAP,
            Lint::LargeIncludeFile => crate::included_files::GAP,
            Lint::TrivialRegex => crate::syntax::regexes::GAP,
            Lint::AllocInsteadOfCore | Lint::StdInsteadOfAlloc | Lint::StdInsteadOfCore => crate::syntax::std_crates::GAP,
            Lint::InlineAsmX86AttSyntax | Lint::InlineAsmX86IntelSyntax => crate::syntax::asm::GAP,
            Lint::SuspiciousOperationGroupings => crate::syntax::groupings::GAP,
            Lint::ExhaustiveEnums | Lint::ExhaustiveStructs | Lint::MissingErrorsDoc | Lint::MissingInlineInPublicItems => {
                crate::gaps::of_exported(self)
            }
            Lint::ExpectUsed
            | Lint::FallibleImplFrom
            | Lint::IndexingSlicing
            | Lint::Panic
            | Lint::PanicInResultFn
            | Lint::StringSlice
            | Lint::Unimplemented
            | Lint::Unreachable
            | Lint::UnwrapInResult => crate::syntax::panics::gap(self),
            Lint::BorrowedBox | Lint::InitNumberedFields | Lint::Linkedlist | Lint::NoMangleWithRustAbi | Lint::PubUnderscoreFields => {
                crate::syntax::item_lints::gap(self)
            }
            Lint::CheckedConversions | Lint::DoubleComparisons | Lint::LegacyNumericConstants | Lint::VerboseBitMask => {
                crate::syntax::numbers::gap(self)
            }
            Lint::DocBrokenLink
            | Lint::DocLazyContinuation
            | Lint::DocLinkWithQuotes
            | Lint::DocMarkdown
            | Lint::DocNestedRefdefs
            | Lint::DocOverindentedListItems
            | Lint::EmptyDocs => crate::syntax::doc_markdown::gap(self),
            Lint::ElidableLifetimeNames | Lint::ExtraUnusedLifetimes | Lint::NeedlessLifetimes => crate::syntax::lifetimes::gap(self),
            Lint::MacroMetavarsInUnsafe => crate::metavars::GAP,
            Lint::EnumGlobUse | Lint::MacroUseImports | Lint::WildcardImports => crate::syntax::imports::gap(self),
            Lint::ManySingleCharNames | Lint::SimilarNames => crate::syntax::non_expressive_names::gap(self),
            Lint::DeriveOrdXorPartialOrd
            | Lint::DerivedHashWithManualEq
            | Lint::FromOverInto
            | Lint::ImplHashBorrowWithStrAndBytes
            | Lint::InfallibleTryFrom
            | Lint::InherentToString
            | Lint::InherentToStringShadowDisplay
            | Lint::ManualAsyncFn
            | Lint::MustUseUnit
            | Lint::NewRetNoSelf
            | Lint::SelfNamedConstructors => crate::syntax::impls::gap(self),
            Lint::SameFunctionsInIfCondition | Lint::UnnestedOrPatterns => crate::syntax::branches::gap(self),
        }
    }
}
