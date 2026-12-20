//! The `clippy.toml` options of the lints that read the names of things: `disallowed-names`,
//! `enum-variant-name-threshold`, `upper-case-acronyms-aggressive`, `avoid-breaking-exported-api`,
//! `allow-private-module-inception` and `msrv`, read as clippy 1.100.1's `conf.rs` does.

use crate::Level;

/// The names clippy disallows when `disallowed-names` says nothing.
const DEFAULT_DISALLOWED_NAMES: &[&str] = &["foo", "baz", "quux"];

/// The options of this family, and whether the manifest turns on the lint that `toplevel_ref_arg` yields to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ItemOptions {
    /// `disallowed-names`: the names `disallowed_names` reports.
    pub(crate) disallowed_names: Vec<String>,
    /// `enum-variant-name-threshold`: how many variants an enum has before `enum_variant_names` looks at them.
    pub(crate) enum_variant_name_threshold: u64,
    /// `upper-case-acronyms-aggressive`: two capitals in a row are an acronym, not three.
    pub(crate) upper_case_acronyms_aggressive: bool,
    /// `avoid-breaking-exported-api`: the lints that would rename or change what a crate exports leave it alone.
    pub(crate) avoid_breaking_exported_api: bool,
    /// `allow-private-module-inception`: a module inside one of its own name is fine unless the outer one is `pub`.
    pub(crate) allow_private_module_inception: bool,
    /// `msrv` is before Rust 1.40, which has `#[non_exhaustive]`.
    pub(crate) no_non_exhaustive: bool,
    /// The manifest turns on `ref_patterns` (by name, or with `restriction`): `toplevel_ref_arg` leaves its sites to it.
    pub(crate) ref_patterns_on: bool,
}

impl Default for ItemOptions {
    fn default() -> ItemOptions {
        ItemOptions {
            disallowed_names: DEFAULT_DISALLOWED_NAMES.iter().map(ToString::to_string).collect(),
            enum_variant_name_threshold: 3,
            upper_case_acronyms_aggressive: false,
            avoid_breaking_exported_api: true,
            allow_private_module_inception: false,
            no_non_exhaustive: false,
            ref_patterns_on: false,
        }
    }
}

impl ItemOptions {
    /// Take the keys of a parsed `clippy.toml` that this family reads.
    ///
    /// # Errors
    /// A key has the wrong type.
    pub(crate) fn apply(&mut self, doc: &toml::Table) -> Result<(), String> {
        let flag = |key: &str| -> Result<Option<bool>, String> {
            doc.get(key).map(|v| v.as_bool().ok_or_else(|| format!("clippy.toml: {key} is not true or false"))).transpose()
        };
        if let Some(value) = doc.get("disallowed-names") {
            let words = value.as_array().map(|a| a.iter().map(toml::Value::as_str).collect::<Option<Vec<_>>>());
            let Some(Some(words)) = words else { return Err("clippy.toml: disallowed-names is not a list of strings".into()) };
            // `".."` stands for the defaults, and a list without it replaces them.
            let mut names = Vec::new();
            for word in words {
                if word == ".." {
                    names.extend(DEFAULT_DISALLOWED_NAMES.iter().map(ToString::to_string));
                } else {
                    names.push(word.to_string());
                }
            }
            self.disallowed_names = names;
        }
        if let Some(value) = doc.get("enum-variant-name-threshold") {
            let count = value.as_integer().and_then(|i| u64::try_from(i).ok());
            self.enum_variant_name_threshold = count.ok_or("clippy.toml: enum-variant-name-threshold is not a count")?;
        }
        if let Some(b) = flag("upper-case-acronyms-aggressive")? {
            self.upper_case_acronyms_aggressive = b;
        }
        if let Some(b) = flag("avoid-breaking-exported-api")? {
            self.avoid_breaking_exported_api = b;
        }
        if let Some(b) = flag("allow-private-module-inception")? {
            self.allow_private_module_inception = b;
        }
        if let Some(version) = doc.get("msrv").and_then(toml::Value::as_str) {
            self.no_non_exhaustive = crate::config::is_before(version, 40);
        }
        Ok(())
    }

    /// Note a level that a manifest sets, by the name it has there (`clippy::` included).
    pub(crate) fn note_manifest_level(&mut self, name: &str, level: Level) {
        if matches!(name, "clippy::ref_patterns" | "clippy::restriction") {
            self.ref_patterns_on = level != Level::Allow;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply(text: &str) -> Result<ItemOptions, String> {
        let mut options = ItemOptions::default();
        options.apply(&text.parse::<toml::Table>().map_err(|e| e.to_string())?)?;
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
    fn the_other_options_are_read_with_their_types() {
        let options = apply("enum-variant-name-threshold = 5\nupper-case-acronyms-aggressive = true\navoid-breaking-exported-api = false\nallow-private-module-inception = true\nmsrv = \"1.39\"").unwrap();
        assert_eq!(options.enum_variant_name_threshold, 5);
        assert!(options.upper_case_acronyms_aggressive && !options.avoid_breaking_exported_api);
        assert!(options.allow_private_module_inception && options.no_non_exhaustive);
        assert!(apply("enum-variant-name-threshold = -1").is_err());
        assert!(apply("avoid-breaking-exported-api = 1").is_err());
        assert!(!apply("msrv = \"1.40\"").unwrap().no_non_exhaustive);
    }
}
