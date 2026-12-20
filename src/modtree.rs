//! The module tree: what a file inherits from the `mod` declarations that reach it.
//!
//! A file doesn't see the attributes of the file that declares it. rustc does: an
//! `#![allow(..)]` in `a.rs` covers `a/b.rs` after `mod b;`, and `#[cfg(test)] mod b;` makes all
//! of `b` test code. So each package's targets are walked from their roots (`src/lib.rs`,
//! `src/main.rs`, `src/bin/*`, `tests/*`, `benches/*`, `examples/*`, `build.rs`), following
//! `mod x;` to `x.rs`, `x/mod.rs` or a `#[path]`, and each file reached gets the attributes above
//! it. Only attributes that change an answer are kept: the lint levels, `cfg_attr` and `cfg(test)`.

use crate::files::Files;
use ra_ap_syntax::ast::{self, HasAttrs, HasModuleItem, HasName};
use ra_ap_syntax::{AstNode, Edition, SourceFile};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// What a file inherits from the modules above it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Inherited {
    /// The attributes above the file, outermost first, as `allow(clippy::x)` (no `#`, brackets or
    /// spaces). The file's own inner attributes aren't here: the file has those.
    pub attrs: Vec<String>,
    /// A `#[cfg(test)]` on a module above it: the file is compiled only for tests.
    pub test: bool,
}

impl Inherited {
    /// Whether nothing is inherited.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.attrs.is_empty() && !self.test
    }
}

/// An attribute as `name(args)` with no space, brackets or `#`: `allow(clippy::todo)`.
pub(crate) fn attr_text(attr: &ast::Attr) -> String {
    let text: String = attr.syntax().text().to_string().chars().filter(|c| !c.is_whitespace()).collect();
    let body = text.trim_start_matches('#').trim_start_matches('!');
    body.strip_prefix('[').and_then(|b| b.strip_suffix(']')).unwrap_or(body).to_string()
}

/// The attributes worth handing down, and whether one of them is `cfg(test)`.
fn kept(attrs: impl Iterator<Item = ast::Attr>, out: &mut Inherited) {
    for attr in attrs {
        let text = attr_text(&attr);
        if text == "cfg(test)" {
            out.test = true;
        } else if ["allow(", "expect(", "warn(", "deny(", "forbid(", "cfg_attr("].iter().any(|k| text.starts_with(k)) {
            out.attrs.push(text);
        }
    }
}

/// Does `text` hold `mod name;`, a module in another file? A scan, not a parse: it may say yes
/// for one in a comment or a string, which only costs the parse it was avoiding.
fn declares_file_module(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut from = 0;
    while let Some(found) = text[from..].find("mod ") {
        let start = from + found;
        from = start + 4;
        if start > 0 && (bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'_') {
            continue;
        }
        let rest = text[from..].trim_start();
        let name_len = rest.bytes().take_while(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'#').count();
        if name_len > 0 && rest[name_len..].trim_start().starts_with(';') {
            return true;
        }
    }
    false
}

/// The value of a `#[path = "..."]` attribute.
fn path_attr(module: &ast::Module) -> Option<String> {
    module.attrs().find_map(|a| {
        let text = attr_text(&a);
        let value = text.strip_prefix("path=")?;
        Some(value.trim_matches('"').to_string())
    })
}

/// The roots of a package's targets, and whether each is test code: `src/lib.rs`, `src/main.rs`,
/// `build.rs`, and each `.rs` (or `<dir>/main.rs`) directly in `src/bin`, `tests`, `benches` and
/// `examples`.
fn target_roots(package: &Path, files: &dyn Files) -> Vec<(PathBuf, bool)> {
    let mut roots: Vec<(PathBuf, bool)> =
        ["src/lib.rs", "src/main.rs", "build.rs"].iter().map(|f| (package.join(f), false)).filter(|(p, _)| files.has(p)).collect();
    for (dir, test) in [("src/bin", false), ("tests", true), ("benches", false), ("examples", false)] {
        let dir = package.join(dir);
        for path in files.paths() {
            let Ok(rest) = path.strip_prefix(&dir) else { continue };
            let parts: Vec<_> = rest.components().collect();
            let root = match parts.as_slice() {
                [file] => file.as_os_str().to_string_lossy().ends_with(".rs"),
                [_, main] => main.as_os_str() == "main.rs",
                _ => false,
            };
            if root {
                roots.push((path.clone(), test));
            }
        }
    }
    roots
}

/// `a/b/../c` as `a/c`: a `#[path]` may climb, and a tree's paths don't.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            // A leading `.` stays: a tree listed from `.` names its files `./src/..`.
            std::path::Component::CurDir if !out.as_os_str().is_empty() => {}
            std::path::Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            other => out.push(other),
        }
    }
    out
}

/// One `mod name;` in a file: where it is and what it hands down.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModDecl {
    /// The inline modules around it, outermost first.
    pub inline: Vec<String>,
    pub name: String,
    /// `#[path = ".."]`, if it has one.
    pub path: Option<String>,
    /// The kept attributes of the inline modules around it and of the declaration itself.
    pub above: Inherited,
}

/// What the module tree needs of one file: its kept inner attributes and its `mod name;`s.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Summary {
    pub inner: Inherited,
    pub mods: Vec<ModDecl>,
}

/// The [`Summary`] of a file's text. A file with no `mod name;` needs no parse.
#[must_use]
pub fn summarize(text: &str) -> Summary {
    if !declares_file_module(text) {
        return Summary::default();
    }
    let source = SourceFile::parse(text, Edition::Edition2024).tree();
    let mut summary = Summary::default();
    kept(source.attrs(), &mut summary.inner);
    collect(source.items(), &mut Vec::new(), &Inherited::default(), &mut summary.mods);
    summary
}

fn collect(items: impl Iterator<Item = ast::Item>, inline: &mut Vec<String>, above: &Inherited, out: &mut Vec<ModDecl>) {
    for item in items {
        let ast::Item::Module(module) = item else { continue };
        let Some(name) = module.name().map(|n| n.text().to_string()) else { continue };
        let mut here = above.clone();
        kept(module.attrs(), &mut here);
        if let Some(list) = module.item_list() {
            // An inline module's own `#![..]` sit in its item list.
            kept(list.attrs(), &mut here);
            inline.push(name);
            collect(list.items(), inline, &here, out);
            inline.pop();
        } else {
            out.push(ModDecl { inline: inline.clone(), name, path: path_attr(&module), above: here });
        }
    }
}

/// For each file reached through a `mod`, what it inherits. A file reached twice (two targets
/// share it) keeps the first walk's answer.
#[derive(Debug, Default)]
pub struct ModTree {
    files: HashMap<PathBuf, Inherited>,
}

impl ModTree {
    /// Walk every package in `packages` (directories with a `Cargo.toml`) from its targets'
    /// roots, reading each file's [`Summary`] from `summaries`. No file is read: a file with no
    /// summary declares nothing.
    #[must_use]
    pub fn walk<'a>(packages: impl IntoIterator<Item = &'a Path>, summaries: &HashMap<PathBuf, Summary>, files: &dyn Files) -> ModTree {
        let mut tree = ModTree::default();
        for package in packages {
            for (root, test) in target_roots(package, files) {
                let start = Inherited { attrs: Vec::new(), test };
                tree.file(&root, true, &start, summaries, files, 0);
            }
        }
        tree
    }

    /// What `file` inherits; nothing for a crate root or a file no `mod` reaches.
    #[must_use]
    pub fn get(&self, file: &Path) -> Option<&Inherited> {
        self.files.get(file)
    }

    /// `file`, which inherits `above`. `root` says its modules live beside it, as a crate
    /// root's, a `mod.rs`'s or a `#[path]` file's do.
    fn file(&mut self, file: &Path, root: bool, above: &Inherited, summaries: &HashMap<PathBuf, Summary>, files: &dyn Files, depth: usize) {
        // A `#[path]` cycle would otherwise never end; real module trees are far shallower.
        if depth > 64 {
            return;
        }
        let Some(summary) = summaries.get(file) else { return };
        let mut here = above.clone();
        here.attrs.extend(summary.inner.attrs.iter().cloned());
        here.test |= summary.inner.test;
        let dir = file.parent().unwrap_or(Path::new(""));
        let mod_rs = root || file.file_name().is_some_and(|n| n == "mod.rs");
        // Where `mod x;` looks for x at this file's top level.
        let children = if mod_rs { dir.to_path_buf() } else { dir.join(file.file_stem().unwrap_or_default()) };
        for decl in &summary.mods {
            let nested: PathBuf = decl.inline.iter().fold(children.clone(), |p, m| p.join(m));
            // `#[path]` at the top level is relative to the file's directory; inside inline
            // modules, to their directory.
            let candidates = match &decl.path {
                Some(path) if decl.inline.is_empty() => vec![dir.join(path)],
                Some(path) => vec![nested.join(path)],
                None => vec![nested.join(format!("{}.rs", decl.name)), nested.join(&decl.name).join("mod.rs")],
            };
            let Some(child) = candidates.into_iter().map(|c| normalize(&c)).find(|c| files.has(c)) else { continue };
            if self.files.contains_key(&child) {
                continue;
            }
            let mut inherited = here.clone();
            inherited.attrs.extend(decl.above.attrs.iter().cloned());
            inherited.test |= decl.above.test;
            self.files.insert(child.clone(), inherited.clone());
            self.file(&child, decl.path.is_some(), &inherited, summaries, files, depth + 1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn attrs_of(text: &str) -> Inherited {
        let source = SourceFile::parse(text, Edition::Edition2024).tree();
        let mut out = Inherited::default();
        kept(source.attrs(), &mut out);
        out
    }

    #[test]
    fn keeps_allows_and_cfg_test_and_drops_the_rest() {
        let got = attrs_of("#![allow(clippy::unwrap_used)]\n#![doc = \"x\"]\n#![cfg(test)]\n#![cfg_attr(test, allow(clippy::todo))]\n");
        assert_eq!(got.attrs, ["allow(clippy::unwrap_used)", "cfg_attr(test,allow(clippy::todo))"]);
        assert!(got.test);
    }

    #[test]
    fn the_scan_finds_a_module_in_another_file_and_nothing_else() {
        assert!(declares_file_module("pub mod a;\n"));
        assert!(declares_file_module("#[cfg(test)]\nmod tests ;"));
        assert!(declares_file_module("mod r#type;"));
        assert!(!declares_file_module("mod tests {\n}\n"));
        assert!(!declares_file_module("fn summod a;"));
        assert!(!declares_file_module("let x = 1;"));
    }

    #[test]
    fn normalizing_keeps_a_leading_dot() {
        assert_eq!(normalize(Path::new("./src/a/../b.rs")), Path::new("./src/b.rs"));
        assert_eq!(normalize(Path::new("src/a/../b.rs")), Path::new("src/b.rs"));
    }

    #[test]
    fn nothing_kept_is_empty() {
        assert!(attrs_of("#![doc = \"x\"]\n").is_empty());
    }
}
