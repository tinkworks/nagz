//! The module tree: what a file inherits from the `mod` declarations that reach it.
//!
//! A file doesn't see the attributes of the file that declares it. rustc does: an
//! `#![allow(..)]` in `a.rs` covers `a/b.rs` after `mod b;`, and `#[cfg(test)] mod b;` makes all
//! of `b` test code. So each package's targets are walked from their roots ([`crate::targets`]), following
//! `mod x;` to `x.rs`, `x/mod.rs` or a `#[path]`, and each file reached gets the attributes above
//! it. Only attributes that change an answer are kept: the lint levels, `cfg_attr` and `cfg(test)`.

use crate::files::Files;
use crate::targets::{Builds, targets};
use ra_ap_syntax::ast::{self, HasAttrs, HasModuleItem, HasName};
use ra_ap_syntax::{AstNode, Edition, NodeOrToken, SourceFile, SyntaxKind};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// What a file inherits from the modules above it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Inherited {
    /// The attributes above the file, outermost first, as `allow(clippy::x)` (no `#`, brackets or
    /// spaces), and `cfg(all(test,..))`. The file's own inner attributes aren't here: the file has those.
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

/// An attribute as `name(args)` with no space, comment, brackets or `#`: `allow(clippy::todo)`. The text of a
/// `reason = ".."` is left out: what it says is for a reader, and it may look like lints.
pub(crate) fn attr_text(attr: &ast::Attr) -> String {
    let mut text = String::new();
    for token in attr.syntax().descendants_with_tokens().filter_map(NodeOrToken::into_token) {
        match token.kind() {
            kind if kind.is_trivia() => {}
            SyntaxKind::STRING if text.ends_with("reason=") => text.push_str("\"\""),
            _ => text.push_str(token.text()),
        }
    }
    let body = text.trim_start_matches('#').trim_start_matches('!');
    body.strip_prefix('[').and_then(|b| b.strip_suffix(']')).unwrap_or(body).to_string()
}

/// The attributes worth handing down, and whether one of them is `cfg(test)`. Another `cfg` with `test` in it says which
/// builds have the file.
fn kept(attrs: impl Iterator<Item = ast::Attr>, out: &mut Inherited) {
    for attr in attrs {
        let text = attr_text(&attr);
        if text == "cfg(test)" {
            out.test = true;
        } else if (text.starts_with("cfg(") && text.contains("test"))
            || ["allow(", "expect(", "warn(", "deny(", "forbid(", "cfg_attr("].iter().any(|k| text.starts_with(k))
        {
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

/// `a/b/../c` as `a/c`: a `#[path]` may climb, and a tree's paths don't.
pub(crate) fn normalize(path: &Path) -> PathBuf {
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

/// A file as one `mod`, or one target whose root it is, has it: clippy lints it once for each.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct View {
    pub(crate) above: Inherited,
    pub(crate) builds: Builds,
    /// How many of the first in `above` are the crate root's; `None` for the root itself.
    pub(crate) of_root: Option<usize>,
}

/// More ways to inherit than this are too many to lint one file for. No package written by hand comes near it, and
/// without an end, modules that load each other twice by `#[path]` would double them at each step.
const MOST_VIEWS: usize = 64;

/// For each file that a target's crate has, what it inherits, once for each way that differs.
#[derive(Debug, Default)]
pub struct ModTree {
    files: HashMap<PathBuf, Vec<View>>,
}

impl ModTree {
    /// Walk every package in `packages` (directories with a `Cargo.toml`) from its targets'
    /// roots, reading each file's [`Summary`] from `summaries`. No file is read: a file with no
    /// summary declares nothing.
    #[must_use]
    pub fn walk<'a>(packages: impl IntoIterator<Item = &'a Path>, summaries: &HashMap<PathBuf, Summary>, files: &dyn Files) -> ModTree {
        let mut tree = ModTree::default();
        for package in packages {
            for target in targets(package, files) {
                let start = Inherited { attrs: Vec::new(), test: target.test };
                tree.file(
                    &target.root,
                    true,
                    View { above: start, builds: target.builds, of_root: None },
                    summaries,
                    files,
                    &mut Vec::new(),
                );
            }
        }
        tree
    }

    /// What `file` inherits, once for each crate and `mod` that has it when they differ; none when no target's crate
    /// has it.
    pub(crate) fn views(&self, file: &Path) -> &[View] {
        self.files.get(file).map_or(&[], Vec::as_slice)
    }

    /// `file`, as `view` has it. `root` says its modules live beside it, as a crate root's, a `mod.rs`'s or a
    /// `#[path]` file's do. `around` are the files that this one is in.
    fn file(
        &mut self,
        file: &Path,
        root: bool,
        view: View,
        summaries: &HashMap<PathBuf, Summary>,
        files: &dyn Files,
        around: &mut Vec<PathBuf>,
    ) {
        // rustc refuses a file that loads itself; real module trees are far shallower than the limit.
        if around.len() > 64 || around.iter().any(|f| f == file) {
            return;
        }
        let known = self.files.entry(file.to_path_buf()).or_default();
        if known.len() >= MOST_VIEWS || known.contains(&view) {
            return;
        }
        known.push(view.clone());
        let Some(summary) = summaries.get(file) else { return };
        let View { above: mut here, builds, of_root } = view;
        here.attrs.extend(summary.inner.attrs.iter().cloned());
        let of_root = of_root.or(Some(here.attrs.len()));
        here.test |= summary.inner.test;
        let dir = file.parent().unwrap_or(Path::new(""));
        around.push(file.to_path_buf());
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
            let mut inherited = here.clone();
            inherited.attrs.extend(decl.above.attrs.iter().cloned());
            inherited.test |= decl.above.test;
            self.file(&child, decl.path.is_some(), View { above: inherited, builds, of_root }, summaries, files, around);
        }
        around.pop();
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
    fn an_attribute_s_text_has_no_comment_and_no_reason() {
        let got = attrs_of(
            "#![allow(a /*, b, */, // c\n d, reason = \"e, f) g\")]\n#![warn(a, reason = r#\"b, \" c\"#)]\n#![cfg_attr(feature = \"a b\", deny(c))]\n",
        );
        assert_eq!(got.attrs, ["allow(a,d,reason=\"\")", "warn(a,reason=\"\")", "cfg_attr(feature=\"a b\",deny(c))"]);
    }

    /// Files that load the next one twice, each time with another attribute.
    #[test]
    fn a_file_has_an_end_to_the_ways_it_inherits() {
        let twice = |i: usize| {
            format!(
                "#[allow(a{i})]\n#[path = \"{}.rs\"]\nmod a;\n#[path = \"{}.rs\"]\nmod b;\n#[path = \"lib.rs\"]\nmod c;\n",
                i + 1,
                i + 1
            )
        };
        let named = (0..60).map(|i| (PathBuf::from(if i == 0 { "src/lib.rs".into() } else { format!("src/{i}.rs") }), twice(i)));
        let texts: HashMap<PathBuf, String> =
            named.chain([(PathBuf::from("Cargo.toml"), "[package]\nname = \"a\"\n".to_string())]).collect();
        let files = crate::Memory::new(texts.iter().map(|(p, t)| (p.clone(), t.as_bytes().to_vec())));
        let summaries = texts.iter().map(|(p, t)| (p.clone(), summarize(t))).collect();
        let tree = ModTree::walk([Path::new("")], &summaries, &files);
        let count = |file: &str| tree.views(Path::new(file)).len();
        assert_eq!((count("src/lib.rs"), count("src/1.rs"), count("src/4.rs")), (1, 2, 16));
        assert_eq!(count("src/59.rs"), MOST_VIEWS);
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
