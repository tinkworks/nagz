#!/usr/bin/env bash
# Run real clippy on fixtures/violations.rs.txt and compare where it fires with the marks in the
# file (the lines the unit test expects of nagz). Needs cargo, clippy and python3.
#   scripts/fidelity.sh
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/src"
printf '[package]\nname = "fixture"\nversion = "0.0.0"\nedition = "2024"\n[workspace]\n' > "$work/Cargo.toml"
cp "$here/fixtures/violations.rs.txt" "$work/src/lib.rs"
# The pinned toolchain's clippy, as the scoreboard uses: lints change between releases.
cp "$here/rust-toolchain.toml" "$work/"
(cd "$work" && cargo clippy --message-format=json --quiet > "$work/out.json" 2> "$work/err.txt") || { cat "$work/err.txt" >&2; exit 1; }
python3 -I - "$work/out.json" "$work/src/lib.rs" <<'PY'
import json, sys
found = set()
for line in open(sys.argv[1]):
    m = json.loads(line)
    if m.get("reason") != "compiler-message":
        continue
    c = m["message"].get("code")
    if not c or not (c["code"].startswith("clippy::") or c["code"] == "unsafe_code"):
        continue
    spans = [s for s in m["message"]["spans"] if s["is_primary"]]
    found.add((spans[0]["line_start"], c["code"]))
marks = set()
for i, l in enumerate(open(sys.argv[2]), 1):
    if "//~" in l:
        mark = l.split("//~", 1)[1]
        up = len(mark) - len(mark.lstrip("^"))
        marks.add((i - up, mark[up:].strip()))
wanted = {
    "clippy::almost_complete_range",
    "clippy::approx_constant",
    "clippy::blocks_in_conditions",
    "clippy::borrowed_box",
    "clippy::builtin_type_shadow",
    "clippy::byte_char_slices",
    "clippy::chars_last_cmp",
    "clippy::chars_next_cmp",
    "clippy::checked_conversions",
    "clippy::cmp_null",
    "clippy::collapsible_if",
    "clippy::crate_in_macro_def",
    "clippy::dbg_macro",
    "clippy::default_instead_of_iter_empty",
    "clippy::doc_broken_link",
    "clippy::doc_lazy_continuation",
    "clippy::doc_link_with_quotes",
    "clippy::doc_markdown",
    "clippy::doc_nested_refdefs",
    "clippy::doc_overindented_list_items",
    "clippy::double_comparisons",
    "clippy::double_parens",
    "clippy::duplicate_mod",
    "clippy::elidable_lifetime_names",
    "clippy::empty_docs",
    "clippy::empty_line_after_doc_comments",
    "clippy::empty_line_after_outer_attr",
    "clippy::empty_loop",
    "clippy::enum_glob_use",
    "clippy::explicit_write",
    "clippy::extra_unused_lifetimes",
    "clippy::if_same_then_else",
    "clippy::inconsistent_digit_grouping",
    "clippy::infallible_destructuring_match",
    "clippy::init_numbered_fields",
    "clippy::int_plus_one",
    "clippy::just_underscores_and_digits",
    "clippy::legacy_numeric_constants",
    "clippy::let_with_type_underscore",
    "clippy::linkedlist",
    "clippy::manual_c_str_literals",
    "clippy::manual_noop_waker",
    "clippy::manual_range_patterns",
    "clippy::manual_take",
    "clippy::many_single_char_names",
    "clippy::match_single_binding",
    "clippy::misrefactored_assign_op",
    "clippy::missing_safety_doc",
    "clippy::mistyped_literal_suffixes",
    "clippy::mixed_case_hex_literals",
    "clippy::modulo_one",
    "clippy::multi_assignments",
    "clippy::multiple_bound_locations",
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
    "clippy::needless_return",
    "clippy::no_mangle_with_rust_abi",
    "clippy::nonstandard_macro_braces",
    "clippy::octal_escapes",
    "clippy::option_env_unwrap",
    "clippy::possible_missing_comma",
    "clippy::possible_missing_else",
    "clippy::precedence",
    "clippy::print_literal",
    "clippy::print_with_newline",
    "clippy::println_empty_string",
    "clippy::pub_underscore_fields",
    "clippy::redundant_at_rest_pattern",
    "clippy::redundant_field_names",
    "clippy::redundant_pattern",
    "clippy::redundant_static_lifetimes",
    "clippy::reserve_after_initialization",
    "clippy::same_functions_in_if_condition",
    "clippy::self_assignment",
    "clippy::similar_names",
    "clippy::single_component_path_imports",
    "clippy::single_element_loop",
    "clippy::some_filter",
    "clippy::suspicious_assignment_formatting",
    "clippy::suspicious_else_formatting",
    "clippy::suspicious_unary_op_formatting",
    "clippy::tabs_in_doc_comments",
    "clippy::todo",
    "clippy::too_many_arguments",
    "clippy::type_complexity",
    "clippy::unneeded_wildcard_pattern",
    "clippy::unnested_or_patterns",
    "clippy::unsafe_removed_from_name",
    "clippy::unused_unit",
    "clippy::unusual_byte_groupings",
    "clippy::unwrap_used",
    "clippy::useless_concat",
    "clippy::verbose_bit_mask",
    "clippy::wildcard_imports",
    "clippy::write_literal",
    "clippy::write_with_newline",
    "clippy::writeln_empty_string",
    "clippy::zero_prefixed_literal",
    "clippy::zero_ptr",
    "unsafe_code",
}
found = {f for f in found if f[1] in wanted}
for f in sorted(marks - found): print("marked, clippy silent:", f)
for f in sorted(found - marks): print("clippy fires, unmarked:", f)
print("agree" if found == marks else "DISAGREE", len(found), "findings by clippy,", len(marks), "marks")
sys.exit(0 if found == marks else 1)
PY
