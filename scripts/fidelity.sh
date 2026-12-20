#!/usr/bin/env bash
# Run real clippy on fixtures/violations.rs.txt and compare where it fires with the marks in the
# file (the lines the unit test expects of nagz). Needs cargo, clippy and python3.
#   scripts/fidelity.sh
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/src"
printf '[package]\nname = "fixture"\nversion = "0.0.0"\nedition = "2024"\n[workspace]\n[dependencies]\n' > "$work/Cargo.toml"
# The crates the fixtures use.
cat "$here/fixtures/dependencies.toml" >> "$work/Cargo.toml"
cp "$here/fixtures/violations.rs.txt" "$work/src/lib.rs"
# The pinned toolchain's clippy, as the scoreboard uses: lints change between releases.
cp "$here/rust-toolchain.toml" "$work/"
(cd "$work" && cargo clippy --all-targets --message-format=json --quiet > "$work/out.json" 2> "$work/err.txt") || { cat "$work/err.txt" >&2; exit 1; }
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
    "clippy::box_collection",
    "clippy::builtin_type_shadow",
    "clippy::byte_char_slices",
    "clippy::chars_last_cmp",
    "clippy::chars_next_cmp",
    "clippy::cmp_null",
    "clippy::crate_in_macro_def",
    "clippy::dbg_macro",
    "clippy::default_instead_of_iter_empty",
    "clippy::disallowed_names",
    "clippy::double_parens",
    "clippy::duplicate_mod",
    "clippy::duplicate_underscore_argument",
    "clippy::empty_line_after_doc_comments",
    "clippy::empty_line_after_outer_attr",
    "clippy::enum_variant_names",
    "clippy::explicit_write",
    "clippy::extra_unused_type_parameters",
    "clippy::inconsistent_digit_grouping",
    "clippy::int_plus_one",
    "clippy::items_after_test_module",
    "clippy::just_underscores_and_digits",
    "clippy::let_with_type_underscore",
    "clippy::manual_c_str_literals",
    "clippy::manual_non_exhaustive",
    "clippy::missing_safety_doc",
    "clippy::mistyped_literal_suffixes",
    "clippy::mixed_case_hex_literals",
    "clippy::module_inception",
    "clippy::modulo_one",
    "clippy::multi_assignments",
    "clippy::multiple_bound_locations",
    "clippy::mut_from_ref",
    "clippy::needless_arbitrary_self_type",
    "clippy::needless_bool",
    "clippy::needless_else",
    "clippy::needless_parens_on_range_literals",
    "clippy::needless_pub_self",
    "clippy::needless_range_loop",
    "clippy::needless_return",
    "clippy::nonstandard_macro_braces",
    "clippy::octal_escapes",
    "clippy::option_env_unwrap",
    "clippy::partialeq_ne_impl",
    "clippy::possible_missing_comma",
    "clippy::possible_missing_else",
    "clippy::precedence",
    "clippy::print_literal",
    "clippy::print_with_newline",
    "clippy::println_empty_string",
    "clippy::redundant_at_rest_pattern",
    "clippy::redundant_field_names",
    "clippy::redundant_pattern",
    "clippy::redundant_static_lifetimes",
    "clippy::serde_api_misuse",
    "clippy::single_component_path_imports",
    "clippy::suspicious_arithmetic_impl",
    "clippy::suspicious_assignment_formatting",
    "clippy::suspicious_else_formatting",
    "clippy::suspicious_op_assign_impl",
    "clippy::suspicious_unary_op_formatting",
    "clippy::tabs_in_doc_comments",
    "clippy::to_string_trait_impl",
    "clippy::todo",
    "clippy::too_many_arguments",
    "clippy::toplevel_ref_arg",
    "clippy::type_complexity",
    "clippy::unneeded_wildcard_pattern",
    "clippy::unsafe_removed_from_name",
    "clippy::unusual_byte_groupings",
    "clippy::unwrap_used",
    "clippy::upper_case_acronyms",
    "clippy::useless_concat",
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
