//! The names that clippy renamed lints to, as rustc reads them in an attribute, `[lints]` and `-W`/`-A`/`-D`/`-F`: the old
//! name sets the level of the new lint (clippy's `RENAMED`, clippy 1.100.1, `clippy_lints/src/deprecated_lints.rs`, and only
//! the names that go to a lint of clippy's). Clippy warns of the old name too (`renamed_and_removed_lints`): nagz doesn't yet.

/// Old name without `clippy::` and new name with it, by old name.
const RENAMED: &[(&str, &str)] = &[
    ("almost_complete_letter_range", "clippy::almost_complete_range"),
    ("blacklisted_name", "clippy::disallowed_names"),
    ("block_in_if_condition_expr", "clippy::blocks_in_conditions"),
    ("block_in_if_condition_stmt", "clippy::blocks_in_conditions"),
    ("blocks_in_if_conditions", "clippy::blocks_in_conditions"),
    ("box_vec", "clippy::box_collection"),
    ("const_static_lifetime", "clippy::redundant_static_lifetimes"),
    ("cyclomatic_complexity", "clippy::cognitive_complexity"),
    ("derive_hash_xor_eq", "clippy::derived_hash_with_manual_eq"),
    ("disallowed_method", "clippy::disallowed_methods"),
    ("disallowed_type", "clippy::disallowed_types"),
    ("empty_enum", "clippy::empty_enums"),
    ("eval_order_dependence", "clippy::mixed_read_write_in_expression"),
    ("filter_map", "clippy::manual_filter_map"),
    ("find_map", "clippy::manual_find_map"),
    ("identity_conversion", "clippy::useless_conversion"),
    ("if_let_redundant_pattern_matching", "clippy::redundant_pattern_matching"),
    ("if_let_some_result", "clippy::match_result_ok"),
    ("incorrect_clone_impl_on_copy_type", "clippy::non_canonical_clone_impl"),
    ("incorrect_partial_ord_impl_on_ord_type", "clippy::non_canonical_partial_ord_impl"),
    ("integer_arithmetic", "clippy::arithmetic_side_effects"),
    ("logic_bug", "clippy::overly_complex_bool_expr"),
    ("needless_if", "clippy::needless_ifs"),
    ("new_without_default_derive", "clippy::new_without_default"),
    ("option_and_then_some", "clippy::bind_instead_of_map"),
    ("option_expect_used", "clippy::expect_used"),
    ("option_map_unwrap_or", "clippy::map_unwrap_or"),
    ("option_map_unwrap_or_else", "clippy::map_unwrap_or"),
    ("option_unwrap_used", "clippy::unwrap_used"),
    ("overflow_check_conditional", "clippy::panicking_overflow_checks"),
    ("ref_in_deref", "clippy::needless_borrow"),
    ("result_expect_used", "clippy::expect_used"),
    ("result_map_unwrap_or_else", "clippy::map_unwrap_or"),
    ("result_unwrap_used", "clippy::unwrap_used"),
    ("reverse_range_loop", "clippy::reversed_empty_ranges"),
    ("single_char_push_str", "clippy::single_char_add_str"),
    ("stutter", "clippy::module_name_repetitions"),
    ("thread_local_initializer_can_be_made_const", "clippy::missing_const_for_thread_local"),
    ("to_string_in_display", "clippy::recursive_format_impl"),
    ("unchecked_duration_subtraction", "clippy::unchecked_time_subtraction"),
    ("unwrap_or_else_default", "clippy::unwrap_or_default"),
    ("zero_width_space", "clippy::invisible_characters"),
];

/// The name that `name`, as it is written in an attribute or on the command line, stands for: the new name of a renamed lint
/// of clippy's, else `name`.
pub(crate) fn current(name: &str) -> &str {
    match name.strip_prefix("clippy::") {
        Some(old) => RENAMED.binary_search_by_key(&old, |&(o, _)| o).map_or(name, |i| RENAMED[i].1),
        // rustc renamed two of its own that nagz ports.
        None => match name {
            "redundant_semicolon" => "redundant_semicolons",
            "unused_doc_comment" => "unused_doc_comments",
            _ => name,
        },
    }
}

/// [`current`] of the lint `word` after `clippy::`, without it.
pub(crate) fn bare(word: &str) -> &str {
    RENAMED.binary_search_by_key(&word, |&(o, _)| o).map_or(word, |i| &RENAMED[i].1["clippy::".len()..])
}

/// The old names, without `clippy::`, of the lint `new`, with it.
pub(crate) fn old_names(new: &str) -> impl Iterator<Item = &'static str> + '_ {
    RENAMED.iter().filter(move |&&(_, n)| n == new).map(|&(o, _)| o)
}

#[cfg(test)]
mod tests {
    use super::{RENAMED, current, old_names};

    #[test]
    fn a_renamed_name_is_the_new_one_and_any_other_is_itself() {
        assert_eq!(current("clippy::stutter"), "clippy::module_name_repetitions");
        assert_eq!(current("clippy::option_unwrap_used"), "clippy::unwrap_used");
        for name in ["clippy::unwrap_used", "stutter", "dead_code", "clippy::unwarp_used"] {
            assert_eq!(current(name), name);
        }
        assert_eq!(old_names("clippy::unwrap_used").collect::<Vec<_>>(), ["option_unwrap_used", "result_unwrap_used"]);
    }

    #[test]
    fn the_table_is_sorted_and_no_new_name_is_an_old_one() {
        assert!(RENAMED.windows(2).all(|w| w[0].0 < w[1].0));
        assert!(RENAMED.iter().all(|(_, new)| current(new) == *new));
    }
}
