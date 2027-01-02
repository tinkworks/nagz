//! What cargo and clippy do with a `Cargo.toml` and a `clippy.toml` that is wrong, so that nagz never takes one for a file
//! that sets nothing.
//!
//! Each row is what cargo and clippy 1.100.1 did with a package of one file (2026-12-20, `cargo clippy --workspace`):
//!
//! | `Cargo.toml` | |
//! |---|---|
//! | no TOML; neither `[package]` nor `[workspace]`, or one that is no table; a package without a name | fails |
//! | a target whose file isn't there, or that has no `path` and no file in the usual places; no target at all | fails |
//! | a level that isn't `forbid`, `deny`, `warn` or `allow`, none at all, or a lint that is no text and no table | fails, for a lint of any name, and in a `[workspace.lints]` that no package takes |
//! | a `priority` that isn't a whole number from -128 to 127 | fails |
//! | a lint's name with a `::` | fails |
//! | `[lints] workspace = false`, or `true` beside other lints, or without a `[workspace.lints]` | fails |
//! | a tool in a package's lints that rustc doesn't know, such as `[lints.foo]` | fails |
//! | one that rustc knows and cargo doesn't, such as `[lints.miri]`; any other in a `[workspace.lints]` | warns |
//! | `unwrap-used` for `unwrap_used` | warns, and takes it for that; of both, the first by name counts |
//! | another key beside `level` and `priority` | warns |
//! | a lint that no tool has, or that has another name now | warns. nagz says nothing: it doesn't know every lint |
//!
//! | `clippy.toml` | |
//! |---|---|
//! | no TOML, or no UTF-8; a key that clippy doesn't have; a value of the wrong type | fails |
//! | `cyclomatic-complexity-threshold` and `blacklisted-names`, which have other names now | warns |
//! | a `.clippy.toml` beside a `clippy.toml` | warns, and reads the first |
//!
//! Where they fail, nagz says why and that the package wasn't checked. Where they warn, it warns.

use crate::Level;
use toml::{Table, Value};

/// The TOML in `text`, or why it is none. A run reads each manifest in several places: the last ones read on this thread
/// are kept, so that each is parsed once.
pub(crate) fn toml(text: &str) -> Result<Table, String> {
    thread_local! {
        static READ: std::cell::RefCell<std::collections::HashMap<String, Result<Table, String>>> = std::cell::RefCell::default();
    }
    if let Some(known) = READ.with(|read| read.borrow().get(text).cloned()) {
        return known;
    }
    let found = parse(text);
    READ.with(|read| {
        let mut read = read.borrow_mut();
        // Few: a tree has few manifests, and a long run reads many trees.
        if read.len() >= 64 {
            read.clear();
        }
        read.insert(text.to_string(), found.clone());
    });
    found
}

fn parse(text: &str) -> Result<Table, String> {
    // A byte order mark is none of the file's, to cargo too.
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    text.parse().map_err(|e: toml::de::Error| {
        let line = e.span().and_then(|s| text.get(..s.start)).map_or(1, |before| before.matches('\n').count() + 1);
        format!("line {line}: {}", e.message().lines().collect::<Vec<_>>().join(" "))
    })
}

/// The TOML in `text`, or an empty table when it is none: for who asks after a file that was judged already.
pub(crate) fn table(text: &str) -> Table {
    toml(text).unwrap_or_default()
}

/// The manifest in `text`, or why cargo refuses it. Its lints aren't looked at.
pub(crate) fn manifest(text: &str) -> Result<Table, String> {
    let doc = toml(text)?;
    let table = |key: &str| doc.get(key).map(|v| v.as_table().ok_or_else(|| format!("`{key}` is no table"))).transpose();
    let (package, workspace) = (table("package")?, table("workspace")?);
    match package {
        Some(package) if !package.get("name").is_some_and(Value::is_str) => Err("the package has no `name`".into()),
        None if workspace.is_none() => Err("it has neither a `[package]` nor a `[workspace]`".into()),
        _ => {
            for key in ["members", "exclude"] {
                let list = workspace.and_then(|w| w.get(key));
                if !list.is_none_or(|l| l.as_array().is_some_and(|l| l.iter().all(Value::is_str))) {
                    return Err(format!("`workspace.{key}` is no list of texts"));
                }
            }
            Ok(doc)
        }
    }
}

/// The lints that a manifest has in one place.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Lints {
    /// Each with its level, as `clippy::todo` or `warnings`, in the order in which rustc gets them: the last one counts.
    pub(crate) levels: Vec<(String, Level)>,
    /// It is a package's that takes its workspace's.
    pub(crate) inherits: bool,
    /// A tool that rustc doesn't know: it refuses every file of a package with these lints.
    pub(crate) no_tool: Option<String>,
    /// What cargo warns about.
    pub(crate) warnings: Vec<String>,
}

/// The tools with lints that cargo knows, and what rustc has before a lint's name.
const TOOLS: &[(&str, &str)] = &[("cargo", "cargo::"), ("clippy", "clippy::"), ("rust", ""), ("rustdoc", "rustdoc::")];

/// The other tools that rustc knows.
const OTHER_TOOLS: &[&str] = &["diagnostic", "miri", "rust-analyzer", "rust_analyzer", "rustfmt"];

/// The lints in `[workspace.lints]` of the manifest `doc`, or in `[lints]`, or why cargo refuses them. `None` when it has
/// no such table.
pub(crate) fn lints(doc: &Table, of_workspace: bool) -> Result<Option<Lints>, String> {
    let (place, found) =
        if of_workspace { ("workspace.lints", doc.get("workspace").and_then(|w| w.get("lints"))) } else { ("lints", doc.get("lints")) };
    let Some(found) = found else { return Ok(None) };
    let tools = found.as_table().ok_or_else(|| format!("`{place}` is no table"))?;
    let mut out = Lints::default();
    if let Some(inherits) = tools.get("workspace").filter(|_| !of_workspace) {
        if inherits.as_bool() != Some(true) {
            return Err("`lints.workspace` can only be `true`".into());
        }
        if tools.len() > 1 {
            return Err("`lints` has `workspace = true` and lints of its own".into());
        }
        out.inherits = true;
        return Ok(Some(out));
    }
    // Cargo passes those of the lowest `priority` first, and within a priority by the name as written, backwards, then by
    // the flag it gives (`lints_to_rustflags` in cargo's `src/workspace/parser/mod.rs`, the toolchain's cargo):
    // `needless_return` before `style`, of which the group then wins.
    let mut entries: Vec<(i8, std::cmp::Reverse<String>, String, String, Level)> = Vec::new();
    for (tool, lints) in tools {
        let lints = lints.as_table().ok_or_else(|| format!("`{place}.{tool}` is no table"))?;
        let prefix = TOOLS.iter().find(|(name, _)| name == tool).map(|(_, prefix)| *prefix);
        if prefix.is_none() {
            out.warnings.push(format!("`{place}.{tool}` is of a tool that cargo doesn't know"));
            if !lints.is_empty() && !OTHER_TOOLS.contains(&tool.as_str()) {
                out.no_tool = Some(tool.clone());
            }
        }
        let mut seen: Vec<String> = Vec::new();
        for (name, value) in lints {
            let at = format!("{place}.{tool}.{name}");
            let (level, priority) = level(&at, value, &mut out.warnings)?;
            if name.contains("::") {
                return Err(format!("`{at}` is no lint's name: it has a `::`"));
            }
            let bare = name.replace('-', "_");
            if bare != *name {
                out.warnings.push(format!("`{at}` is an old way to write `{bare}`"));
            }
            if seen.contains(&bare) {
                out.warnings.push(format!("`{at}` is there twice, and the other one counts"));
                continue;
            }
            if let Some(prefix) = prefix {
                let flag = match level {
                    Level::Allow => "--allow",
                    Level::Warn => "--warn",
                    Level::Deny => "--deny",
                    Level::Forbid => "--forbid",
                };
                let option = if tool == "rust" { format!("{flag}={name}") } else { format!("{flag}={tool}::{name}") };
                entries.push((priority, std::cmp::Reverse(name.clone()), option, format!("{prefix}{bare}"), level));
            }
            seen.push(bare);
        }
    }
    entries.sort_by(|a, b| (a.0, &a.1, &a.2).cmp(&(b.0, &b.1, &b.2)));
    out.levels = entries.into_iter().map(|(.., name, level)| (name, level)).collect();
    Ok(Some(out))
}

/// The level and the priority of the lint at `at`.
fn level(at: &str, value: &Value, warnings: &mut Vec<String>) -> Result<(Level, i8), String> {
    let table = value.as_table();
    let word = match table {
        Some(table) => table.get("level").ok_or_else(|| format!("`{at}` has no `level`"))?,
        None => value,
    };
    let word = word.as_str().ok_or_else(|| format!("the level of `{at}` is no text"))?;
    let level = Level::parse(word).ok_or_else(|| format!("the level of `{at}` is `{word}`: not `forbid`, `deny`, `warn` or `allow`"))?;
    let priority = match table.and_then(|t| t.get("priority")) {
        Some(p) => {
            p.as_integer().and_then(|p| i8::try_from(p).ok()).ok_or_else(|| format!("the `priority` of `{at}` is not from -128 to 127"))?
        }
        None => 0,
    };
    for key in table.into_iter().flat_map(Table::keys) {
        let known = matches!(key.as_str(), "level" | "priority") || (key == "check-cfg" && at.ends_with("rust.unexpected_cfgs"));
        if !known {
            warnings.push(format!("`{at}.{key}` is a key that cargo doesn't know"));
        }
    }
    Ok((level, priority))
}

/// The keys of a `clippy.toml` that clippy 1.100.1 has, by the type of their values.
const ARRAYS: &[&str] = &[
    "absolute-paths-allowed-crates",
    "allow-renamed-params-for",
    "allow-unwrap-types",
    "allowed-dotfiles",
    "allowed-duplicate-crates",
    "allowed-idents-below-min-chars",
    "allowed-prefixes",
    "allowed-scripts",
    "allowed-wildcard-imports",
    "arithmetic-side-effects-allowed",
    "arithmetic-side-effects-allowed-binary",
    "arithmetic-side-effects-allowed-unary",
    "await-holding-invalid-types",
    "disallowed-fields",
    "disallowed-macros",
    "disallowed-methods",
    "disallowed-names",
    "disallowed-types",
    "doc-valid-idents",
    "enforced-import-renames",
    "ignore-interior-mutability",
    "large-error-ignored",
    "module-item-order-groupings",
    "source-item-ordering",
    "standard-macro-braces",
    "trait-assoc-item-kinds-order",
];
const COUNTS: &[&str] = &[
    "absolute-paths-max-segments",
    "array-size-threshold",
    "cognitive-complexity-threshold",
    "const-literal-digits-threshold",
    "enum-variant-name-threshold",
    "enum-variant-size-threshold",
    "excessive-nesting-threshold",
    "future-size-threshold",
    "large-error-threshold",
    "literal-representation-threshold",
    "max-fn-params-bools",
    "max-include-file-size",
    "max-struct-bools",
    "max-suggested-slice-pattern-length",
    "max-trait-bounds",
    "min-ident-chars-threshold",
    "pass-by-value-size-limit",
    "single-char-binding-names-threshold",
    "stack-size-threshold",
    "struct-field-name-threshold",
    "too-large-for-stack",
    "too-many-arguments-threshold",
    "too-many-lines-threshold",
    "trivial-copy-size-limit",
    "type-complexity-threshold",
    "unnecessary-box-size",
    "vec-box-size-threshold",
    "verbose-bit-mask-threshold",
];
const FLAGS: &[&str] = &[
    "accept-comment-above-attributes",
    "accept-comment-above-statement",
    "allow-comparison-to-zero",
    "allow-dbg-in-tests",
    "allow-exact-repetitions",
    "allow-expect-in-consts",
    "allow-expect-in-tests",
    "allow-indexing-slicing-in-tests",
    "allow-large-stack-frames-in-tests",
    "allow-mixed-uninlined-format-args",
    "allow-one-hash-in-raw-strings",
    "allow-panic-in-tests",
    "allow-print-in-tests",
    "allow-private-module-inception",
    "allow-unwrap-in-consts",
    "allow-unwrap-in-tests",
    "allow-useless-vec-in-tests",
    "avoid-breaking-exported-api",
    "cargo-ignore-publish",
    "check-grouped-late-init",
    "check-incompatible-msrv-in-tests",
    "check-inconsistent-struct-field-initializers",
    "check-private-items",
    "enable-raw-pointer-heuristic-for-send",
    "enforce-iter-loop-reborrow",
    "lint-commented-code",
    "min-ident-chars-lint-trait-impl",
    "missing-docs-allow-unused",
    "missing-docs-in-crate-items",
    "recursive-self-in-type-definitions",
    "semicolon-inside-block-ignore-singleline",
    "semicolon-outside-block-ignore-multiline",
    "suppress-restriction-lint-in-const",
    "unreadable-literal-lint-fractions",
    "upper-case-acronyms-aggressive",
    "warn-on-all-wildcard-imports",
    "warn-unsafe-macro-metavars-in-private-macros",
];
const TEXTS: &[&str] = &["inherent-impl-lint-scope", "matches-for-let-else", "pub-underscore-fields-behavior", "trait-impl-item-order"];

/// The names that clippy gave up, and what they are called now.
const OLD_KEYS: &[(&str, &str)] =
    &[("blacklisted-names", "disallowed-names"), ("cyclomatic-complexity-threshold", "cognitive-complexity-threshold")];

/// The `clippy.toml` in `text` and what clippy warns about in it, or why clippy refuses it.
pub(crate) fn clippy_toml(text: &str) -> Result<(Table, Vec<String>), String> {
    let doc = toml(text)?;
    let mut warnings = Vec::new();
    for (key, value) in &doc {
        let now = OLD_KEYS.iter().find(|(old, _)| old == key).map(|(_, now)| *now);
        if let Some(now) = now {
            if doc.contains_key(now) {
                return Err(format!("`{key}` and `{now}` are one key"));
            }
            warnings.push(format!("`{key}` is called `{now}` now"));
        }
        let known = now.unwrap_or(key);
        let (right, what) = if ARRAYS.contains(&known) {
            (value.is_array(), "a list")
        } else if COUNTS.contains(&known) {
            (value.as_integer().is_some_and(|n| n >= 0), "a count")
        } else if FLAGS.contains(&known) {
            (value.is_bool(), "`true` or `false`")
        } else if TEXTS.contains(&known) {
            (value.is_str(), "a text")
        } else {
            match known {
                "module-items-ordered-within-groupings" => (value.is_str() || value.is_array(), "a text or a list"),
                "msrv" => (value.as_str().is_some_and(is_version), "a version such as \"1.85\""),
                // Where a file keeps what other tools read.
                "third-party" => (true, ""),
                _ => return Err(format!("clippy {} has no key `{key}`", crate::toolchain::CLIPPY)),
            }
        };
        if !right {
            return Err(format!("`{key}` is not {what}"));
        }
    }
    // The old name is read as the new one: its list holds texts too.
    for key in ["disallowed-names", "blacklisted-names"] {
        if doc.get(key).and_then(Value::as_array).is_some_and(|names| !names.iter().all(Value::is_str)) {
            return Err(format!("`{key}` is not a list of texts"));
        }
    }
    for key in ["await-holding-invalid-types", "disallowed-fields", "disallowed-macros", "disallowed-methods", "disallowed-types"] {
        if let Some(list) = doc.get(key) {
            let list = crate::config::DisallowedPath::list(key, list)?;
            // The one list whose tables have no such key.
            if key == "await-holding-invalid-types" && list.iter().any(|p| p.replacement.is_some()) {
                return Err(format!("unknown key `replacement` in `{key}`"));
            }
        }
    }
    if let Some(list) = doc.get("enforced-import-renames") {
        crate::config::ImportRename::list(list)?;
    }
    for entry in doc.get("standard-macro-braces").and_then(Value::as_array).into_iter().flatten() {
        let right = entry.as_table().is_some_and(|t| {
            t.len() == 2
                && t.get("name").is_some_and(Value::is_str)
                && matches!(t.get("brace").and_then(Value::as_str), Some("(" | "[" | "{"))
        });
        if !right {
            return Err("an entry of `standard-macro-braces` is not `{ name = \"..\", brace = \"(\" }`".into());
        }
    }
    crate::config::check_options(&doc)?;
    Ok((doc, warnings))
}

/// `1.85` or `1.85.0`.
fn is_version(text: &str) -> bool {
    matches!(text.split('.').map(str::parse::<u32>).collect::<Result<Vec<_>, _>>().as_deref(), Ok([_, _] | [_, _, _]))
}

/// The directories that the dependencies of the manifest `doc` name, as they are written: cargo takes those in a workspace's
/// directory for members. One that is the workspace's has its path in the root's manifest, `of_root`; the second is whether
/// the path starts from there.
pub(crate) fn path_dependencies(doc: &Table, of_root: &Table) -> Vec<(String, bool)> {
    let shared = of_root.get("workspace").and_then(|w| w.get("dependencies"));
    let path = |d: Option<&Value>| d.and_then(|d| d.get("path")).and_then(Value::as_str).map(String::from);
    let one = |(_, name, dependency): (TableKind<'_>, &str, &Value)| {
        if dependency.get("workspace").and_then(Value::as_bool) == Some(true) {
            path(shared.and_then(|s| s.get(name))).map(|p| (p, true))
        } else {
            path(Some(dependency)).map(|p| (p, false))
        }
    };
    dependency_tables(doc).filter_map(one).collect()
}

/// The names of the tables that have dependencies.
pub(crate) const DEPENDENCY_TABLES: &[&str] =
    &["dependencies", "dev-dependencies", "dev_dependencies", "build-dependencies", "build_dependencies"];

/// Which table of a manifest a dependency is in.
#[derive(Clone, Copy)]
pub(crate) struct TableKind<'a> {
    /// Only the package's own tests, benchmarks and examples have it.
    pub(crate) dev: bool,
    /// Only its build script has it.
    pub(crate) build: bool,
    /// Only some targets have it: those that this names, a triple or a `cfg(..)`.
    pub(crate) target: Option<&'a str>,
}

/// Each dependency in the manifest `doc`, for every target, by the name it has there, and the table that it is in.
pub(crate) fn dependency_tables(doc: &Table) -> impl Iterator<Item = (TableKind<'_>, &str, &Value)> {
    let targets = doc.get("target").and_then(Value::as_table).into_iter().flatten().filter_map(|(name, t)| Some((name, t.as_table()?)));
    std::iter::once((None, doc)).chain(targets.map(|(name, table)| (Some(name.as_str()), table))).flat_map(|(target, place)| {
        DEPENDENCY_TABLES.iter().flat_map(move |kind| {
            let of = TableKind { dev: kind.starts_with("dev"), build: kind.starts_with("build"), target };
            place.get(*kind).and_then(Value::as_table).into_iter().flatten().map(move |(name, value)| (of, name.as_str(), value))
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const PACKAGE: &str = "[package]\nname = \"a\"\n";

    /// Whether cargo takes the manifest, and how many warnings it has.
    fn judged(more: &str) -> Result<usize, String> {
        let doc = manifest(&format!("{PACKAGE}{more}"))?;
        let shared = lints(&doc, true)?;
        let own = lints(&doc, false)?.unwrap_or_default();
        match own.no_tool {
            Some(tool) => Err(tool),
            None if own.inherits && shared.is_none() => Err("nothing to inherit".into()),
            None => Ok(own.warnings.len() + shared.map_or(0, |l| l.warnings.len())),
        }
    }

    // Each is cargo 1.100.1's answer (2026-12-20).
    #[test]
    fn a_manifest_that_cargo_refuses_is_refused() {
        for bad in [
            "[lints.clippy",
            "[lints.clippy]\nunwrap_used = \"denied\"\n",
            "[lints.clippy]\nunwrap_used = \"Deny\"\n",
            "[lints.clippy]\nunwrap_used = \"\"\n",
            "[lints.clippy]\nno_such_lint = \"denied\"\n",
            "[lints.clippy]\nunwrap_used = 3\n",
            "[lints.clippy]\nunwrap_used = { priority = 1 }\n",
            "[lints.clippy]\nunwrap_used = { level = \"deny\", priority = \"1\" }\n",
            "[lints.clippy]\nunwrap_used = { level = \"deny\", priority = 300 }\n",
            "[lints.clippy]\n\"clippy::unwrap_used\" = \"deny\"\n",
            "[lints.rust]\n\"clippy::unwrap_used\" = \"deny\"\n",
            "[lints.foo]\nbar = \"deny\"\n",
            "[lints.miri]\nbar = \"denied\"\n",
            "[lints]\nclippy = \"deny\"\n",
            "[lints]\nworkspace = false\n[workspace.lints]\n",
            "[lints]\nworkspace = \"true\"\n[workspace.lints]\n",
            "[lints]\nworkspace = true\nclippy = {}\n[workspace.lints]\n",
            "[lints]\nworkspace = true\n[workspace]\n",
            "[workspace.lints.clippy]\ntodo = \"denied\"\n",
        ] {
            assert!(judged(bad).is_err(), "{bad}");
        }
        for bad in ["a = 1\n", "package = 1\n", "[package]\nversion = \"0.1.0\"\n", "[package]\nname = 3\n", "[dependencies]\n"] {
            assert!(manifest(bad).is_err(), "{bad}");
        }
        assert_eq!(manifest("[package]\nname = \"a\"\nb = = 3\n"), Err("line 3: extra `=`, expected nothing".to_string()));
    }

    #[test]
    fn what_cargo_only_warns_about_is_a_warning() {
        for (good, warnings) in [
            ("", 0),
            ("[lints.clippy]\nno_such_lint = \"deny\"\n", 0),
            ("[lints.rust]\nunexpected_cfgs = { level = \"warn\", check-cfg = [\"cfg(a)\"] }\n", 0),
            ("[lints]\nworkspace = true\n[workspace.lints.clippy]\ntodo = \"warn\"\n", 0),
            ("[lints.clippy]\nunwrap_used = { level = \"deny\", foo = 1 }\n", 1),
            ("[lints.clippy]\nunwrap_used = { level = \"deny\", check-cfg = [] }\n", 1),
            ("[lints.clippy]\nunwrap-used = \"deny\"\n", 1),
            ("[lints.clippy]\nunwrap-used = \"allow\"\nunwrap_used = \"deny\"\n", 2),
            ("[lints.miri]\na = \"deny\"\n", 1),
            ("[workspace.lints.foo]\na = \"deny\"\n", 1),
        ] {
            assert_eq!(judged(good), Ok(warnings), "{good}");
        }
        let doc = manifest(&format!("\u{feff}{PACKAGE}[lints.clippy]\nunwrap-used = \"allow\"\nunwrap_used = \"deny\"\n")).expect("valid");
        assert_eq!(lints(&doc, false).expect("valid").expect("lints").levels, [("clippy::unwrap_used".to_string(), Level::Allow)]);
    }

    // Each is clippy 1.100.1's answer (2026-12-20).
    #[test]
    fn a_clippy_toml_is_judged_as_clippy_does() {
        for bad in [
            "too-many-arguments-threshold = = 3",
            "too-many-args = 3",
            "allow_unwrap_in_tests = true",
            "too-many-arguments-threshold = \"3\"",
            "too-many-arguments-threshold = -3",
            "too-many-arguments-threshold = 3.0",
            "cognitive-complexity-threshold = \"x\"",
            "cyclomatic-complexity-threshold = \"x\"",
            "allow-unwrap-in-tests = 1",
            "allow-unwrap-in-tests = true\nallow-unwrap-in-tests = true",
            "standard-macro-braces = \"vec\"",
            "standard-macro-braces = [{ name = \"vec\" }]",
            "standard-macro-braces = [{ name = \"vec\", brace = \"[[\" }]",
            "standard-macro-braces = [{ name = \"vec\", brace = \"[\", foo = 1 }]",
            "msrv = \"abc\"",
            "msrv = \"1\"",
            "msrv = \"1.2.3-beta\"",
            "msrv = 1",
            "[foo]\na = 1",
            "disallowed-methods = [1]",
            "disallowed-methods = [{ reason = \"x\" }]",
            "disallowed-methods = \"a::b\"",
            "disallowed-types = [1]",
            "disallowed-macros = [{ reason = \"x\" }]",
            "disallowed-fields = [{ path = 1 }]",
            "await-holding-invalid-types = [[]]",
            "await-holding-invalid-types = [{ path = \"a::B\", replacement = \"a::C\" }]",
            "enforced-import-renames = [\"a::b\"]",
            "enforced-import-renames = [{ path = \"a::b\" }]",
        ] {
            assert!(clippy_toml(bad).is_err(), "{bad}");
        }
        for (good, warnings) in [
            ("", 0),
            ("too-many-arguments-threshold = 3\nallow-unwrap-in-tests = true\nmsrv = \"1.85.0\"\ndisallowed-methods = [\"a::b\"]", 0),
            ("standard-macro-braces = [{ name = \"vec\", brace = \"(\" }]\nmatches-for-let-else = \"Never\"", 0),
            ("disallowed-types = [\"a::B\"]\nenforced-import-renames = [{ path = \"a::b\", rename = \"c\" }]", 0),
            ("cyclomatic-complexity-threshold = 3", 1),
        ] {
            assert_eq!(clippy_toml(good).map(|(_, w)| w.len()), Ok(warnings), "{good}");
        }
    }

    #[test]
    fn a_dependency_s_path_is_found_wherever_it_is_written() {
        let root = "[workspace.dependencies]\nshared = { path = \"crates/shared\" }\nother = { path = \"other\" }\n";
        let member = "[dependencies]\na = \"1\"\nb = { path = \"../b\" }\nshared = { workspace = true }\n\
                      [target.'cfg(unix)'.dev-dependencies]\nc = { path = \"c\" }\n[build-dependencies.d]\npath = \"d\"\n";
        let [root, member] = [root, member].map(|t| toml(t).expect("TOML"));
        let mut found = path_dependencies(&member, &root);
        found.sort();
        let want = [("../b", false), ("c", false), ("crates/shared", true), ("d", false)];
        assert_eq!(found, want.map(|(p, r)| (p.to_string(), r)));
    }
}
