//! The `clippy.toml` options of the lints that read the names of things: `absolute-paths-max-segments`, `absolute-paths-allowed-crates`, `disallowed-names`,
//! `allowed-idents-below-min-chars` and the two beside it, `enum-variant-name-threshold`, `upper-case-acronyms-aggressive`, `avoid-breaking-exported-api`,
//! `allow-private-module-inception`, `allow-renamed-params-for`, `missing-docs-in-crate-items`, `missing-docs-allow-unused`,
//! `allow-exact-repetitions`, `allowed-prefixes`, `allowed-scripts`, `cargo-ignore-publish`, `inherent-impl-lint-scope`, `max-include-file-size`, `recursive-self-in-type-definitions`, `warn-unsafe-macro-metavars-in-private-macros` and `msrv`, read as clippy 1.100.1's `conf.rs` does.

use crate::private_items::ImplScope;

/// The names clippy disallows when `disallowed-names` says nothing.
const DEFAULT_DISALLOWED_NAMES: &[&str] = &["foo", "baz", "quux"];

/// The names of one character that clippy allows when `allowed-idents-below-min-chars` says nothing.
const DEFAULT_ALLOWED_IDENTS: &[&str] = &["i", "j", "x", "y", "z", "w", "n"];

/// The traits whose parameters an `impl` may name otherwise when `allow-renamed-params-for` says nothing.
const DEFAULT_RENAMED_PARAMS: &[&str] = &["core::convert::From", "core::convert::TryFrom", "core::str::FromStr"];

/// What may be before a module's name in an item's when `allowed-prefixes` says nothing.
const DEFAULT_ALLOWED_PREFIXES: &[&str] = &["to", "as", "into", "from", "try_into", "try_from"];

/// The options of this family.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ItemOptions {
    /// `disallowed-names`: the names `disallowed_names` reports.
    pub(crate) disallowed_names: Vec<String>,
    /// `enum-variant-name-threshold`: how many variants an enum has before `enum_variant_names` looks at them.
    pub(crate) enum_variant_name_threshold: u64,
    /// `upper-case-acronyms-aggressive`: two capitals in a row are an acronym, not three.
    pub(crate) upper_case_acronyms_aggressive: bool,
    /// `avoid-breaking-exported-api`: the lints that would rename or change what a crate exports leave it alone (the
    /// one field for it, which the lints of `syntax/` read too).
    pub(crate) avoid_breaking_exported_api: bool,
    /// `allow-private-module-inception`: a module inside one of its own name is fine unless the outer one is `pub`.
    pub(crate) allow_private_module_inception: bool,
    /// `warn-unsafe-macro-metavars-in-private-macros`: `macro_metavars_in_unsafe` looks at macros that no other crate may call too.
    pub(crate) metavars_in_private_macros: bool,
    /// `min-ident-chars-threshold`: a name with as many characters, or fewer, is too short for `min_ident_chars`.
    pub(crate) min_ident_chars_threshold: u64,
    /// `allowed-idents-below-min-chars`: the names that are fine all the same.
    pub(crate) allowed_idents_below_min_chars: Vec<String>,
    /// `min-ident-chars-lint-trait-impl`: the names that an `impl` has from its trait are looked at too.
    pub(crate) min_ident_chars_lint_trait_impl: bool,
    /// `absolute-paths-max-segments`: a path with more names is one for `absolute_paths`.
    pub(crate) absolute_paths_max_segments: u64,
    /// `absolute-paths-allowed-crates`: the crates that one may start at all the same.
    pub(crate) absolute_paths_allowed_crates: Vec<String>,
    /// `allow-renamed-params-for`: the traits that `renamed_function_params` leaves alone, by their paths.
    pub(crate) allow_renamed_params_for: Vec<String>,
    /// `msrv` is before Rust 1.40, which has `#[non_exhaustive]`.
    pub(crate) no_non_exhaustive: bool,
    /// `missing-docs-in-crate-items`: `missing_docs_in_private_items` is about what the whole crate sees alone.
    pub(crate) missing_docs_in_crate_items: bool,
    /// `missing-docs-allow-unused`: a field whose name starts with a `_` needs no docs.
    pub(crate) missing_docs_allow_unused: bool,
    /// `allow-exact-repetitions`: an item with the very name of its module is none for `module_name_repetitions`.
    pub(crate) allow_exact_repetitions: bool,
    /// `allowed-prefixes`: what may be before the name of its module in an item's.
    pub(crate) allowed_prefixes: Vec<String>,
    /// `allowed-scripts`: the Unicode scripts that a name may have letters of.
    pub(crate) allowed_scripts: Vec<String>,
    /// `cargo-ignore-publish`: `cargo_common_metadata` looks at packages that aren't published too.
    pub(crate) cargo_ignore_publish: bool,
    /// `inherent-impl-lint-scope`.
    pub(crate) inherent_impl_scope: ImplScope,
    /// `max-include-file-size`: how many bytes a file that `include_str!` or `include_bytes!` has may have.
    pub(crate) max_include_file_size: u64,
    /// `recursive-self-in-type-definitions`: `use_self` looks at what a struct or an enum says of itself too.
    pub(crate) recursive_self_in_type_definitions: bool,
    /// The options of `arbitrary_source_item_ordering`.
    pub(crate) order: crate::order_options::OrderOptions,
}

impl Default for ItemOptions {
    fn default() -> ItemOptions {
        ItemOptions {
            disallowed_names: DEFAULT_DISALLOWED_NAMES.iter().map(ToString::to_string).collect(),
            enum_variant_name_threshold: 3,
            upper_case_acronyms_aggressive: false,
            avoid_breaking_exported_api: true,
            allow_private_module_inception: false,
            metavars_in_private_macros: false,
            min_ident_chars_threshold: 1,
            allowed_idents_below_min_chars: DEFAULT_ALLOWED_IDENTS.iter().map(ToString::to_string).collect(),
            min_ident_chars_lint_trait_impl: false,
            absolute_paths_max_segments: 2,
            absolute_paths_allowed_crates: Vec::new(),
            allow_renamed_params_for: DEFAULT_RENAMED_PARAMS.iter().map(ToString::to_string).collect(),
            no_non_exhaustive: false,
            missing_docs_in_crate_items: false,
            missing_docs_allow_unused: false,
            allow_exact_repetitions: true,
            allowed_prefixes: DEFAULT_ALLOWED_PREFIXES.iter().map(ToString::to_string).collect(),
            allowed_scripts: vec!["Latin".to_string()],
            cargo_ignore_publish: false,
            inherent_impl_scope: ImplScope::Crate,
            max_include_file_size: 1_000_000,
            recursive_self_in_type_definitions: true,
            order: crate::order_options::OrderOptions::default(),
        }
    }
}

impl ItemOptions {
    /// Take the keys of a parsed `clippy.toml` that this family reads, whose types [`crate::manifest::clippy_toml`] checked.
    pub(crate) fn apply(&mut self, doc: &toml::Table) {
        let flag = |key: &str| doc.get(key).and_then(toml::Value::as_bool);
        // clippy reads the old name `blacklisted-names` as this one, and refuses the two together.
        let names = doc.get("disallowed-names").or_else(|| doc.get("blacklisted-names"));
        if let Some(words) = names.and_then(toml::Value::as_array) {
            self.disallowed_names = with_defaults(words, DEFAULT_DISALLOWED_NAMES);
        }
        if let Some(count) = doc.get("enum-variant-name-threshold").and_then(toml::Value::as_integer).and_then(|i| u64::try_from(i).ok()) {
            self.enum_variant_name_threshold = count;
        }
        if let Some(b) = flag("upper-case-acronyms-aggressive") {
            self.upper_case_acronyms_aggressive = b;
        }
        if let Some(b) = flag("avoid-breaking-exported-api") {
            self.avoid_breaking_exported_api = b;
        }
        if let Some(b) = flag("allow-private-module-inception") {
            self.allow_private_module_inception = b;
        }
        if let Some(b) = flag("warn-unsafe-macro-metavars-in-private-macros") {
            self.metavars_in_private_macros = b;
        }
        if let Some(count) = doc.get("min-ident-chars-threshold").and_then(toml::Value::as_integer).and_then(|i| u64::try_from(i).ok()) {
            self.min_ident_chars_threshold = count;
        }
        if let Some(words) = doc.get("allowed-idents-below-min-chars").and_then(toml::Value::as_array) {
            self.allowed_idents_below_min_chars = with_defaults(words, DEFAULT_ALLOWED_IDENTS);
        }
        if let Some(b) = flag("min-ident-chars-lint-trait-impl") {
            self.min_ident_chars_lint_trait_impl = b;
        }
        let most = doc.get("absolute-paths-max-segments").and_then(toml::Value::as_integer);
        if let Some(count) = most.and_then(|i| u64::try_from(i).ok()) {
            self.absolute_paths_max_segments = count;
        }
        if let Some(words) = doc.get("allowed-scripts").and_then(toml::Value::as_array) {
            self.allowed_scripts = with_defaults(words, &[]);
        }
        if let Some(count) = doc.get("max-include-file-size").and_then(toml::Value::as_integer).and_then(|i| u64::try_from(i).ok()) {
            self.max_include_file_size = count;
        }
        if let Some(words) = doc.get("absolute-paths-allowed-crates").and_then(toml::Value::as_array) {
            self.absolute_paths_allowed_crates = with_defaults(words, &[]);
        }
        if let Some(words) = doc.get("allow-renamed-params-for").and_then(toml::Value::as_array) {
            self.allow_renamed_params_for = with_defaults(words, DEFAULT_RENAMED_PARAMS);
        }
        if let Some(version) = doc.get("msrv").and_then(toml::Value::as_str) {
            self.no_non_exhaustive = crate::config::is_before(version, 40);
        }
        if let Some(b) = flag("missing-docs-in-crate-items") {
            self.missing_docs_in_crate_items = b;
        }
        if let Some(b) = flag("missing-docs-allow-unused") {
            self.missing_docs_allow_unused = b;
        }
        if let Some(b) = flag("recursive-self-in-type-definitions") {
            self.recursive_self_in_type_definitions = b;
        }
        if let Some(b) = flag("cargo-ignore-publish") {
            self.cargo_ignore_publish = b;
        }
        if let Some(b) = flag("allow-exact-repetitions") {
            self.allow_exact_repetitions = b;
        }
        if let Some(words) = doc.get("allowed-prefixes").and_then(toml::Value::as_array) {
            self.allowed_prefixes = with_defaults(words, DEFAULT_ALLOWED_PREFIXES);
        }
        match doc.get("inherent-impl-lint-scope").and_then(toml::Value::as_str) {
            Some("module") => self.inherent_impl_scope = ImplScope::Module,
            Some("file") => self.inherent_impl_scope = ImplScope::File,
            Some("crate") => self.inherent_impl_scope = ImplScope::Crate,
            _ => {}
        }
        // What is wrong in it was refused when the file was read ([`crate::config::check_options`]).
        let _ = self.order.apply(doc);
    }
}

/// The names in `words`, where `".."` stands for the `defaults`: a list without it replaces them.
fn with_defaults(words: &[toml::Value], defaults: &[&str]) -> Vec<String> {
    let mut names = Vec::new();
    for word in words.iter().filter_map(toml::Value::as_str) {
        if word == ".." {
            names.extend(defaults.iter().map(ToString::to_string));
        } else {
            names.push(word.to_string());
        }
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The options of `text`, or clippy's refusal of it.
    fn apply(text: &str) -> Result<ItemOptions, String> {
        let (doc, _) = crate::manifest::clippy_toml(text)?;
        let mut options = ItemOptions::default();
        options.apply(&doc);
        Ok(options)
    }

    #[test]
    fn a_list_replaces_the_default_names_unless_it_has_the_two_dots() {
        assert_eq!(apply("disallowed-names = [\"a\"]").unwrap().disallowed_names, ["a"]);
        assert_eq!(apply("disallowed-names = [\"a\", \"..\"]").unwrap().disallowed_names, ["a", "foo", "baz", "quux"]);
        assert_eq!(apply("disallowed-names = []").unwrap().disallowed_names, [""; 0]);
        assert!(apply("disallowed-names = \"a\"").is_err());
        assert!(apply("disallowed-names = [1]").is_err());
    }

    #[test]
    fn the_names_that_may_be_short_replace_the_defaults_or_join_them() {
        let of = |text: &str| apply(text).unwrap().allowed_idents_below_min_chars;
        assert_eq!(of("allowed-idents-below-min-chars = [\"a\"]"), ["a"]);
        assert_eq!(of("allowed-idents-below-min-chars = [\"..\", \"a\"]"), ["i", "j", "x", "y", "z", "w", "n", "a"]);
        let options = apply("min-ident-chars-threshold = 3\nmin-ident-chars-lint-trait-impl = true").unwrap();
        assert_eq!((options.min_ident_chars_threshold, options.min_ident_chars_lint_trait_impl), (3, true));
        assert!(apply("min-ident-chars-threshold = -1").is_err());
    }

    /// clippy 1.100.1 (2026-12-21) warns of `blacklisted-names` and reads it as `disallowed-names`, `..` and all: with
    /// `["bar"]` it reports `bar` and not `foo`, with `[]` neither, and it refuses a list of numbers and the two keys together.
    #[test]
    fn the_old_name_of_the_disallowed_names_is_read_as_the_new_one() {
        assert_eq!(apply("blacklisted-names = [\"bar\"]").unwrap().disallowed_names, ["bar"]);
        assert_eq!(apply("blacklisted-names = [\"bar\", \"..\"]").unwrap().disallowed_names, ["bar", "foo", "baz", "quux"]);
        assert_eq!(apply("blacklisted-names = []").unwrap().disallowed_names, [""; 0]);
        assert!(apply("blacklisted-names = [1]").is_err());
        assert!(apply("blacklisted-names = \"bar\"").is_err());
        assert!(apply("disallowed-names = [\"qux\"]\nblacklisted-names = [\"bar\"]").is_err());
        assert!(apply("blacklisted-names = [\"bar\"]\ndisallowed-names = [\"qux\"]").is_err());
    }

    #[test]
    fn the_other_options_are_read_with_their_types() {
        let options = apply("enum-variant-name-threshold = 5\nupper-case-acronyms-aggressive = true\navoid-breaking-exported-api = false\nallow-private-module-inception = true\nwarn-unsafe-macro-metavars-in-private-macros = true\nmsrv = \"1.39\"").unwrap();
        assert_eq!(options.enum_variant_name_threshold, 5);
        assert!(options.upper_case_acronyms_aggressive && !options.avoid_breaking_exported_api);
        assert!(options.allow_private_module_inception && options.no_non_exhaustive && options.metavars_in_private_macros);
        assert!(apply("enum-variant-name-threshold = -1").is_err());
        assert!(apply("avoid-breaking-exported-api = 1").is_err());
        assert!(!apply("msrv = \"1.40\"").unwrap().no_non_exhaustive);
    }
}
