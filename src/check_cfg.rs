//! Which names a package's `cfg`s may have, and which values: what cargo and rustc go by for `unexpected_cfgs`
//! ([`crate::syntax::unexpected_cfgs`]).
//!
//! rustc knows some by itself ([`OF_RUSTC`]). Cargo adds `docsrs`, `test` and the package's features, what `check-cfg` in the lint's entry in
//! `[lints.rust]` has, and what the package's build script prints. A `--check-cfg` in a `rustflags` adds more; a `--cfg` there doesn't, as rustc
//! warns of a name that it sets all the same.
//!
//! nagz runs no build script: it reads what one prints as `cargo::rustc-check-cfg=..` in a string ([`CheckCfg::script`]). Where the script may
//! say more than that, any name may be expected, and only a feature is judged ([`CheckCfg::open`]).

use crate::builds::Features;
use crate::cfg::{self, ANY_NAME, split};
use crate::files::{Files, normalize};
use crate::targets::scripts;
use crate::{manifest, nesting};
use ra_ap_syntax::ast::{self, AstNode};
use ra_ap_syntax::{NodeOrToken, SyntaxKind, SyntaxToken};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::OnceLock;
use toml::Table;

/// What `rustc --print check-cfg` 1.100.1 says, made by `scripts/check-cfg.sh`.
const OF_RUSTC: &str = include_str!("check-cfg-of-rustc.txt");

/// In a package's features, begins what a `--check-cfg` of rustc's declares.
const FLAG: &str = "cfg:check=";

/// [`FLAG`] for the flag's argument `spec`.
pub(crate) fn by_flag(spec: &str) -> String {
    format!("{FLAG}{spec}")
}

/// The values that a name may have, `None` for the name alone.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Values {
    Any,
    These(BTreeSet<Option<String>>),
}

impl Values {
    fn has(&self, value: Option<&str>) -> bool {
        match self {
            Values::Any => true,
            Values::These(values) => values.iter().any(|v| v.as_deref() == value),
        }
    }
}

/// What rustc says of a name with a value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unexpected {
    Name,
    Value,
}

/// What a package expects beside what rustc does.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct CheckCfg {
    names: BTreeMap<String, Values>,
    /// A `cfg(any())` takes every name.
    any_name: bool,
    /// Something that nagz can't read may declare more.
    open: bool,
    /// And more features among them.
    open_features: bool,
    /// The names that a build script sets, or `None` in it for one that isn't known.
    set: BTreeSet<Option<String>>,
}

impl CheckCfg {
    /// Of the package with the manifest `doc`, the `[lints]` or `[workspace.lints]` that it has, the texts of its build `scripts`, `None`
    /// for one that can't be read, and `on`, what else may set a name in it.
    pub(crate) fn of(doc: &Table, lints: Option<&Table>, scripts: &[Option<String>], on: &Features) -> CheckCfg {
        let mut out = CheckCfg::default();
        for name in ["docsrs", "test"] {
            out.declare(name, &Values::These(BTreeSet::from([None])));
        }
        out.declare("feature", &Values::These(features(doc).into_iter().map(Some).collect()));
        let listed = lints.and_then(|l| l.get("rust")?.get("unexpected_cfgs")?.get("check-cfg")?.as_array());
        let listed = listed.into_iter().flatten().filter_map(toml::Value::as_str);
        for spec in listed.chain(on.iter().filter_map(|name| name.strip_prefix(FLAG))) {
            if out.add(spec).is_none() {
                out.unread();
            }
        }
        // With a build script, that is what the name says.
        if scripts.is_empty() && on.contains(ANY_NAME) {
            out.unread();
        }
        // What a crate that the script calls prints isn't seen.
        out.open |= !scripts.is_empty() && manifest::dependency_tables(doc).any(|(kind, _, _)| kind.build);
        for script in scripts {
            match script {
                Some(text) => out.script(text),
                None => out.unread(),
            }
        }
        out
    }

    /// [`CheckCfg::of`] the package in the directory `dir` of `files`, whose build scripts are read there.
    pub(crate) fn in_tree(dir: &Path, doc: &Table, lints: Option<&Table>, on: &Features, files: &dyn Files) -> CheckCfg {
        let scripts = scripts(doc).into_iter().map(|path| normalize(&dir.join(path), files)).filter(|path| files.has(path));
        let texts: Vec<Option<String>> = scripts.map(|path| files.text(&path)).collect();
        CheckCfg::of(doc, lints, &texts, on)
    }

    fn unread(&mut self) {
        self.open = true;
        self.open_features = true;
    }

    fn declare(&mut self, name: &str, values: &Values) {
        match (self.names.get_mut(name), values) {
            (Some(Values::Any), _) => {}
            (Some(Values::These(known)), Values::These(more)) => known.extend(more.iter().cloned()),
            _ => drop(self.names.insert(name.to_string(), values.clone())),
        }
    }

    /// Take the argument of a `--check-cfg`: `cfg(name, values("a", none()))`. `None` when it isn't one, which rustc refuses.
    fn add(&mut self, spec: &str) -> Option<()> {
        let inside = |text: &'_ str, name: &str| -> Option<String> {
            Some(text.trim().strip_prefix(name)?.trim_start().strip_prefix('(')?.strip_suffix(')')?.trim().to_string())
        };
        let (mut names, mut values, mut any) = (Vec::new(), None, false);
        for part in split(&inside(spec, "cfg")?).into_iter().map(str::trim).filter(|part| !part.is_empty()) {
            if let Some(list) = inside(part, "values") {
                let mut these = BTreeSet::new();
                for value in split(&list).into_iter().map(str::trim).filter(|value| !value.is_empty()) {
                    if inside(value, "any").is_some() {
                        values = Some(Values::Any);
                    } else if inside(value, "none").is_some() {
                        these.insert(None);
                    } else {
                        these.insert(Some(cfg::string(value)?));
                    }
                }
                values.get_or_insert(Values::These(these));
            } else if inside(part, "any").is_some() {
                any = true;
            } else if !part.contains('=') && cfg::is_read(part) {
                names.push(part.strip_prefix("r#").unwrap_or(part).to_string());
            } else {
                return None;
            }
        }
        self.any_name |= any;
        let values = values.unwrap_or_else(|| Values::These(BTreeSet::from([None])));
        for name in &names {
            self.declare(name, &values);
        }
        Some(())
    }

    /// Take what the build script `text` prints, as far as it stands in its strings: one that puts such a line together, that has other
    /// files or that writes to its output in another way may declare more.
    fn script(&mut self, text: &str) {
        let Some(file) = nesting::tree(text) else { return self.unread() };
        for node in file.syntax().descendants() {
            let other = ast::Module::cast(node.clone()).is_some_and(|m| m.item_list().is_none());
            let includes = || ast::MacroCall::cast(node.clone()).and_then(|m| m.path()).is_some_and(|p| p.syntax().text() == "include");
            self.open |= other || includes();
        }
        for token in file.syntax().descendants_with_tokens().filter_map(NodeOrToken::into_token) {
            match token.kind() {
                SyntaxKind::IDENT if token.text() == "stdout" => self.open = true,
                SyntaxKind::STRING => match cfg::string(token.text()) {
                    Some(value) => self.printed(&value, &token),
                    None if token.text().contains("cfg") => self.unread(),
                    None => {}
                },
                _ => {}
            }
        }
    }

    /// Take a string of a build script, `token`, that says `value`.
    fn printed(&mut self, value: &str, token: &SyntaxToken) {
        // A place for an argument, and not a brace.
        let has_hole = |text: &str| text.replace("{{", "").contains('{');
        self.open_features |= value == "feature" || (value.contains("cfg(feature") && has_hole(value));
        for line in value.lines().map(str::trim) {
            if let Some(cfg) = ["cargo::rustc-cfg=", "cargo:rustc-cfg="].iter().find_map(|start| line.strip_prefix(start)) {
                let name = cfg.split('=').next().unwrap_or(cfg).trim();
                self.set.insert((!has_hole(name)).then(|| name.to_string()));
            }
            let spec = ["cargo::rustc-check-cfg=", "cargo:rustc-check-cfg="].iter().find_map(|start| line.strip_prefix(start));
            let is_read = match spec {
                Some(spec) => !has_hole(spec) && self.add(spec).is_some(),
                None if line.contains("check-cfg") => false,
                // `cargo::{key}={value}`, or a whole line from elsewhere.
                None if line.starts_with("cargo:") => !line.split('=').next().is_some_and(has_hole),
                None => !(line.starts_with('{') && has_hole(line) && is_printed(token)),
            };
            self.open |= !is_read;
        }
    }

    /// What rustc has against `name = "value"` in a `cfg`, or `name` alone. Nothing where that isn't known.
    pub(crate) fn unexpected(&self, name: &str, value: Option<&str>) -> Option<Unexpected> {
        let known = [self.names.get(name), of_rustc().get(name)];
        if known.iter().all(Option::is_none) {
            return (!self.any_name && !self.open).then_some(Unexpected::Name);
        }
        let open = if name == "feature" { self.open_features } else { self.open };
        (!open && !known.into_iter().flatten().any(|values| values.has(value))).then_some(Unexpected::Value)
    }
}

impl CheckCfg {
    /// Is `name = "value"`, or `name` alone, off in every build because nothing declares it? Not where a build script or a flag in `on` sets
    /// it all the same.
    pub(crate) fn is_off(&self, name: &str, value: Option<&str>, on: &Features) -> bool {
        let is_set = self.set.contains(&None) || self.set.contains(&Some(name.to_string())) || on.contains(&cfg::of_cfg(name));
        !is_set && self.unexpected(name, value).is_some()
    }
}

/// Is the string `token` directly in a macro that prints?
fn is_printed(token: &SyntaxToken) -> bool {
    let call = token.parent().and_then(|tree| tree.parent()).and_then(ast::MacroCall::cast);
    let name = call.and_then(|c| c.path()?.segment()?.name_ref());
    name.is_some_and(|name| matches!(name.text(), "print" | "println" | "write" | "writeln"))
}

/// The features of the package with the manifest `doc`: those that it lists, and one for each optional dependency that none of them names
/// with a `dep:`.
fn features(doc: &Table) -> BTreeSet<String> {
    let listed = doc.get("features").and_then(toml::Value::as_table);
    let asked = listed.into_iter().flat_map(Table::values).filter_map(toml::Value::as_array).flatten().filter_map(toml::Value::as_str);
    let by_dep: BTreeSet<&str> = asked.filter_map(|name| name.strip_prefix("dep:")).collect();
    let optional = manifest::dependency_tables(doc)
        .filter(|(_, key, own)| own.get("optional").and_then(toml::Value::as_bool) == Some(true) && !by_dep.contains(key))
        .map(|(_, key, _)| key.to_string());
    listed.into_iter().flat_map(Table::keys).cloned().chain(optional).collect()
}

/// The names that rustc has by itself.
fn of_rustc() -> &'static BTreeMap<String, Values> {
    static NAMES: OnceLock<CheckCfg> = OnceLock::new();
    let read = || {
        let mut out = CheckCfg::default();
        for spec in OF_RUSTC.lines().filter(|line| !line.starts_with('#')) {
            let _ = out.add(spec);
        }
        out
    };
    &NAMES.get_or_init(read).names
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What is unexpected of `names` (`a` or `a=x`) in a package with this manifest, these scripts and `on`.
    fn unexpected(manifest: &str, scripts: &[&str], on: &[&str], names: &str) -> String {
        let doc: Table = manifest.parse().expect("a manifest");
        let on: Features = on.iter().map(|name| (*name).to_string()).collect();
        let scripts: Vec<Option<String>> = scripts.iter().map(|text| Some((*text).to_string())).collect();
        let check = CheckCfg::of(&doc, doc.get("lints").and_then(toml::Value::as_table), &scripts, &on);
        let is_odd = |name: &&str| {
            let (name, value) = name.split_once('=').map_or((*name, None), |(name, value)| (name, Some(value)));
            check.unexpected(name, value).is_some()
        };
        names.split(' ').filter(is_odd).collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn rustc_and_cargo_declare_some_names() {
        let names = "unix unix=x windows docsrs test clippy miri target_os=linux target_os=linus target_os target_env= target_feature=avx2 loom panic=abort";
        assert_eq!(unexpected("", &[], &[], names), "unix=x target_os=linus target_os loom");
    }

    #[test]
    fn a_feature_is_a_listed_one_or_an_optional_dependency() {
        let manifest = "[features]\na = [\"dep:hidden\"]\n[dependencies]\nshown = { version = \"1\", optional = true }\nplain = \"1\"\n\
                        [target.'cfg(unix)'.dependencies]\nhidden = { version = \"1\", optional = true }\n";
        let names = "feature=a feature=shown feature=plain feature=hidden feature=default feature";
        assert_eq!(unexpected(manifest, &[], &[], names), "feature=plain feature=hidden feature=default feature");
    }

    #[test]
    fn the_manifest_and_the_flags_declare_more() {
        let lints = |list: &str| format!("[lints.rust]\nunexpected_cfgs = {{ level = \"warn\", check-cfg = [{list}] }}\n");
        for (list, want) in [
            ("", "a a=x b"),
            ("'cfg(a)'", "a=x b"),
            ("'cfg(a, b, values(\"x\", none()))'", ""),
            ("'cfg( a , values( \"x\" , ) )'", "a b"),
            ("'cfg(a, values(any()))'", "b"),
            ("'cfg(a, values())'", "a a=x b"),
            ("'cfg(a)', 'cfg(a, values(\"x\"))'", "b"),
            ("'cfg(any())'", ""),
            // rustc refuses it.
            ("'a'", ""),
        ] {
            assert_eq!(unexpected(&lints(list), &[], &[], "a a=x b"), want, "{list}");
        }
        assert_eq!(unexpected("", &[], &["cfg:check=cfg(a)", "cfg:b"], "a a=x b"), "a=x b");
        // A wrapper of rustc's, or a configuration that can't be read.
        assert_eq!(unexpected("", &[], &[ANY_NAME], "a feature=x"), "");
    }

    #[test]
    fn a_build_script_declares_what_it_prints() {
        for (body, want) in [
            ("println!(\"cargo::rustc-check-cfg=cfg(a)\");", "b feature=x"),
            ("println!(\"cargo:rustc-check-cfg=cfg(a, values(\\\"x\\\", none()))\");", "b feature=x"),
            ("println!(r#\"cargo::rustc-check-cfg=cfg(a, values(none(), \"x\"))\"#);", "b feature=x"),
            ("println!(\"cargo::rustc-cfg=a\\ncargo::rustc-check-cfg=cfg(a, b)\");", "feature=x"),
            ("println!(\"cargo::rustc-link-lib={name}\");", "a b feature=x"),
            ("let path = format!(\"{}/a.rs\", dir);", "a b feature=x"),
            // cargo::rustc-check-cfg=cfg(a) in a comment.
            ("// cargo::rustc-check-cfg=cfg(a)", "a b feature=x"),
            // Any name may be declared.
            ("println!(\"cargo::rustc-check-cfg=cfg({name})\");", "feature=x"),
            ("println!(\"cargo::{key}={value}\");", "feature=x"),
            ("println!(\"{line}\");", "feature=x"),
            ("say(\"rustc-check-cfg\", \"cfg(a)\");", "feature=x"),
            ("std::io::stdout().write_all(line);", "feature=x"),
            ("include!(\"other.rs\");", "feature=x"),
            // And any feature.
            ("println!(\"cargo::rustc-check-cfg=cfg(feature, values(\\\"{f}\\\"))\");", ""),
            ("println!(\"cargo::rustc-check-cfg=cfg(feature, values(\\\"x\\\"))\");", "a b"),
        ] {
            assert_eq!(unexpected("", &[&format!("fn main() {{ {body} }}")], &[ANY_NAME], "a b feature=x"), want, "{body}");
        }
        assert_eq!(unexpected("", &["mod other; fn main() {}"], &[], "a feature=x"), "feature=x");
        let depends = "[build-dependencies]\nautocfg = \"1\"\n";
        assert_eq!(unexpected(depends, &["fn main() {}"], &[], "a feature=x"), "feature=x");
        assert_eq!(unexpected(depends, &[], &[], "a feature=x"), "a feature=x");
    }

    #[test]
    fn a_name_that_is_set_and_not_declared_is_on() {
        let off = |script: &str, on: &[&str]| {
            let on: Features = on.iter().map(|name| (*name).to_string()).collect();
            let check = CheckCfg::of(&Table::new(), None, &[Some(script.to_string())], &on);
            assert_eq!(check.unexpected("a", None), Some(Unexpected::Name));
            check.is_off("a", None, &on)
        };
        assert!(off("fn main() {}", &[]));
        assert!(off("fn main() { println!(\"cargo::rustc-cfg=b\"); }", &["cfg:b"]));
        assert!(!off("fn main() { println!(\"cargo::rustc-cfg=a\"); }", &[]));
        assert!(!off("fn main() { println!(\"cargo:rustc-cfg={name}\"); }", &[]));
        assert!(!off("fn main() {}", &["cfg:a"]));
    }

    /// The list of rustc's own names is that of the rustc here.
    #[test]
    fn the_names_that_rustc_has_are_those_in_the_file() {
        let mut rustc = std::process::Command::new("rustc");
        rustc.args(["-Zunstable-options", "--print=check-cfg", "--check-cfg=cfg()", "-"]).env("RUSTC_BOOTSTRAP", "1");
        let out = rustc.stdin(std::process::Stdio::null()).output().expect("rustc runs");
        let said = String::from_utf8(out.stdout).expect("rustc prints text");
        let listed: Vec<&str> = OF_RUSTC.lines().filter(|line| !line.starts_with('#')).collect();
        assert_eq!(said.lines().collect::<Vec<_>>(), listed, "run scripts/check-cfg.sh");
        assert_eq!(of_rustc().len(), listed.len());
    }
}
