#!/usr/bin/env bash
# Run real clippy on the fixtures in fixtures/*.rs.txt (not levels.rs.txt, and not those below fixtures/) and compare where
# it fires with the marks in the files (the lines the unit test expects of nagz). Each fixture is a module of one crate;
# one with a clippy.toml of its own (`<name>.clippy.toml`) is left to scoreboard.py fixtures. Needs cargo, clippy and python3.
#   scripts/fidelity.sh
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/src"
printf '[package]\nname = "fixture"\nversion = "0.0.0"\nedition = "2024"\n[workspace]\n[dependencies]\n' > "$work/Cargo.toml"
# The crates the fixtures use.
cat "$here/fixtures/dependencies.toml" >> "$work/Cargo.toml"
: > "$work/src/lib.rs"
for f in "$here"/fixtures/*.rs.txt; do
    name=$(basename "$f" .rs.txt)
    [ "$name" = levels ] && continue
    # One with options of its own (`<name>.clippy.toml`) needs a crate of its own: scoreboard.py fixtures runs it.
    [ -f "$here/fixtures/$name.clippy.toml" ] && continue
    cp "$f" "$work/src/$name.rs"
    # `single_component_path_imports` is looked for in a module that isn't `pub`.
    if [ "$name" = violations ]; then
        printf 'mod %s;\npub use %s::*;\n' "$name" "$name" >> "$work/src/lib.rs"
    else
        printf 'pub mod %s;\n' "$name" >> "$work/src/lib.rs"
    fi
done
# The pinned toolchain's clippy, as the scoreboard uses: lints change between releases.
cp "$here/rust-toolchain.toml" "$work/"
(cd "$work" && cargo clippy --all-targets --message-format=json --quiet > "$work/out.json" 2> "$work/err.txt") || { cat "$work/err.txt" >&2; exit 1; }
python3 -I - "$work/out.json" "$work/src" <<'PY'
import json, os, sys
# rustc's own lints that nagz ports.
RUSTC = {
    "dead_code",
    "deprecated",
    "ellipsis_inclusive_range_patterns",
    "non_camel_case_types",
    "non_snake_case",
    "non_upper_case_globals",
    "path_statements",
    "redundant_semicolons",
    "unexpected_cfgs",
    "unsafe_code",
    "unused_attributes",
    "unused_braces",
    "unused_doc_comments",
    "unused_imports",
    "unused_labels",
    "unused_macros",
    "unused_parens",
    "while_true",
}
marks = set()
for name in sorted(os.listdir(sys.argv[2])):
    if name == "lib.rs":
        continue
    for i, l in enumerate(open(os.path.join(sys.argv[2], name)), 1):
        if "//~" in l:
            mark = l.split("//~", 1)[1]
            up = len(mark) - len(mark.lstrip("^"))
            marks.add((name, i - up, mark[up:].strip()))
found = set()
for line in open(sys.argv[1]):
    m = json.loads(line)
    if m.get("reason") != "compiler-message":
        continue
    c = m["message"].get("code")
    if not c or not (c["code"].startswith("clippy::") or c["code"] in RUSTC):
        continue
    spans = [s for s in m["message"]["spans"] if s["is_primary"]]
    found.add((os.path.basename(spans[0]["file_name"]), spans[0]["line_start"], c["code"]))
# What a mark names is compared, and the lints this list names: clippy's other lints in a fixture are not this script's business.
wanted = {m[2] for m in marks} | {
    "clippy::absolute_paths",
    "clippy::allow_attributes",
    "clippy::allow_attributes_without_reason",
    "clippy::almost_complete_range",
    "clippy::approx_constant",
    "clippy::as_conversions",
    "clippy::as_pointer_underscore",
    "clippy::as_underscore",
    "clippy::big_endian_bytes",
    "clippy::blocks_in_conditions",
    "clippy::borrowed_box",
    "clippy::box_collection",
    "clippy::builtin_type_shadow",
    "clippy::byte_char_slices",
    "clippy::cfg_not_test",
    "clippy::chars_last_cmp",
    "clippy::chars_next_cmp",
    "clippy::checked_conversions",
    "clippy::cmp_null",
    "clippy::collapsible_if",
    "clippy::crate_in_macro_def",
    "clippy::create_dir",
    "clippy::dbg_macro",
    "clippy::decimal_bitwise_operands",
    "clippy::decimal_literal_representation",
    "clippy::default_instead_of_iter_empty",
    "clippy::definition_in_module_root",
    "clippy::derive_ord_xor_partial_ord",
    "clippy::derived_hash_with_manual_eq",
    "clippy::disallowed_names",
    "clippy::doc_broken_link",
    "clippy::doc_comment_double_space_linebreaks",
    "clippy::doc_include_without_cfg",
    "clippy::doc_lazy_continuation",
    "clippy::doc_link_code",
    "clippy::doc_link_with_quotes",
    "clippy::doc_markdown",
    "clippy::doc_nested_refdefs",
    "clippy::doc_overindented_list_items",
    "clippy::doc_paragraphs_missing_punctuation",
    "clippy::double_comparisons",
    "clippy::double_parens",
    "clippy::duplicate_mod",
    "clippy::duplicate_underscore_argument",
    "clippy::elidable_lifetime_names",
    "clippy::else_if_without_else",
    "clippy::empty_docs",
    "clippy::empty_drop",
    "clippy::empty_enum_variants_with_brackets",
    "clippy::empty_enums",
    "clippy::empty_line_after_doc_comments",
    "clippy::empty_line_after_outer_attr",
    "clippy::empty_loop",
    "clippy::empty_structs_with_brackets",
    "clippy::enum_glob_use",
    "clippy::enum_variant_names",
    "clippy::error_impl_error",
    "clippy::exhaustive_enums",
    "clippy::exhaustive_structs",
    "clippy::expect_used",
    "clippy::explicit_write",
    "clippy::extra_unused_lifetimes",
    "clippy::extra_unused_type_parameters",
    "clippy::field_scoped_visibility_modifiers",
    "clippy::from_over_into",
    "clippy::host_endian_bytes",
    "clippy::if_same_then_else",
    "clippy::if_then_some_else_none",
    "clippy::ignore_without_reason",
    "clippy::impl_hash_borrow_with_str_and_bytes",
    "clippy::impl_trait_in_params",
    "clippy::inconsistent_digit_grouping",
    "clippy::indexing_slicing",
    "clippy::infallible_destructuring_match",
    "clippy::infallible_try_from",
    "clippy::infinite_loop",
    "clippy::inherent_to_string",
    "clippy::inherent_to_string_shadow_display",
    "clippy::init_numbered_fields",
    "clippy::inline_always",
    "clippy::inline_asm_x86_att_syntax",
    "clippy::inline_asm_x86_intel_syntax",
    "clippy::inline_modules",
    "clippy::inline_trait_bounds",
    "clippy::int_plus_one",
    "clippy::items_after_test_module",
    "clippy::iter_on_empty_collections",
    "clippy::iter_on_single_items",
    "clippy::just_underscores_and_digits",
    "clippy::large_digit_groups",
    "clippy::legacy_numeric_constants",
    "clippy::let_underscore_untyped",
    "clippy::let_with_type_underscore",
    "clippy::linkedlist",
    "clippy::little_endian_bytes",
    "clippy::macro_metavars_in_unsafe",
    "clippy::manual_async_fn",
    "clippy::manual_c_str_literals",
    "clippy::manual_non_exhaustive",
    "clippy::manual_noop_waker",
    "clippy::manual_range_patterns",
    "clippy::manual_take",
    "clippy::many_single_char_names",
    "clippy::map_err_ignore",
    "clippy::map_with_unused_argument_over_ranges",
    "clippy::match_single_binding",
    "clippy::min_ident_chars",
    "clippy::misrefactored_assign_op",
    "clippy::missing_assert_message",
    "clippy::missing_errors_doc",
    "clippy::missing_inline_in_public_items",
    "clippy::missing_safety_doc",
    "clippy::mistyped_literal_suffixes",
    "clippy::mixed_case_hex_literals",
    "clippy::mod_module_files",
    "clippy::module_inception",
    "clippy::modulo_one",
    "clippy::multi_assignments",
    "clippy::multiple_bound_locations",
    "clippy::must_use_unit",
    "clippy::mut_from_ref",
    "clippy::needless_arbitrary_self_type",
    "clippy::needless_bool",
    "clippy::needless_bool_assign",
    "clippy::needless_borrowed_reference",
    "clippy::needless_else",
    "clippy::needless_ifs",
    "clippy::needless_lifetimes",
    "clippy::needless_parens_on_range_literals",
    "clippy::needless_pub_self",
    "clippy::needless_range_loop",
    "clippy::needless_raw_string_hashes",
    "clippy::needless_raw_strings",
    "clippy::needless_return",
    "clippy::new_ret_no_self",
    "clippy::no_mangle_with_rust_abi",
    "clippy::non_ascii_literal",
    "clippy::nonstandard_macro_braces",
    "clippy::octal_escapes",
    "clippy::only_used_in_recursion",
    "clippy::option_env_unwrap",
    "clippy::panic",
    "clippy::panic_in_result_fn",
    "clippy::partial_pub_fields",
    "clippy::partialeq_ne_impl",
    "clippy::pointers_in_nomem_asm_block",
    "clippy::possible_missing_comma",
    "clippy::possible_missing_else",
    "clippy::precedence",
    "clippy::precedence_bits",
    "clippy::print_literal",
    "clippy::print_stderr",
    "clippy::print_stdout",
    "clippy::print_with_newline",
    "clippy::println_empty_string",
    "clippy::pub_underscore_fields",
    "clippy::pub_use",
    "clippy::pub_with_shorthand",
    "clippy::pub_without_shorthand",
    "clippy::question_mark_used",
    "clippy::rc_buffer",
    "clippy::rc_mutex",
    "clippy::redundant_at_rest_pattern",
    "clippy::redundant_field_names",
    "clippy::redundant_pattern",
    "clippy::redundant_static_lifetimes",
    "clippy::redundant_test_prefix",
    "clippy::ref_patterns",
    "clippy::renamed_function_params",
    "clippy::reserve_after_initialization",
    "clippy::same_functions_in_if_condition",
    "clippy::self_assignment",
    "clippy::self_named_constructors",
    "clippy::self_named_module_files",
    "clippy::self_only_used_in_recursion",
    "clippy::semicolon_inside_block",
    "clippy::semicolon_outside_block",
    "clippy::separated_literal_suffix",
    "clippy::serde_api_misuse",
    "clippy::shadow_reuse",
    "clippy::shadow_same",
    "clippy::shadow_unrelated",
    "clippy::should_panic_without_expect",
    "clippy::similar_names",
    "clippy::single_char_lifetime_names",
    "clippy::single_component_path_imports",
    "clippy::single_element_loop",
    "clippy::some_filter",
    "clippy::string_lit_as_bytes",
    "clippy::string_lit_chars_any",
    "clippy::string_slice",
    "clippy::suspicious_arithmetic_impl",
    "clippy::suspicious_assignment_formatting",
    "clippy::suspicious_else_formatting",
    "clippy::suspicious_op_assign_impl",
    "clippy::suspicious_operation_groupings",
    "clippy::suspicious_unary_op_formatting",
    "clippy::suspicious_xor_used_as_pow",
    "clippy::tabs_in_doc_comments",
    "clippy::tests_outside_test_module",
    "clippy::to_string_trait_impl",
    "clippy::todo",
    "clippy::too_long_first_doc_paragraph",
    "clippy::too_many_arguments",
    "clippy::toplevel_ref_arg",
    "clippy::try_err",
    "clippy::type_complexity",
    "clippy::unicode_not_nfc",
    "clippy::unimplemented",
    "clippy::unnecessary_safety_doc",
    "clippy::unnecessary_self_imports",
    "clippy::unneeded_field_pattern",
    "clippy::unneeded_wildcard_pattern",
    "clippy::unnested_or_patterns",
    "clippy::unreachable",
    "clippy::unreadable_literal",
    "clippy::unsafe_removed_from_name",
    "clippy::unseparated_literal_suffix",
    "clippy::unused_result_ok",
    "clippy::unused_rounding",
    "clippy::unused_unit",
    "clippy::unusual_byte_groupings",
    "clippy::unwrap_used",
    "clippy::upper_case_acronyms",
    "clippy::use_debug",
    "clippy::useless_concat",
    "clippy::verbose_bit_mask",
    "clippy::wildcard_imports",
    "clippy::write_literal",
    "clippy::write_with_newline",
    "clippy::writeln_empty_string",
    "clippy::zero_prefixed_literal",
    "clippy::zero_ptr",
} | RUSTC
found = {f for f in found if f[2] in wanted}
for f in sorted(marks - found): print("marked, clippy silent:", f)
for f in sorted(found - marks): print("clippy fires, unmarked:", f)
print("agree" if found == marks else "DISAGREE", len(found), "findings by clippy,", len(marks), "marks")
sys.exit(0 if found == marks else 1)
PY
