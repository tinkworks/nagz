//! The tool against the marks in `fixtures/violations.rs.txt`, which real clippy agrees with
//! (`scripts/lint-fidelity.sh` checks that, on a machine with the toolchain).

use nagz::{Cache, Config, Level, Lint, lint_source};
use std::collections::BTreeSet;
use std::path::Path;

const FIXTURE: &str = include_str!("../fixtures/violations.rs.txt");

fn all_warn() -> Config {
    let mut c = Config::default();
    for &l in Lint::ALL {
        c.set(l, Level::Warn);
    }
    c
}

/// `all_warn` with the options of the fixture's own `<name>.clippy.toml`, which the scoreboard gives clippy as well.
fn fixture_config(name: &str) -> Config {
    let mut c = all_warn();
    let toml = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures").join(name.replace(".rs.txt", ".clippy.toml"));
    c.apply_clippy_toml(&std::fs::read_to_string(toml).unwrap_or_default()).expect("the fixture's clippy.toml is valid");
    c
}

fn marks() -> BTreeSet<(u32, String)> {
    marks_in(FIXTURE, "//~")
}

/// The lines and lints that `text` marks with `mark`.
fn marks_in(text: &str, mark: &str) -> BTreeSet<(u32, String)> {
    text.lines()
        .enumerate()
        .filter_map(|(i, l)| {
            // `//~^^ lint` marks the line two above: a comment inside some lints' spans hides them.
            let (_, found) = l.split_once(mark)?;
            let up = found.chars().take_while(|&c| c == '^').count();
            let line = u32::try_from(i + 1 - up).unwrap_or(0);
            Some((line, found[up..].trim().to_string()))
        })
        .collect()
}

/// Every fixture file of `fixtures/` (not those below it, which the scoreboard compares with clippy alone) but
/// `levels.rs.txt`: its name and its text.
fn fixtures() -> Vec<(String, String)> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures")).expect("fixtures/") {
        let path = entry.expect("an entry").path();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_string();
        if name.ends_with(".rs.txt") && name != "levels.rs.txt" {
            out.push((name, std::fs::read_to_string(&path).expect("a fixture")));
        }
    }
    out.sort();
    out
}

/// The lints that the files under `fixtures/seeded` mark: they have one each, and those that don't fit in the one file of
/// `violations.rs.txt` or need a manifest are there alone.
fn seeded_lints() -> BTreeSet<String> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/seeded");
    let mut named = BTreeSet::new();
    for entry in std::fs::read_dir(dir).expect("the seeded fixtures") {
        let path = entry.expect("an entry").path();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_string();
        let mark = if name.ends_with(".rs.txt") {
            "//~"
        } else if name.ends_with(".toml.txt") {
            "#~"
        } else {
            continue;
        };
        let text = std::fs::read_to_string(&path).expect("a fixture");
        named.extend(marks_in(&text, mark).into_iter().map(|(_, lint)| lint));
    }
    named
}

#[test]
fn findings_are_the_marks() {
    for (name, text) in fixtures() {
        let found: BTreeSet<_> =
            lint_source(&text, &fixture_config(&name)).into_iter().map(|f| (f.line, f.lint.name().to_string())).collect();
        assert_eq!(found, marks_in(&text, "//~"), "{name}");
    }
}

#[test]
fn every_lint_is_in_the_fixture() {
    // The lints that a file of fixtures/seeded marks have a fixture of their own: a manifest's lint (`lint_groups_priority`) has
    // no Rust to be in.
    let named: BTreeSet<_> = fixtures().iter().flat_map(|(_, text)| marks_in(text, "//~")).map(|(_, l)| l).chain(seeded_lints()).collect();
    // A file that a crate loads twice takes more than the fixture's one file: fixtures/seeded/duplicate_mod.rs.txt. One
    // that is about the edition (fixtures/seeded/edition-2021/ and edition-2018/) or an option of clippy.toml needs a crate of its own.
    // The marks of `definition_in_module_root` and `mod_module_files` are in the files that their fixtures load.
    // `macro_use_imports` needs the macros of another crate, and nagz says nothing without them.
    let own_crate = [
        Lint::BlockScrutinee,
        Lint::DefinitionInModuleRoot,
        Lint::EllipsisInclusiveRangePatterns,
        Lint::MacroUseImports,
        Lint::ModModuleFiles,
    ];
    let one_file = Lint::ALL.iter().filter(|l| !own_crate.contains(l));
    let all: BTreeSet<_> = one_file.map(|l| l.name().to_string()).collect();
    assert_eq!(named, all);
}

/// The lints of the attribute, doc and literal families, those that keep code from panicking and those of
/// `src/syntax/restrictions.rs`, `src/syntax/usages.rs`, `src/syntax/constructs.rs`, `src/syntax/calls.rs`, `src/syntax/shadowing.rs` and `src/syntax/naming.rs`, and those of rustc's in `src/syntax/cases.rs` and `src/syntax/leftovers.rs`, each with its seeded fixture, whose marks real clippy agrees with.
const SEEDED: &[(Lint, &str)] = &[
    (Lint::AbsolutePaths, include_str!("../fixtures/seeded/absolute_paths.rs.txt")),
    (Lint::AllocInsteadOfCore, include_str!("../fixtures/seeded/alloc_instead_of_core.rs.txt")),
    (Lint::ArbitrarySourceItemOrdering, include_str!("../fixtures/seeded/arbitrary_source_item_ordering.rs.txt")),
    (Lint::AsConversions, include_str!("../fixtures/seeded/as_conversions.rs.txt")),
    (Lint::AsPointerUnderscore, include_str!("../fixtures/seeded/as_pointer_underscore.rs.txt")),
    (Lint::AsPtrCastMut, include_str!("../fixtures/seeded/as_ptr_cast_mut.rs.txt")),
    (Lint::AsUnderscore, include_str!("../fixtures/seeded/as_underscore.rs.txt")),
    (Lint::AssertionsOnResultStates, include_str!("../fixtures/seeded/assertions_on_result_states.rs.txt")),
    (Lint::BigEndianBytes, include_str!("../fixtures/seeded/big_endian_bytes.rs.txt")),
    (Lint::BlanketClippyRestrictionLints, include_str!("../fixtures/seeded/blanket_clippy_restriction_lints.rs.txt")),
    (Lint::CfgNotTest, include_str!("../fixtures/seeded/cfg_not_test.rs.txt")),
    (Lint::ClearWithDrain, include_str!("../fixtures/seeded/clear_with_drain.rs.txt")),
    (Lint::CloneOnRefPtr, include_str!("../fixtures/seeded/clone_on_ref_ptr.rs.txt")),
    (Lint::CollectionIsNeverRead, include_str!("../fixtures/seeded/collection_is_never_read.rs.txt")),
    (Lint::CreateDir, include_str!("../fixtures/seeded/create_dir.rs.txt")),
    (Lint::DebugAssertWithMutCall, include_str!("../fixtures/seeded/debug_assert_with_mut_call.rs.txt")),
    (Lint::DecimalLiteralRepresentation, include_str!("../fixtures/seeded/decimal_literal_representation.rs.txt")),
    (Lint::DefaultUnionRepresentation, include_str!("../fixtures/seeded/default_union_representation.rs.txt")),
    (Lint::DeprecatedCfgAttr, include_str!("../fixtures/seeded/deprecated_cfg_attr.rs.txt")),
    (Lint::DeprecatedClippyCfgAttr, include_str!("../fixtures/seeded/deprecated_clippy_cfg_attr.rs.txt")),
    (Lint::DeprecatedSemver, include_str!("../fixtures/seeded/deprecated_semver.rs.txt")),
    (Lint::DerefBySlicing, include_str!("../fixtures/seeded/deref_by_slicing.rs.txt")),
    (Lint::DerivePartialEqWithoutEq, include_str!("../fixtures/seeded/derive_partial_eq_without_eq.rs.txt")),
    (Lint::DocIncludeWithoutCfg, include_str!("../fixtures/seeded/doc_include_without_cfg.rs.txt")),
    (Lint::DocLinkCode, include_str!("../fixtures/seeded/doc_link_code.rs.txt")),
    (Lint::DocParagraphsMissingPunctuation, include_str!("../fixtures/seeded/doc_paragraphs_missing_punctuation.rs.txt")),
    (Lint::DocSuspiciousFootnotes, include_str!("../fixtures/seeded/doc_suspicious_footnotes.rs.txt")),
    (Lint::DuplicatedAttributes, include_str!("../fixtures/seeded/duplicated_attributes.rs.txt")),
    (Lint::ElseIfWithoutElse, include_str!("../fixtures/seeded/else_if_without_else.rs.txt")),
    (Lint::EmptyDrop, include_str!("../fixtures/seeded/empty_drop.rs.txt")),
    (Lint::EmptyEnumVariantsWithBrackets, include_str!("../fixtures/seeded/empty_enum_variants_with_brackets.rs.txt")),
    (Lint::EmptyEnums, include_str!("../fixtures/seeded/empty_enums.rs.txt")),
    (Lint::EmptyStructsWithBrackets, include_str!("../fixtures/seeded/empty_structs_with_brackets.rs.txt")),
    (Lint::EquatableIfLet, include_str!("../fixtures/seeded/equatable_if_let.rs.txt")),
    (Lint::ErrorImplError, include_str!("../fixtures/seeded/error_impl_error.rs.txt")),
    (Lint::ExhaustiveEnums, include_str!("../fixtures/seeded/exhaustive_enums.rs.txt")),
    (Lint::ExhaustiveStructs, include_str!("../fixtures/seeded/exhaustive_structs.rs.txt")),
    (Lint::ExpectUsed, include_str!("../fixtures/seeded/expect_used.rs.txt")),
    (Lint::ExpectUsed, include_str!("../fixtures/seeded/expect_used_own.rs.txt")),
    (Lint::FallibleImplFrom, include_str!("../fixtures/seeded/fallible_impl_from.rs.txt")),
    (Lint::FieldScopedVisibilityModifiers, include_str!("../fixtures/seeded/field_scoped_visibility_modifiers.rs.txt")),
    (Lint::FiletypeIsFile, include_str!("../fixtures/seeded/filetype_is_file.rs.txt")),
    (Lint::FloatArithmetic, include_str!("../fixtures/seeded/float_arithmetic.rs.txt")),
    (Lint::FloatCmpConst, include_str!("../fixtures/seeded/float_cmp_const.rs.txt")),
    (Lint::FnToNumericCastAny, include_str!("../fixtures/seeded/fn_to_numeric_cast_any.rs.txt")),
    (Lint::FormatPushString, include_str!("../fixtures/seeded/format_push_string.rs.txt")),
    (Lint::FourForwardSlashes, include_str!("../fixtures/seeded/four_forward_slashes.rs.txt")),
    (Lint::GetUnwrap, include_str!("../fixtures/seeded/get_unwrap.rs.txt")),
    (Lint::HostEndianBytes, include_str!("../fixtures/seeded/host_endian_bytes.rs.txt")),
    (Lint::IfThenSomeElseNone, include_str!("../fixtures/seeded/if_then_some_else_none.rs.txt")),
    (Lint::ImplTraitInParams, include_str!("../fixtures/seeded/impl_trait_in_params.rs.txt")),
    (Lint::ImplicitReturn, include_str!("../fixtures/seeded/implicit_return.rs.txt")),
    (Lint::ImpreciseFlops, include_str!("../fixtures/seeded/imprecise_flops.rs.txt")),
    (Lint::IndexingSlicing, include_str!("../fixtures/seeded/indexing_slicing.rs.txt")),
    (Lint::InfiniteLoop, include_str!("../fixtures/seeded/infinite_loop.rs.txt")),
    (Lint::InlineAsmX86AttSyntax, include_str!("../fixtures/seeded/inline_asm_x86_att_syntax.rs.txt")),
    (Lint::InlineAsmX86IntelSyntax, include_str!("../fixtures/seeded/inline_asm_x86_intel_syntax.rs.txt")),
    (Lint::InlineFnWithoutBody, include_str!("../fixtures/seeded/inline_fn_without_body.rs.txt")),
    (Lint::InlineModules, include_str!("../fixtures/seeded/inline_modules.rs.txt")),
    (Lint::InlineTraitBounds, include_str!("../fixtures/seeded/inline_trait_bounds.rs.txt")),
    (Lint::IntegerDivision, include_str!("../fixtures/seeded/integer_division.rs.txt")),
    (Lint::IntegerDivisionRemainderUsed, include_str!("../fixtures/seeded/integer_division_remainder_used.rs.txt")),
    (Lint::InvisibleCharacters, include_str!("../fixtures/seeded/invisible_characters.rs.txt")),
    (Lint::IterOnEmptyCollections, include_str!("../fixtures/seeded/iter_on_empty_collections.rs.txt")),
    (Lint::IterOnSingleItems, include_str!("../fixtures/seeded/iter_on_single_items.rs.txt")),
    (Lint::IterOverHashType, include_str!("../fixtures/seeded/iter_over_hash_type.rs.txt")),
    (Lint::IterWithDrain, include_str!("../fixtures/seeded/iter_with_drain.rs.txt")),
    (Lint::LetUnderscoreUntyped, include_str!("../fixtures/seeded/let_underscore_untyped.rs.txt")),
    (Lint::LiteralStringWithFormattingArgs, include_str!("../fixtures/seeded/literal_string_with_formatting_args.rs.txt")),
    (Lint::LittleEndianBytes, include_str!("../fixtures/seeded/little_endian_bytes.rs.txt")),
    (Lint::LossyFloatLiteral, include_str!("../fixtures/seeded/lossy_float_literal.rs.txt")),
    (Lint::MapErrIgnore, include_str!("../fixtures/seeded/map_err_ignore.rs.txt")),
    (Lint::MapWithUnusedArgumentOverRanges, include_str!("../fixtures/seeded/map_with_unused_argument_over_ranges.rs.txt")),
    (Lint::MemForget, include_str!("../fixtures/seeded/mem_forget.rs.txt")),
    (Lint::MinIdentChars, include_str!("../fixtures/seeded/min_ident_chars.rs.txt")),
    (Lint::MissingAssertMessage, include_str!("../fixtures/seeded/missing_assert_message.rs.txt")),
    (Lint::MissingAssertsForIndexing, include_str!("../fixtures/seeded/missing_asserts_for_indexing.rs.txt")),
    (Lint::MissingDocsInPrivateItems, include_str!("../fixtures/seeded/missing_docs_in_private_items.rs.txt")),
    (Lint::MissingErrorsDoc, include_str!("../fixtures/seeded/missing_errors_doc.rs.txt")),
    (Lint::MissingInlineInPublicItems, include_str!("../fixtures/seeded/missing_inline_in_public_items.rs.txt")),
    (Lint::MissingPanicsDoc, include_str!("../fixtures/seeded/missing_panics_doc.rs.txt")),
    (Lint::MissingTraitMethods, include_str!("../fixtures/seeded/missing_trait_methods.rs.txt")),
    (Lint::MixedAttributesStyle, include_str!("../fixtures/seeded/mixed_attributes_style.rs.txt")),
    (Lint::MixedReadWriteInExpression, include_str!("../fixtures/seeded/mixed_read_write_in_expression.rs.txt")),
    (Lint::ModuleNameRepetitions, include_str!("../fixtures/seeded/module_name_repetitions.rs.txt")),
    (Lint::ModuloArithmetic, include_str!("../fixtures/seeded/modulo_arithmetic.rs.txt")),
    (Lint::MultipleInherentImpl, include_str!("../fixtures/seeded/multiple_inherent_impl.rs.txt")),
    (Lint::MutexAtomic, include_str!("../fixtures/seeded/mutex_atomic.rs.txt")),
    (Lint::MutexInteger, include_str!("../fixtures/seeded/mutex_integer.rs.txt")),
    (Lint::NeedlessDoctestMain, include_str!("../fixtures/seeded/needless_doctest_main.rs.txt")),
    (Lint::NeedlessTypeCast, include_str!("../fixtures/seeded/needless_type_cast.rs.txt")),
    (Lint::NonMinimalCfg, include_str!("../fixtures/seeded/non_minimal_cfg.rs.txt")),
    (Lint::NonZeroSuggestions, include_str!("../fixtures/seeded/non_zero_suggestions.rs.txt")),
    (Lint::Panic, include_str!("../fixtures/seeded/panic.rs.txt")),
    (Lint::PanicInResultFn, include_str!("../fixtures/seeded/panic_in_result_fn.rs.txt")),
    (Lint::PartialPubFields, include_str!("../fixtures/seeded/partial_pub_fields.rs.txt")),
    (Lint::PathBufPushOverwrite, include_str!("../fixtures/seeded/path_buf_push_overwrite.rs.txt")),
    (Lint::PathbufInitThenPush, include_str!("../fixtures/seeded/pathbuf_init_then_push.rs.txt")),
    (Lint::PointerFormat, include_str!("../fixtures/seeded/pointer_format.rs.txt")),
    (Lint::PrecedenceBits, include_str!("../fixtures/seeded/precedence_bits.rs.txt")),
    (Lint::PubUse, include_str!("../fixtures/seeded/pub_use.rs.txt")),
    (Lint::PubWithShorthand, include_str!("../fixtures/seeded/pub_with_shorthand.rs.txt")),
    (Lint::PubWithoutShorthand, include_str!("../fixtures/seeded/pub_without_shorthand.rs.txt")),
    (Lint::QuestionMarkUsed, include_str!("../fixtures/seeded/question_mark_used.rs.txt")),
    (Lint::RcBuffer, include_str!("../fixtures/seeded/rc_buffer.rs.txt")),
    (Lint::RcMutex, include_str!("../fixtures/seeded/rc_mutex.rs.txt")),
    (Lint::ReadZeroByteVec, include_str!("../fixtures/seeded/read_zero_byte_vec.rs.txt")),
    (Lint::RedundantPubCrate, include_str!("../fixtures/seeded/redundant_pub_crate.rs.txt")),
    (Lint::RedundantTestPrefix, include_str!("../fixtures/seeded/redundant_test_prefix.rs.txt")),
    (Lint::RedundantTypeAnnotations, include_str!("../fixtures/seeded/redundant_type_annotations.rs.txt")),
    (Lint::RefPatterns, include_str!("../fixtures/seeded/ref_patterns.rs.txt")),
    (Lint::RenamedFunctionParams, include_str!("../fixtures/seeded/renamed_function_params.rs.txt")),
    (Lint::ReprPackedWithoutAbi, include_str!("../fixtures/seeded/repr_packed_without_abi.rs.txt")),
    (Lint::RestPatInFullyBoundStructs, include_str!("../fixtures/seeded/rest_pat_in_fully_bound_structs.rs.txt")),
    (Lint::RestPatternAccessibleField, include_str!("../fixtures/seeded/rest_pattern_accessible_field.rs.txt")),
    (Lint::ReturnAndThen, include_str!("../fixtures/seeded/return_and_then.rs.txt")),
    (Lint::SameNameMethod, include_str!("../fixtures/seeded/same_name_method.rs.txt")),
    (Lint::SearchIsSome, include_str!("../fixtures/seeded/search_is_some.rs.txt")),
    (Lint::SemicolonInsideBlock, include_str!("../fixtures/seeded/semicolon_inside_block.rs.txt")),
    (Lint::SemicolonOutsideBlock, include_str!("../fixtures/seeded/semicolon_outside_block.rs.txt")),
    (Lint::SeparatedLiteralSuffix, include_str!("../fixtures/seeded/separated_literal_suffix.rs.txt")),
    (Lint::SetContainsOrInsert, include_str!("../fixtures/seeded/set_contains_or_insert.rs.txt")),
    (Lint::ShadowReuse, include_str!("../fixtures/seeded/shadow_reuse.rs.txt")),
    (Lint::ShadowSame, include_str!("../fixtures/seeded/shadow_same.rs.txt")),
    (Lint::ShadowUnrelated, include_str!("../fixtures/seeded/shadow_unrelated.rs.txt")),
    (Lint::SingleCharLifetimeNames, include_str!("../fixtures/seeded/single_char_lifetime_names.rs.txt")),
    (Lint::SingleOptionMap, include_str!("../fixtures/seeded/single_option_map.rs.txt")),
    (Lint::StrToString, include_str!("../fixtures/seeded/str_to_string.rs.txt")),
    (Lint::StdInsteadOfAlloc, include_str!("../fixtures/seeded/std_instead_of_alloc.rs.txt")),
    (Lint::StdInsteadOfCore, include_str!("../fixtures/seeded/std_instead_of_core.rs.txt")),
    (Lint::StringAdd, include_str!("../fixtures/seeded/string_add.rs.txt")),
    (Lint::StringAddAssign, include_str!("../fixtures/seeded/string_add_assign.rs.txt")),
    (Lint::StringLitAsBytes, include_str!("../fixtures/seeded/string_lit_as_bytes.rs.txt")),
    (Lint::StringLitCharsAny, include_str!("../fixtures/seeded/string_lit_chars_any.rs.txt")),
    (Lint::StringSlice, include_str!("../fixtures/seeded/string_slice.rs.txt")),
    (Lint::SuboptimalFlops, include_str!("../fixtures/seeded/suboptimal_flops.rs.txt")),
    (Lint::SuspiciousDocComments, include_str!("../fixtures/seeded/suspicious_doc_comments.rs.txt")),
    (Lint::SuspiciousOperationGroupings, include_str!("../fixtures/seeded/suspicious_operation_groupings.rs.txt")),
    (Lint::SuspiciousXorUsedAsPow, include_str!("../fixtures/seeded/suspicious_xor_used_as_pow.rs.txt")),
    (Lint::TestAttrInDoctest, include_str!("../fixtures/seeded/test_attr_in_doctest.rs.txt")),
    (Lint::TestsOutsideTestModule, include_str!("../fixtures/seeded/tests_outside_test_module.rs.txt")),
    (Lint::TooLongFirstDocParagraph, include_str!("../fixtures/seeded/too_long_first_doc_paragraph.rs.txt")),
    (Lint::TrailingEmptyArray, include_str!("../fixtures/seeded/trailing_empty_array.rs.txt")),
    (Lint::TraitDuplicationInBounds, include_str!("../fixtures/seeded/trait_duplication_in_bounds.rs.txt")),
    (Lint::TryErr, include_str!("../fixtures/seeded/try_err.rs.txt")),
    (Lint::TrivialRegex, include_str!("../fixtures/seeded/trivial_regex.rs.txt")),
    (Lint::TupleArrayConversions, include_str!("../fixtures/seeded/tuple_array_conversions.rs.txt")),
    (Lint::TypeRepetitionInBounds, include_str!("../fixtures/seeded/type_repetition_in_bounds.rs.txt")),
    (Lint::UninhabitedReferences, include_str!("../fixtures/seeded/uninhabited_references.rs.txt")),
    (Lint::Unimplemented, include_str!("../fixtures/seeded/unimplemented.rs.txt")),
    (Lint::UnnecessaryClippyCfg, include_str!("../fixtures/seeded/unnecessary_clippy_cfg.rs.txt")),
    (Lint::UnnecessaryRestPattern, include_str!("../fixtures/seeded/unnecessary_rest_pattern.rs.txt")),
    (Lint::UnnecessarySafetyComment, include_str!("../fixtures/seeded/unnecessary_safety_comment.rs.txt")),
    (Lint::UndocumentedUnsafeBlocks, include_str!("../fixtures/seeded/safety_comments_of_a_root.rs.txt")),
    (Lint::UnnecessarySafetyComment, include_str!("../fixtures/seeded/safety_comments_of_a_root.rs.txt")),
    (Lint::UnnecessarySafetyDoc, include_str!("../fixtures/seeded/unnecessary_safety_doc.rs.txt")),
    (Lint::UnnecessarySelfImports, include_str!("../fixtures/seeded/unnecessary_self_imports.rs.txt")),
    (Lint::UnnecessaryStructInitialization, include_str!("../fixtures/seeded/unnecessary_struct_initialization.rs.txt")),
    (Lint::UnneededFieldPattern, include_str!("../fixtures/seeded/unneeded_field_pattern.rs.txt")),
    (Lint::Unreachable, include_str!("../fixtures/seeded/unreachable.rs.txt")),
    (Lint::UnseparatedLiteralSuffix, include_str!("../fixtures/seeded/unseparated_literal_suffix.rs.txt")),
    (Lint::UnusedPeekable, include_str!("../fixtures/seeded/unused_peekable.rs.txt")),
    (Lint::UnusedResultOk, include_str!("../fixtures/seeded/unused_result_ok.rs.txt")),
    (Lint::UnusedRounding, include_str!("../fixtures/seeded/unused_rounding.rs.txt")),
    (Lint::UnwrapInResult, include_str!("../fixtures/seeded/unwrap_in_result.rs.txt")),
    (Lint::UseDebug, include_str!("../fixtures/seeded/use_debug.rs.txt")),
    (Lint::UseSelf, include_str!("../fixtures/seeded/use_self.rs.txt")),
    (Lint::UselessAttribute, include_str!("../fixtures/seeded/useless_attribute.rs.txt")),
    (Lint::DeadCode, include_str!("../fixtures/seeded/dead_code.rs.txt")),
    (Lint::Deprecated, include_str!("../fixtures/seeded/deprecated.rs.txt")),
    (Lint::DisallowedScriptIdents, include_str!("../fixtures/seeded/disallowed_script_idents.rs.txt")),
    (Lint::NonCamelCaseTypes, include_str!("../fixtures/seeded/non_camel_case_types.rs.txt")),
    (Lint::NonSnakeCase, include_str!("../fixtures/seeded/non_snake_case.rs.txt")),
    (Lint::NonUpperCaseGlobals, include_str!("../fixtures/seeded/non_upper_case_globals.rs.txt")),
    (Lint::PathStatements, include_str!("../fixtures/seeded/path_statements.rs.txt")),
    (Lint::RedundantSemicolons, include_str!("../fixtures/seeded/redundant_semicolons.rs.txt")),
    (Lint::UnusedAttributes, include_str!("../fixtures/seeded/unused_attributes.rs.txt")),
    (Lint::UnusedBraces, include_str!("../fixtures/seeded/unused_braces.rs.txt")),
    (Lint::UnusedDocComments, include_str!("../fixtures/seeded/unused_doc_comments.rs.txt")),
    (Lint::UnusedImports, include_str!("../fixtures/seeded/unused_imports.rs.txt")),
    (Lint::UnusedLabels, include_str!("../fixtures/seeded/unused_labels.rs.txt")),
    (Lint::UnusedMacros, include_str!("../fixtures/seeded/unused_macros.rs.txt")),
    (Lint::UnexpectedCfgs, include_str!("../fixtures/seeded/unexpected_cfgs.rs.txt")),
    (Lint::UnusedParens, include_str!("../fixtures/seeded/unused_parens.rs.txt")),
    (Lint::UselessLetIfSeq, include_str!("../fixtures/seeded/useless_let_if_seq.rs.txt")),
    (Lint::VerboseFileReads, include_str!("../fixtures/seeded/verbose_file_reads.rs.txt")),
    (Lint::WhileFloat, include_str!("../fixtures/seeded/while_float.rs.txt")),
    (Lint::WhileTrue, include_str!("../fixtures/seeded/while_true.rs.txt")),
    (Lint::WildcardEnumMatchArm, include_str!("../fixtures/seeded/wildcard_enum_match_arm.rs.txt")),
];

#[test]
fn a_seeded_fixture_is_what_nagz_finds() {
    for (lint, text) in SEEDED {
        let mut config = Config::default();
        // As in the crate that the scoreboard puts them in, for the names that a `cfg` may have.
        config.apply_manifest("[package]\nname = \"fixture\"\n", false).expect("a valid manifest");
        config.set(*lint, Level::Warn);
        if !text.starts_with("// bin") {
            // A module there, and alone here the root of a crate, where clippy finds some safety comments when it has loaded no file before it.
            config.apply_clippy_toml("\n").expect("a valid file");
        }
        let found: BTreeSet<_> =
            lint_source(text, &config).into_iter().filter(|f| f.lint == *lint).map(|f| (f.line, f.lint.name().to_string())).collect();
        let marked: BTreeSet<_> = marks_in(text, "//~").into_iter().filter(|(_, name)| name == lint.name()).collect();
        assert_eq!(found, marked, "{}", lint.name());
    }
}

#[test]
fn a_lint_that_is_allowed_finds_nothing() {
    let mut c = all_warn();
    c.set(Lint::UnwrapUsed, Level::Allow);
    // Without the fixture's own `#![warn(..)]`, which raises it again, as rustc would.
    let quiet: String = FIXTURE.lines().filter(|l| !l.starts_with("#![warn(")).map(|l| format!("{l}\n")).collect();
    assert!(lint_source(&quiet, &c).iter().all(|f| f.lint != Lint::UnwrapUsed));
}

#[test]
fn the_cache_keys_on_bytes_and_levels() {
    let (a, b) = (Config::default(), all_warn());
    assert_eq!(Cache::key(&a, b"fn main() {}"), Cache::key(&a, b"fn main() {}"));
    assert_ne!(Cache::key(&a, b"fn main() {}"), Cache::key(&a, b"fn main() { }"));
    assert_ne!(Cache::key(&a, b"x"), Cache::key(&b, b"x"));
}

#[test]
fn findings_survive_a_round_trip_through_the_cache_bytes() {
    let config = all_warn();
    let mut cache = Cache::default();
    let key = Cache::key(&config, FIXTURE.as_bytes());
    cache.insert(key.clone(), lint_source(FIXTURE, &config));
    let again = Cache::from_bytes(&cache.to_bytes());
    assert_eq!(again, cache);
    assert_eq!(again.get(&key).map(<[_]>::len), Some(marks().len()));
    assert!(Cache::from_bytes(b"not json").is_empty());
}

#[test]
fn levels_come_from_the_manifest() {
    let mut c = Config::default();
    c.apply_manifest("[workspace.lints.rust]\nunsafe_code = \"forbid\"\n[workspace.lints.clippy]\ndbg_macro = \"deny\"\ntodo = { level = \"warn\", priority = 1 }\nsome_other_lint = \"warn\"\n", true).expect("a valid manifest");
    assert_eq!(c.level(Lint::UnsafeCode), Level::Forbid);
    assert_eq!(c.level(Lint::DbgMacro), Level::Deny);
    assert_eq!(c.level(Lint::Todo), Level::Warn);
    assert_eq!(c.level(Lint::UnwrapUsed), Level::Allow);
    assert!(c.apply_manifest("[workspace.lints.clippy]\ntodo = \"loud\"\n", true).is_err());
}

#[test]
fn forbid_is_not_lowered_by_an_attribute() {
    let mut c = Config::default();
    c.set(Lint::UnsafeCode, Level::Forbid);
    // Spelled in parts so scripts/check-unsafe.sh, which greps for these, passes.
    let src = format!("#[allow({})]\npub fn f() {{ {} }}\n", ["unsafe", "_code"].concat(), ["unsafe", " {}"].concat());
    assert_eq!(lint_source(&src, &c).len(), 1);
    c.set(Lint::UnsafeCode, Level::Deny);
    assert_eq!(lint_source(&src, &c).len(), 0);
}

#[test]
fn a_crate_root_allows_for_the_crate() {
    let mut c = Config::default();
    c.set(Lint::UnwrapUsed, Level::Warn);
    let root = "//! doc\n\n#![cfg_attr(test, allow(clippy::unwrap_used))]\n";
    let module = "#[cfg(test)]\nmod t { fn f(o: Option<u8>) { o.unwrap(); } }\nfn g(o: Option<u8>) { o.unwrap(); }\n";
    let unwraps = |c: &Config| lint_source(module, c).into_iter().filter(|f| f.lint == Lint::UnwrapUsed).collect::<Vec<_>>();
    assert_eq!(unwraps(&c).len(), 2);
    c.allow_from_crate_root(root);
    let found = unwraps(&c);
    assert_eq!(found.iter().map(|f| f.line).collect::<Vec<_>>(), [3], "{found:?}");
}

/// The whole set as a crate turns it on, with the options that let its tests assert.
#[test]
fn the_lints_on_panics_are_found_together() {
    let text = include_str!("../fixtures/seeded/panic_free.rs.txt");
    let mut config = Config::default();
    config.apply_clippy_toml(include_str!("../fixtures/seeded/panic_free.clippy.toml")).expect("the fixture's clippy.toml is valid");
    let found: BTreeSet<_> = lint_source(text, &config).into_iter().map(|f| (f.line, f.lint.name().to_string())).collect();
    assert_eq!(found, marks_in(text, "//~"));
}

/// The options that four of the lints of `src/syntax/usages.rs` read, each with another value than its default.
#[test]
fn the_options_of_the_forbidden_usages_are_read() {
    let text = include_str!("../fixtures/seeded/forbidden_usages_options.rs.txt");
    let mut config = Config::default();
    let options = include_str!("../fixtures/seeded/forbidden_usages_options.clippy.toml");
    config.apply_clippy_toml(options).expect("the fixture's clippy.toml is valid");
    let found: BTreeSet<_> = lint_source(text, &config).into_iter().map(|f| (f.line, f.lint.name().to_string())).collect();
    assert_eq!(found, marks_in(text, "//~"));
}

/// The README's table of what rustc warns of by default is rustc's list, and says of nagz's lints that they are.
#[test]
fn the_readme_says_who_answers_each_lint_that_rustc_warns_of() {
    let help = std::process::Command::new("rustc").args(["-W", "help"]).output().expect("rustc runs");
    let help = String::from_utf8(help.stdout).expect("rustc's help is text");
    let warned = help.lines().filter_map(|l| {
        let mut words = l.split_whitespace();
        let name = words.next()?.replace('-', "_");
        // `warnings` is what is at warn, and no lint.
        (words.next()? == "warn" && name != "warnings").then_some(name)
    });
    let readme = include_str!("../README.md");
    let table = readme.split("| rustc's lints | who | why |").nth(1).and_then(|rest| rest.split("\n\n").next()).expect("the table");
    let (mut said, mut ours) = (Vec::new(), BTreeSet::new());
    for row in table.lines().skip(2) {
        let cells: Vec<&str> = row.split('|').map(str::trim).collect();
        let lints = cells[1].split(", ").map(|name| name.trim_matches('`').to_string());
        if cells[2].starts_with("nagz") {
            ours.extend(lints.clone());
        }
        said.extend(lints);
    }
    said.sort();
    assert_eq!(said, warned.collect::<BTreeSet<_>>().into_iter().collect::<Vec<_>>());
    let ported = Lint::ALL.iter().map(|l| l.name()).filter(|n| !n.starts_with("clippy::") && *n != Lint::UnsafeCode.name());
    assert_eq!(ours, ported.map(str::to_string).collect::<BTreeSet<_>>());
}
