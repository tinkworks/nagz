//! The flags cargo gives rustdoc and rustc: `CARGO_ENCODED_RUSTDOCFLAGS`, else `RUSTDOCFLAGS`, else `target.*.rustdocflags`,
//! else `build.rustdocflags`, from every `.cargo/config.toml` that holds for the workspace; `rustflags` alike.

use super::Error;
use super::docs::metas;
use super::profile::{ByFlags, Profile};
use ra_ap_cfg::{CfgAtom, CfgOptions};
use ra_ap_hir::Symbol;
use ra_ap_syntax::{AstNode, Edition, ast};
use std::path::{Path, PathBuf};
use std::process::Command;
use toml::{Table, Value};

/// What cargo passes on.
#[derive(Default)]
pub(super) struct Flags {
    pub(super) rustdoc: Vec<String>,
    /// The `cfg`s that only rustc gets, by `rustflags`.
    pub(super) rustc_only: Vec<CfgAtom>,
    pub(super) profile: Profile,
}

/// The flags for a build in `root`.
pub(super) fn flags(root: &Path) -> Result<Flags, Error> {
    let files = files(root)?;
    let env = |name: &str| std::env::var(name).ok();
    let rustdoc = in_env("RUSTDOCFLAGS", env);
    let rustc = in_env("RUSTFLAGS", env);
    let has_target = files.iter().any(|f| f.contains_key("target")) || std::env::vars_os().any(|(k, _)| is_for_target(&k));
    let target = if has_target && (rustdoc.is_none() || rustc.is_none()) { Some(target(root, &files)?) } else { None };
    let or_config = |flags: Option<Vec<String>>, key| flags.map_or_else(|| in_config(&files, key, target.as_ref(), env), Ok);
    let rustdoc = or_config(rustdoc, "rustdocflags")?;
    let rustc = or_config(rustc, "rustflags")?;
    let mut rustc_only = Vec::new();
    let mut by_flags = ByFlags::default();
    if !rustc.is_empty() {
        let without = print_cfg(root, &[])?;
        let with = print_cfg(root, &rustc)?;
        by_flags = ByFlags::of(&rustc, with.contains(&atom("debug_assertions")));
        rustc_only.extend(with.into_iter().filter(|c| !without.contains(c)));
    }
    let set = |key: &str| env(&format!("CARGO_PROFILE_DEV_{key}"));
    let profile = Profile { config: files, assertions: set("DEBUG_ASSERTIONS"), opt_level: set("OPT_LEVEL"), flags: by_flags };
    Ok(Flags { rustdoc, rustc_only, profile })
}

fn is_for_target(name: &std::ffi::OsStr) -> bool {
    name.to_str().is_some_and(|n| n.starts_with("CARGO_TARGET_") && n.ends_with("FLAGS"))
}

/// The flags in the environment variable `name` or its encoded kind.
fn in_env(name: &str, env: impl Fn(&str) -> Option<String>) -> Option<Vec<String>> {
    if let Some(flags) = env(&format!("CARGO_ENCODED_{name}")) {
        return Some(flags.split('\x1f').filter(|f| !f.is_empty()).map(str::to_owned).collect());
    }
    env(name).map(|f| words(&f))
}

fn words(text: &str) -> Vec<String> {
    text.split_whitespace().map(str::to_owned).collect()
}

/// What the build is for.
struct Target {
    triple: String,
    cfg: CfgOptions,
}

fn target(root: &Path, files: &[Table]) -> Result<Target, Error> {
    let set = files.iter().rev().find_map(|f| f.get("build")?.get("target")?.as_str().map(str::to_owned));
    let set = std::env::var("CARGO_BUILD_TARGET").ok().or(set);
    let triple = if let Some(triple) = set {
        triple
    } else {
        let version = rustc(root, &["-vV".to_owned()])?;
        let host = version.lines().find_map(|l| l.strip_prefix("host: "));
        host.ok_or_else(|| Error::Load("rustc -vV names no host".into()))?.to_owned()
    };
    let mut cfg = CfgOptions::default();
    cfg.extend(print_cfg(root, &["--target".to_owned(), triple.clone()])?);
    Ok(Target { triple, cfg })
}

fn rustc(root: &Path, args: &[String]) -> Result<String, Error> {
    let fail = |why: String| Error::Load(format!("rustc {}: {why}", args.join(" ")));
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let out = Command::new(rustc).args(args).current_dir(root).output().map_err(|e| fail(e.to_string()))?;
    if !out.status.success() {
        return Err(fail(String::from_utf8_lossy(&out.stderr).trim().to_owned()));
    }
    String::from_utf8(out.stdout).map_err(|e| fail(e.to_string()))
}

fn print_cfg(root: &Path, flags: &[String]) -> Result<Vec<CfgAtom>, Error> {
    let args: Vec<String> = flags.iter().cloned().chain(["--print".to_owned(), "cfg".to_owned()]).collect();
    Ok(rustc(root, &args)?.lines().map(atom).collect())
}

/// `name` or `key="value"`.
pub(super) fn atom(text: &str) -> CfgAtom {
    match text.split_once('=') {
        Some((key, value)) => CfgAtom::KeyValue { key: Symbol::intern(key.trim()), value: Symbol::intern(value.trim().trim_matches('"')) },
        None => CfgAtom::Flag(Symbol::intern(text.trim())),
    }
}

/// The configuration files cargo reads in `root`, the one that counts most last.
fn files(root: &Path) -> Result<Vec<Table>, Error> {
    let home = std::env::var_os("CARGO_HOME").map(PathBuf::from).or_else(|| Some(std::env::home_dir()?.join(".cargo")));
    let mut dirs: Vec<PathBuf> = root.ancestors().map(|d| d.join(".cargo")).collect();
    dirs.extend(home.filter(|h| !dirs.contains(h)));
    let mut out = Vec::new();
    for dir in dirs.iter().rev() {
        // With both, cargo reads the one without the extension.
        if let Some(path) = ["config", "config.toml"].iter().map(|n| dir.join(n)).find(|p| p.is_file()) {
            read(&path, &mut out, 0)?;
        }
    }
    Ok(out)
}

/// Adds the file at `path`, after those it includes.
fn read(path: &Path, out: &mut Vec<Table>, depth: usize) -> Result<(), Error> {
    let fail = |why: &dyn std::fmt::Display| Error::Load(format!("{}: {why}", path.display()));
    if depth > 16 {
        return Err(fail(&"includes itself"));
    }
    let table: Table = std::fs::read_to_string(path).map_err(|e| fail(&e))?.parse().map_err(|e| fail(&e))?;
    let include = match table.get("include") {
        Some(Value::Array(all)) => all.clone(),
        one => one.cloned().into_iter().collect(),
    };
    for include in include {
        let name = include.as_str().or_else(|| include.get("path")?.as_str()).ok_or_else(|| fail(&"an include without a path"))?;
        let included = path.with_file_name(name);
        let optional = include.get("optional").and_then(Value::as_bool).unwrap_or_default();
        if !optional || included.exists() {
            read(&included, out, depth + 1)?;
        }
    }
    out.push(table);
    Ok(())
}

/// `rustflags` or `rustdocflags` as the files have it.
fn in_config(files: &[Table], key: &str, target: Option<&Target>, env: impl Fn(&str) -> Option<String>) -> Result<Vec<String>, Error> {
    let variable = |table: &str| format!("CARGO_{table}_{key}").to_uppercase().replace(['-', '.'], "_");
    if let Some(target) = target {
        let mut names: Vec<&String> = files.iter().filter_map(|f| f.get("target")?.as_table()).flat_map(Table::keys).collect();
        names.sort();
        names.dedup();
        let mut flags = list(files, &["target", &target.triple, key], env(&variable(&format!("target_{}", target.triple))))?;
        for name in names.into_iter().filter(|n| holds(n, &target.cfg)) {
            flags.extend(list(files, &["target", name, key], None)?);
        }
        if !flags.is_empty() {
            return Ok(flags);
        }
    }
    list(files, &["build", key], env(&variable("build")))
}

/// A value of words, or of a list, which cargo puts together from all the files and the environment.
fn list(files: &[Table], path: &[&str], env: Option<String>) -> Result<Vec<String>, Error> {
    let mut out = Vec::new();
    let mut joined = false;
    for file in files {
        let mut value = file.get(path[0]);
        for name in &path[1..] {
            value = value.and_then(|v| v.get(name));
        }
        match value {
            None => {}
            Some(Value::String(s)) => (out, joined) = (words(s), false),
            Some(Value::Array(a)) if a.iter().all(Value::is_str) => {
                joined = true;
                out.extend(a.iter().filter_map(Value::as_str).map(str::to_owned));
            }
            Some(_) => return Err(Error::Load(format!("{} in cargo's configuration isn't a list of strings", path.join(".")))),
        }
    }
    if let Some(env) = env {
        if !joined {
            out.clear();
        }
        out.extend(words(&env));
    }
    Ok(out)
}

/// Whether `cfg(..)`, a name in the `target` table, is true.
fn holds(name: &str, cfg: &CfgOptions) -> bool {
    let Some(predicate) = name.trim().strip_prefix("cfg(").and_then(|n| n.strip_suffix(')')) else { return false };
    let text = format!("#[cfg_attr({predicate}, doc)] struct S;");
    let file = ast::SourceFile::parse(&text, Edition::CURRENT).tree();
    file.syntax().descendants().find_map(ast::Attr::cast).is_some_and(|a| !metas(&a, cfg).is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tables(texts: &[&str]) -> Vec<Table> {
        texts.iter().map(|t| t.parse().expect("TOML")).collect()
    }

    fn mac() -> Target {
        let mut cfg = CfgOptions::default();
        cfg.extend([atom("unix"), atom("target_os=\"macos\"")]);
        Target { triple: "aarch64-apple-darwin".into(), cfg }
    }

    #[test]
    fn puts_the_configuration_together_as_cargo_does() {
        let of = |files: &[&str], target: Option<&Target>, env: &[(&str, &str)]| {
            let env = |name: &str| env.iter().find(|(n, _)| *n == name).map(|(_, v)| (*v).to_owned());
            in_config(&tables(files), "rustdocflags", target, env).expect("flags").join(" ")
        };
        let (far, near) = ("build.rustdocflags = ['a']", "build.rustdocflags = ['b']");
        assert_eq!(of(&[far, near], None, &[]), "a b");
        assert_eq!(of(&["build.rustdocflags = 'a'", "build.rustdocflags = 'b  c'"], None, &[]), "b c");
        assert_eq!(of(&[far], None, &[("CARGO_BUILD_RUSTDOCFLAGS", "e")]), "a e");
        let target = "[target.'cfg(unix)']\nrustdocflags = ['u']\n[target.'cfg(windows)']\nrustdocflags = ['w']\n\
                      [target.'cfg(all(unix, not(target_os = \"linux\")))']\nrustdocflags = ['n']";
        let triple = "target.aarch64-apple-darwin.rustdocflags = ['t']";
        assert_eq!(of(&[far, target, triple], Some(&mac()), &[]), "t n u");
        assert_eq!(of(&[triple], Some(&mac()), &[("CARGO_TARGET_AARCH64_APPLE_DARWIN_RUSTDOCFLAGS", "e")]), "t e");
        assert!(in_config(&tables(&["build.rustdocflags = [1]"]), "rustdocflags", None, |_| None).is_err());
    }

    #[test]
    fn the_environment_comes_first() {
        let env = |pairs: &'static [(&str, &str)]| move |name: &str| pairs.iter().find(|(n, _)| *n == name).map(|(_, v)| (*v).to_owned());
        assert_eq!(in_env("RUSTFLAGS", env(&[])), None);
        assert_eq!(in_env("RUSTFLAGS", env(&[("RUSTFLAGS", "")])), Some(Vec::new()));
        let both = env(&[("RUSTFLAGS", "a"), ("CARGO_ENCODED_RUSTFLAGS", "b c\x1fd")]);
        assert_eq!(in_env("RUSTFLAGS", both), Some(vec!["b c".to_owned(), "d".to_owned()]));
    }
}
