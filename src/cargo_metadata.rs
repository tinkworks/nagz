//! The four lints of clippy's `cargo` group on what `cargo metadata --no-deps` says, ported from clippy 1.100.1's `cargo/common_metadata.rs`,
//! `cargo/feature_name.rs` and `cargo/wildcard_dependencies.rs`: `cargo_common_metadata`, `negative_feature_names`, `redundant_feature_names`
//! and `wildcard_dependencies`.
//!
//! clippy asks cargo in the directory it runs in, the workspace's, whatever crate it compiles. So every crate has the findings of all members,
//! at the level of that crate's root, and rustc prints two with the same words once. `wildcard_dependencies` looks at cargo's first package
//! alone: the first of `members`, or the root's when that names none.
//!
//! clippy gives none of them a place. Here each is where it is written: a field that is missing is at the package's `[package]`.

use crate::crate_lints::Package;
use crate::files::Files;
use crate::item_options::ItemOptions;
use crate::needed::Whole;
use crate::suggest::Suggestion;
use crate::work::metered;
use crate::{Config, Finding, Lint, cargo_lints, manifest};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use toml::Spanned;
use toml::de::{DeString, DeTable, DeValue};

/// The lints of this module.
pub(crate) const LINTS: [Lint; 4] =
    [Lint::CargoCommonMetadata, Lint::NegativeFeatureNames, Lint::RedundantFeatureNames, Lint::WildcardDependencies];

/// What a feature's name may start with, and whether that says what the feature isn't.
const PREFIXES: &[(&str, bool)] =
    &[("no-", true), ("no_", true), ("not-", true), ("not_", true), ("use-", false), ("use_", false), ("with-", false), ("with_", false)];

/// What one may end with.
const SUFFIXES: &[&str] = &["-support", "_support"];

/// Something that clippy says of a package.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Said {
    lint: Lint,
    /// The byte of the manifest that it is about.
    at: usize,
    message: String,
    help: Option<String>,
    /// The package isn't published: said only with `cargo-ignore-publish`.
    unpublished: bool,
}

type Entry<'a> = (&'a Spanned<DeString<'a>>, &'a Spanned<DeValue<'a>>);

fn entry<'a>(table: &'a DeTable<'a>, key: &str) -> Option<Entry<'a>> {
    table.iter().find(|(name, _)| name.get_ref() == key)
}

fn table<'a>(of: &'a DeTable<'a>, key: &str) -> Option<&'a DeTable<'a>> {
    entry(of, key)?.1.get_ref().as_table()
}

/// Whether `value` says `workspace = true`.
fn inherits(value: &DeValue<'_>) -> bool {
    value.as_table().and_then(|t| entry(t, "workspace")).is_some_and(|(_, v)| v.get_ref().as_bool() == Some(true))
}

/// The field `key` of `package` with what it comes to: that of `[workspace.package]`, `shared`, where it says so.
fn field<'a>(package: &'a DeTable<'a>, shared: Option<&'a DeTable<'a>>, key: &str) -> Option<&'a DeValue<'a>> {
    let own = entry(package, key)?.1.get_ref();
    if inherits(own) { Some(entry(shared?, key)?.1.get_ref()) } else { Some(own) }
}

/// Whether cargo may publish the package. One with no version isn't published, unless it says so.
fn is_published(package: &DeTable<'_>, shared: Option<&DeTable<'_>>) -> bool {
    match field(package, shared, "publish") {
        Some(DeValue::Boolean(publish)) => *publish,
        Some(DeValue::Array(registries)) => !registries.is_empty(),
        _ => entry(package, "version").is_some(),
    }
}

/// `cargo_common_metadata`.
fn common(doc: &DeTable<'_>, shared: Option<&DeTable<'_>>, out: &mut Vec<Said>) {
    let Some((head, package)) = entry(doc, "package") else { return };
    let Some(package) = package.get_ref().as_table() else { return };
    let Some(name) = entry(package, "name").and_then(|(_, name)| name.get_ref().as_str()) else { return };
    let unpublished = !is_published(package, shared);
    let has_text = |key: &str| field(package, shared, key).and_then(DeValue::as_str).is_some_and(|text| !text.is_empty());
    let has_words = |key: &str| {
        let words = field(package, shared, key).and_then(DeValue::as_array);
        words.is_some_and(|words| words.iter().any(|word| word.get_ref().as_str().is_some_and(|word| !word.is_empty())))
    };
    let there: [(&[&str], &str, bool); 5] = [
        (&["description"], "package.description", has_text("description")),
        (&["license", "license-file"], "either package.license or package.license_file", has_text("license") || has_text("license-file")),
        (&["repository"], "package.repository", has_text("repository")),
        (&["keywords"], "package.keywords", has_words("keywords")),
        (&["categories"], "package.categories", has_words("categories")),
    ];
    for (keys, shown, _) in there.into_iter().filter(|(.., there)| !there) {
        let written = keys.iter().find_map(|key| entry(package, key));
        out.push(Said {
            lint: Lint::CargoCommonMetadata,
            at: written.map_or(head, |(key, _)| key).span().start,
            message: format!("package `{name}` is missing `{shown}` metadata"),
            help: None,
            unpublished,
        });
    }
}

/// Each dependency of `doc`, in every table of them.
fn dependencies<'a>(doc: &'a DeTable<'a>) -> impl Iterator<Item = Entry<'a>> {
    let targets = table(doc, "target").into_iter().flatten().filter_map(|(_, target)| target.get_ref().as_table());
    std::iter::once(doc)
        .chain(targets)
        .flat_map(|place| manifest::DEPENDENCY_TABLES.iter().filter_map(move |kind| table(place, kind)).flatten())
}

/// `negative_feature_names` and `redundant_feature_names`, of the features that are written and those that cargo makes of an optional
/// dependency's name.
fn features(doc: &DeTable<'_>, out: &mut Vec<Said>) {
    let written = table(doc, "features");
    let asked: BTreeSet<&str> = (written.into_iter().flatten())
        .filter_map(|(_, values)| values.get_ref().as_array())
        .flatten()
        .filter_map(|value| value.get_ref().as_str()?.strip_prefix("dep:"))
        .collect();
    let is_optional = |value: &DeValue<'_>| {
        value.as_table().and_then(|t| entry(t, "optional")).is_some_and(|(_, optional)| optional.get_ref().as_bool() == Some(true))
    };
    let implied = dependencies(doc).filter(|(key, value)| is_optional(value.get_ref()) && !asked.contains(&**key.get_ref()));
    // The first place of each name: a feature that is written hides the dependency's.
    let mut seen = BTreeSet::new();
    for (key, _) in written.into_iter().flatten().chain(implied) {
        let name: &str = key.get_ref();
        if seen.insert(name) {
            out.extend(feature(name, key.span().start));
        }
    }
}

/// What is said of a feature's `name`. One that is such a word and nothing else is left alone.
fn feature(name: &str, at: usize) -> Vec<Said> {
    let said = |lint, part: &str, which: &str, what: &str, rest: &str, more: &str| Said {
        lint,
        at,
        message: format!("the \"{part}\" {which} in the feature name \"{name}\" is {what}"),
        help: Some(format!("consider renaming the feature to \"{rest}\"{more}")),
        unpublished: false,
    };
    let prefix = PREFIXES.iter().find_map(|&(part, negative)| {
        let rest = name.strip_prefix(part).filter(|rest| !rest.is_empty())?;
        Some(if negative {
            said(Lint::NegativeFeatureNames, part, "prefix", "negative", rest, ", but make sure the feature adds functionality")
        } else {
            said(Lint::RedundantFeatureNames, part, "prefix", "redundant", rest, "")
        })
    });
    let suffix = SUFFIXES.iter().find_map(|part| {
        let rest = name.strip_suffix(part).filter(|rest| !rest.is_empty())?;
        Some(said(Lint::RedundantFeatureNames, part, "suffix", "redundant", rest, ""))
    });
    prefix.into_iter().chain(suffix).collect()
}

/// `wildcard_dependencies`: a dependency of a registry's, at any version. `shared` is the table `[workspace.dependencies]`.
fn wildcards(doc: &DeTable<'_>, shared: Option<&DeTable<'_>>, out: &mut Vec<Said>) {
    for (key, value) in dependencies(doc) {
        let own = value.get_ref();
        let from = if inherits(own) { shared.and_then(|s| entry(s, key.get_ref())).map(|(_, v)| v.get_ref()) } else { Some(own) };
        let text = |name: &str| from.and_then(DeValue::as_table).and_then(|t| entry(t, name)).and_then(|(_, v)| v.get_ref().as_str());
        let version = from.and_then(DeValue::as_str).or_else(|| text("version"));
        let elsewhere = text("path").is_some() || text("git").is_some();
        if !elsewhere && version.is_some_and(|version| matches!(version.trim(), "*" | "x" | "X")) {
            let name = text("package").unwrap_or(key.get_ref());
            out.push(Said {
                lint: Lint::WildcardDependencies,
                at: key.span().start,
                message: format!("wildcard dependency for `{name}`"),
                help: None,
                unpublished: false,
            });
        }
    }
}

/// What clippy says of the workspace with these `manifests`, each by its directory, and the one in `root` with its root's: each once, with
/// its directory. `first` is that of cargo's first package.
fn of_workspace<'a>(manifests: &'a BTreeMap<PathBuf, String>, root: &Path, first: Option<&Path>) -> Vec<(&'a Path, Said)> {
    let parsed = |text: &'a String| DeTable::parse(text).ok();
    let of_root = manifests.get(root).and_then(parsed);
    let workspace = of_root.as_ref().and_then(|doc| table(doc.get_ref(), "workspace"));
    let [package, shared] = ["package", "dependencies"].map(|key| workspace.and_then(|w| table(w, key)));
    let mut all = Vec::new();
    for (dir, text) in manifests {
        let Some(doc) = parsed(text) else { continue };
        let doc = doc.get_ref();
        // A workspace's root with no package is none of cargo's packages.
        if entry(doc, "package").is_none() {
            continue;
        }
        let mut said = Vec::new();
        common(doc, package, &mut said);
        features(doc, &mut said);
        if first == Some(dir) {
            wildcards(doc, shared, &mut said);
        }
        all.extend(said.into_iter().map(|said| (dir.as_path(), said)));
    }
    let mut seen = BTreeSet::new();
    all.retain(|(_, said)| seen.insert(said.message.clone()));
    all
}

/// Add to `findings`, which are in the order of their paths and places, those of the members' manifests. `packages` are the ones that are linted,
/// `attrs` what the files read set for the whole of themselves, and `levels` has those of each crate for a lint.
pub(crate) fn add(
    source: &Whole<'_>,
    findings: &mut Vec<(String, Finding)>,
    packages: &[Package<'_>],
    attrs: &[&String],
    levels: impl Fn(Lint) -> Vec<(Config, bool)>,
) {
    let may =
        |lint: Lint, config: &Config| [false, true].iter().any(|&host| config.for_crate(host).may_report(lint, attrs.iter().copied()));
    let on: Vec<Lint> = LINTS.into_iter().filter(|&lint| packages.iter().any(|(_, config)| may(lint, config))).collect();
    if on.is_empty() {
        return;
    }
    let root = source.root();
    let read = |dir: &PathBuf| Some((dir.clone(), source.text(&dir.join("Cargo.toml"))?));
    let manifests: BTreeMap<PathBuf, String> = source.members.dirs().iter().filter_map(read).collect();
    let said = metered("cargo_metadata", || {
        let mut said = of_workspace(&manifests, root, source.members.first(source).as_deref());
        let of_unpublished = packages.iter().any(|(_, config)| config.items.cargo_ignore_publish);
        said.retain(|(_, said)| on.contains(&said.lint) && (of_unpublished || !said.unpublished));
        for (_, said) in &said {
            crate::work::found(said.lint);
        }
        said
    });
    for lint in on {
        let of_it: Vec<_> = said.iter().filter(|(_, said)| said.lint == lint).collect();
        if of_it.is_empty() {
            continue;
        }
        // Once for each level, as clippy prints them for each crate that it compiles.
        let mut at_level = BTreeMap::new();
        for (config, test) in levels(lint) {
            let ItemOptions { cargo_ignore_publish, .. } = config.items;
            for level in config.levels_at(lint, &[test], &[], &[]) {
                *at_level.entry(level).or_insert(false) |= cargo_ignore_publish;
            }
        }
        for (level, ignore_publish) in at_level {
            for (dir, said) in of_it.iter().filter(|(_, said)| ignore_publish || !said.unpublished) {
                let path = dir.join("Cargo.toml");
                let (line, column) = cargo_lints::position(&manifests[*dir], said.at);
                let finding = Finding {
                    lint,
                    level,
                    line,
                    column,
                    message: said.message.clone(),
                    suggestion: Suggestion::said(said.help.iter().cloned().map(Into::into).collect()),
                };
                findings.push((path.strip_prefix(root).unwrap_or(&path).to_string_lossy().into_owned(), finding));
            }
        }
    }
    findings.sort_by(|(a, f), (b, g)| (Path::new(a), f.line, f.column).cmp(&(Path::new(b), g.line, g.column)));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What is said of one package that is its own workspace, with the line.
    fn said(text: &str) -> Vec<(u32, String)> {
        let manifests = BTreeMap::from([(PathBuf::new(), text.to_string())]);
        let found = of_workspace(&manifests, Path::new(""), Some(Path::new("")));
        found.into_iter().map(|(_, s)| (cargo_lints::position(text, s.at).0, s.message)).collect()
    }

    /// The findings of `lint` alone.
    fn of(lint: Lint, text: &str) -> Vec<(usize, String, bool)> {
        let manifests = BTreeMap::from([(PathBuf::new(), text.to_string())]);
        let found = of_workspace(&manifests, Path::new(""), Some(Path::new("")));
        found.into_iter().filter(|(_, s)| s.lint == lint).map(|(_, s)| (s.at, s.message, s.unpublished)).collect()
    }

    const WHOLE: &str = "[package]\nname = \"a\"\nversion = \"0.1.0\"\ndescription = \"d\"\nlicense = \"MIT\"\nrepository = \"r\"\nkeywords = [\"k\"]\ncategories = [\"c\"]\n";

    #[test]
    fn a_field_that_is_missing_is_at_the_package_and_an_empty_one_where_it_is() {
        assert_eq!(said(WHOLE), []);
        let text = WHOLE.replace("\"d\"", "\"\"").replace("license = \"MIT\"\n", "").replace("[\"k\"]", "[\"\"]");
        let missing = |what: &str| format!("package `a` is missing `{what}` metadata");
        let want = [(4, "package.description"), (1, "either package.license or package.license_file"), (6, "package.keywords")];
        assert_eq!(said(&text), want.map(|(line, what)| (line, missing(what))));
        assert_eq!(said(&WHOLE.replace("license = \"MIT\"", "license-file = \"L\"")), []);
    }

    // Each is what `cargo metadata` of cargo 1.100.1 says of `publish` (2027-01-01).
    #[test]
    fn a_package_that_is_not_published_is_told_apart() {
        for (more, unpublished) in [
            ("version = \"1.0.0\"\n", false),
            ("version = \"1.0.0\"\npublish = true\n", false),
            ("version = \"1.0.0\"\npublish = [\"r\"]\n", false),
            ("version = \"1.0.0\"\npublish = false\n", true),
            ("version = \"1.0.0\"\npublish = []\n", true),
            ("version = \"1.0.0\"\npublish.workspace = true\n[workspace.package]\npublish = false\n", true),
            ("", true),
        ] {
            let found = of(Lint::CargoCommonMetadata, &format!("[package]\nname = \"a\"\n{more}"));
            assert!(found.len() == 5 && found.iter().all(|(.., u)| *u == unpublished), "{more}: {found:?}");
        }
    }

    #[test]
    fn a_field_may_be_the_workspaces() {
        let text = WHOLE.replace("keywords = [\"k\"]", "keywords.workspace = true");
        assert_eq!(said(&format!("{text}[workspace.package]\nkeywords = [\"k\"]\n")), []);
        assert_eq!(said(&format!("{text}[workspace.package]\nkeywords = []\n")).len(), 1);
    }

    #[test]
    fn a_feature_has_what_its_ends_say() {
        let names = |name: &str| feature(name, 0).into_iter().map(|s| (s.lint, s.help.unwrap_or_default())).collect::<Vec<_>>();
        let renamed = |to: &str| format!("consider renaming the feature to \"{to}\"");
        let negative = |to: &str| (Lint::NegativeFeatureNames, renamed(to) + ", but make sure the feature adds functionality");
        let redundant = |to: &str| (Lint::RedundantFeatureNames, renamed(to));
        assert_eq!(names("no-std"), [negative("std")]);
        assert_eq!(names("not_a"), [negative("a")]);
        assert_eq!(names("with-a"), [redundant("a")]);
        assert_eq!(names("a_support"), [redundant("a")]);
        assert_eq!(names("no-a-support"), [negative("a-support"), redundant("no-a")]);
        for other in ["no-", "_support", "north", "nostd", "user", "default", "without-a"] {
            assert_eq!(names(other), [], "{other}");
        }
    }

    #[test]
    fn an_optional_dependency_is_a_feature_unless_one_asks_for_it() {
        let text = "[package]\nname = \"a\"\n[dependencies]\nno-a = { version = \"1\", optional = true }\nno-b = \"1\"\nuse-c = { version = \"1\", optional = true }\n[features]\nf = [\"dep:use-c\"]\n";
        assert_eq!(of(Lint::NegativeFeatureNames, text).len(), 1);
        assert_eq!(of(Lint::RedundantFeatureNames, text), []);
    }

    #[test]
    fn a_wildcard_is_a_registrys_dependency_at_any_version() {
        let text = "[package]\nname = \"a\"\n[workspace.dependencies]\ng = \"*\"\nh = { version = \"*\", path = \"h\" }\n\
                    [dependencies]\na = \"*\"\nb = { version = \" x \", package = \"bb\" }\nc = { version = \"*\", path = \"c\" }\nd = { version = \"*\", git = \"d\" }\ne = \">=0\"\nf = \"1.*\"\ng.workspace = true\nh.workspace = true\n\
                    [dev-dependencies]\na = \"*\"\n[target.'cfg(unix)'.build-dependencies]\ni = \"X\"\n";
        let found: BTreeSet<String> = of(Lint::WildcardDependencies, text).into_iter().map(|(_, message, _)| message).collect();
        assert_eq!(found, ["a", "bb", "g", "i"].map(|name| format!("wildcard dependency for `{name}`")).into());
    }
}
