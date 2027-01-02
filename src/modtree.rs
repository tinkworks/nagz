//! The module tree: what a file inherits from the `mod` declarations that reach it.
//!
//! A file doesn't see the attributes of the file that declares it. rustc does: an
//! `#![allow(..)]` in `a.rs` covers `a/b.rs` after `mod b;`, and `#[cfg(test)] mod b;` makes all
//! of `b` test code. So each package's targets are walked from their roots ([`crate::targets`]), following
//! `mod x;` to `x.rs`, `x/mod.rs` or a `#[path]`, and each file reached gets the attributes above
//! it. Only attributes that change an answer are kept: the lint levels, `cfg_attr` and `cfg(test)`.

pub(crate) mod plain;

use crate::builds::{Features, NEVER, may_have};
use crate::cfg::Targets;
use crate::config::sets_a_level;
use crate::files::{Files, LONGEST, normalize};
use crate::needed::any_in;
use crate::nesting;
use crate::source::{cfg_attr, head_start, is_cfg_test, is_test_attr, needs_test, predicate};
use crate::syntax::arguments::{self, StdNames};
use crate::targets::{self, Builds};
use crate::trail::{Trail, Weight};
use crate::work::step;
use ra_ap_syntax::ast::{self, HasAttrs, HasModuleItem, HasName, HasVisibility, SourceFile, VisibilityKind};
use ra_ap_syntax::{AstNode, AstToken, Edition, NodeOrToken, SyntaxKind, SyntaxNode, SyntaxToken, TextRange, TextSize};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::path::{Component, Path, PathBuf};

/// What a file inherits from the modules above it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub(crate) struct Inherited {
    /// The attributes above the file, outermost first, as `allow(clippy::x)` (no `#`, brackets or
    /// spaces), and `cfg(all(test,..))`: those that set the level of a lint nagz knows or leave it out of a build. The file's own inner attributes aren't here: the file has those.
    pub(crate) attrs: Trail,
    /// The file is compiled only for tests, where a `cfg_attr(test, ..)` applies: it is an integration test's, or a
    /// module above it has a `#[cfg(..)]` that needs `test`.
    pub(crate) test: bool,
    /// The file is what clippy calls test code, which `allow-unwrap-in-tests` and the like are about: a module above it
    /// has a `#[cfg(test)]` and nothing more in that `cfg`, or its crate is in the workspace's own `tests` directory.
    pub(crate) test_code: bool,
    /// A module above the file has a `#[cfg(test)]` and nothing more in that `cfg`, wherever its crate is.
    pub(crate) cfg_test: bool,
}

impl Inherited {
    /// This, then what `more` adds.
    fn then(&self, more: &Inherited) -> Inherited {
        Inherited {
            attrs: self.attrs.join(&more.attrs),
            test: self.test || more.test,
            test_code: self.test_code || more.test_code,
            cfg_test: self.cfg_test || more.cfg_test,
        }
    }

    /// Whether nothing is inherited.
    #[cfg(test)]
    fn is_empty(&self) -> bool {
        self.attrs.is_empty() && !self.test && !self.test_code
    }
}

/// The text of an attribute or of a part of one, with no space and no comment. The text of a `reason = ".."` is left
/// out: what it says is for a reader, and it may look like lints. Everything that reads what an attribute says reads this.
pub(crate) fn squeeze(node: &SyntaxNode) -> String {
    let mut text = String::new();
    for token in node.descendants_with_tokens().filter_map(NodeOrToken::into_token) {
        if let Some(kept) = kept_token(&token, &text) {
            text.push_str(&kept);
        }
    }
    text
}

/// What `token` adds to the squeezed `text` before it: nothing for a comment or space, an empty string for the string
/// of a `reason`, else the token. The one place that rule is.
fn kept_token<'a>(token: &'a SyntaxToken, text: &str) -> Option<Cow<'a, str>> {
    match token.kind() {
        kind if kind.is_trivia() => None,
        SyntaxKind::STRING if text.ends_with("reason=") => Some(Cow::Borrowed("\"\"")),
        // A raw string with nothing in it to escape is the plain one: one predicate has one spelling.
        SyntaxKind::STRING if token.text().starts_with('r') => {
            let plain = ast::String::cast(token.clone())
                .and_then(|s| s.value().ok().map(Cow::into_owned))
                .filter(|v| !v.contains(['"', '\\']))
                .map(|value| Cow::Owned(format!("\"{value}\"")));
            Some(plain.unwrap_or(Cow::Borrowed(token.text())))
        }
        _ => Some(Cow::Borrowed(token.text())),
    }
}

/// An attribute as `name(args)` with no space, comment, brackets or `#`: `allow(clippy::todo)`. The text of a
/// `reason = ".."` is left out: what it says is for a reader, and it may look like lints.
pub(crate) fn attr_text(attr: &ast::Attr) -> String {
    attr_walk(attr, |_, _| {})
}

/// [`attr_text`], calling `each` with the text of every token it keeps (the `#`, `!` and brackets too) and where that
/// token is in the file.
pub(crate) fn attr_walk(attr: &ast::Attr, mut each: impl FnMut(&str, TextRange)) -> String {
    let mut text = String::new();
    for token in attr.syntax().descendants_with_tokens().filter_map(NodeOrToken::into_token) {
        let Some(kept) = kept_token(&token, &text) else { continue };
        each(&kept, token.text_range());
        text.push_str(&kept);
    }
    let body = text.trim_start_matches('#').trim_start_matches('!');
    let body = body.strip_prefix('[').and_then(|b| b.strip_suffix(']')).unwrap_or(body);
    let body = if body.contains("=(") { Cow::Owned(without_parentheses(body)) } else { Cow::Borrowed(body) };
    if body.starts_with("cfg") && body.contains(",)") { without_last_commas(&body) } else { body.into_owned() }
}

/// `text` with the string of each `name=("value")` out of its parentheses: they are put around the `$p` of an `expr` where a macro writes
/// `#[path = $p]`, and nobody writes them.
fn without_parentheses(text: &str) -> String {
    let (mut out, mut rest) = (String::with_capacity(text.len()), text);
    while let Some(next) = rest.chars().next() {
        let after = if out.ends_with('=') { rest.trim_start_matches('(') } else { rest };
        let depth = rest.len() - after.len();
        let string = if after.starts_with(['"', 'r']) { crate::cfg::literal(after) } else { None };
        let used = match string {
            Some((_, used)) if after[used..].starts_with(&")".repeat(depth)) => {
                out.push_str(&after[..used]);
                depth + used + depth
            }
            _ => {
                out.push(next);
                next.len_utf8()
            }
        };
        rest = &rest[used..];
    }
    out
}

/// The predicate or `cfg_attr` `text` without a comma before a closing parenthesis: rustc takes one, and it says nothing.
fn without_last_commas(text: &str) -> String {
    let (mut out, mut quoted, mut escaped) = (String::with_capacity(text.len()), false, false);
    for c in text.chars() {
        match c {
            _ if std::mem::take(&mut escaped) => {}
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            ')' if !quoted && out.ends_with(',') => drop(out.pop()),
            _ => {}
        }
        out.push(c);
    }
    out
}

/// The attributes worth handing down, and whether one of them is `cfg(test)`. They are those that set the level of a
/// lint that nagz knows, and the `cfg`s that may leave the file out of a build ([`crate::builds`]), a `cfg_attr`'s too:
/// any other would only be one more way to have a file.
#[cfg(test)]
fn kept(attrs: impl Iterator<Item = ast::Attr>, out: &mut Inherited) {
    let texts: Vec<String> = attrs.map(|a| attr_text(&a)).collect();
    kept_texts(&texts, out);
}

/// [`kept`], of attributes as [`attr_text`] writes them.
fn kept_texts(texts: &[String], out: &mut Inherited) {
    let mut more: Vec<String> = Vec::new();
    for text in texts {
        out.test |= needs_test(text);
        out.test_code |= is_test_attr(text);
        out.cfg_test |= is_cfg_test(text);
        if text == "cfg(test)" {
            // Said by `test`.
        } else if let Some(predicate) = text.strip_prefix("cfg(").and_then(|t| t.strip_suffix(')')) {
            if may_leave_out(predicate) && !more.contains(text) && !out.attrs.iter().any(|a| a == text) {
                more.push(text.clone());
            }
        } else if sets_a_level(text) || gives_a_cfg(text) {
            more.push(text.clone());
        }
    }
    out.attrs = out.attrs.then(more);
}

/// Those of `cfgs` that may leave a file out of a build and that none of `attrs` says ([`ModDecl::unsaid`]).
fn unsaid<'a>(cfgs: &[String], attrs: impl Iterator<Item = &'a String>) -> Trail {
    let said: HashSet<&str> = attrs.filter_map(|a| predicate(a)).collect();
    cfgs.iter().filter(|cfg| *cfg != "test" && !said.contains(cfg.as_str()) && may_leave_out(cfg)).cloned().collect()
}

/// Whether `text` is a `cfg_attr` that gives a `cfg`, by itself or in another `cfg_attr`.
fn gives_a_cfg(text: &str) -> bool {
    cfg_attr(text).is_some_and(|(_, given)| given.into_iter().any(|a| predicate(a).is_some() || gives_a_cfg(a)))
}

/// Whether some build may lack what is under the predicate `cfg`: one that every build has says nothing.
fn may_leave_out(cfg: &str) -> bool {
    crate::cfg::known(cfg) != Some(true)
}

/// Does `text` hold `mod name;`, a module in another file? A scan, not a parse: it may say yes
/// for one in a comment or a string, which only costs the parse it was avoiding.
fn declares_file_module(text: &str) -> bool {
    file_modules(text).next().is_some()
}

/// Each place in `text` that [`declares_file_module`] is about.
fn file_modules(text: &str) -> impl Iterator<Item = usize> {
    let bytes = text.as_bytes();
    text.match_indices("mod").map(|(at, _)| at).filter(move |&start| {
        if start > 0 && (bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'_') {
            return false;
        }
        let after = &text[start + 3..];
        let Some(rest) = after_blanks(after) else { return true };
        let name_len = rest.bytes().take_while(|b| b.is_ascii_alphanumeric() || !b.is_ascii() || matches!(b, b'_' | b'#')).count();
        rest.len() < after.len() && name_len > 0 && after_blanks(&rest[name_len..]).is_none_or(|rest| rest.starts_with(';'))
    })
}

/// `text` without the blanks and comments that it starts with, or `None` where they are so long that their end isn't looked for.
fn after_blanks(text: &str) -> Option<&str> {
    // Each of many places in a file may have the same ones after it.
    let near = &text[..text.floor_char_boundary(500)];
    let mut rest = near.trim_start();
    while rest.starts_with("//") || rest.starts_with("/*") {
        let end = if rest.starts_with("//") { "\n" } else { "*/" };
        rest = rest[rest.find(end)? + end.len()..].trim_start();
    }
    // A lone `/` may start one more.
    (rest.len() > 1 || near.len() == text.len()).then(|| &text[near.len() - rest.len()..])
}

/// Whether a `use` in `text` gives `include` another name. In a sentence, no `;` is so near.
fn renames_include(text: &str) -> bool {
    text.match_indices("include as ").any(|(at, found)| {
        let rest = text[at + found.len()..].trim_start();
        let rest = rest.trim_start_matches(|c: char| c == '_' || c.is_alphanumeric()).trim_start();
        text[..at].trim_end().ends_with([':', '{', ',']) && rest.starts_with([';', ',', '}'])
    })
}

/// Whether a macro in `text` has `mod $name` or `path = $path`, whatever the blanks in it.
fn names_a_module(text: &str) -> bool {
    text.match_indices('$').any(|(at, _)| {
        let before = text[..at].trim_end();
        before.ends_with("mod") || before.strip_suffix('=').is_some_and(|b| b.trim_end().ends_with("path"))
    })
}

/// The value of a `#[path = "..."]` among attributes as [`attr_text`] writes them.
fn path_attr(texts: &[String]) -> Option<String> {
    texts.iter().find_map(|text| crate::cfg::string(text.strip_prefix("path=")?))
}

/// The name of `module`, which is that of its file: `type` for `mod r#type;`. A keyword of edition 2024, such as `gen`, is a
/// name in the others, and the parser takes it for an error.
pub(crate) fn module_name(module: &ast::Module) -> Option<String> {
    let keyword = || module.syntax().children().find(|n| n.kind() == SyntaxKind::ERROR).map(|n| n.text().to_string());
    let name = module.name().map(|n| n.text().to_string()).or_else(keyword)?;
    Some(name.strip_prefix("r#").unwrap_or(&name).to_string())
}

/// The paths that the `cfg_attr`s among `texts` may give a module, each with the predicate that gives it.
fn cfg_paths(texts: &[String]) -> Vec<(String, String)> {
    let of = |text: &String| {
        let rest = text.strip_prefix("cfg_attr(")?.strip_suffix(')')?;
        let parts = crate::cfg::split(rest);
        let (predicate, given) = parts.split_first()?;
        let found = given.iter().filter_map(|p| crate::cfg::string(p.strip_prefix("path=")?));
        Some(found.map(|path| (path, predicate.to_string())).collect::<Vec<_>>())
    };
    texts.iter().filter_map(of).flatten().collect()
}

/// An inline module around a `mod name;`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Inline {
    pub(crate) name: String,
    /// Its `#[path]`: the directory of its modules.
    pub(crate) path: Option<String>,
    /// It has one, or one around it does.
    pub(crate) by_path: bool,
}

impl Weight for Inline {
    fn weight(&self) -> usize {
        self.name.len() + self.path.as_ref().map_or(0, String::len)
    }
}

/// One `mod name;` in a file: where it is and what it hands down.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "plain::ModDecl", into = "plain::ModDecl")]
pub(crate) struct ModDecl {
    /// The inline modules around it, outermost first.
    pub(crate) inline: Trail<Inline>,
    pub(crate) name: String,
    /// `#[path = ".."]`, if it has one.
    pub(crate) path: Option<String>,
    /// The paths that a `cfg_attr` may give it, each with the predicate that gives it.
    pub(crate) cfg_paths: Vec<(String, String)>,
    /// The kept attributes of the inline modules around it and of the declaration itself.
    pub(crate) above: Inherited,
    /// How many of the last in `above` are the declaration's own.
    pub(crate) own: usize,
    /// It is `pub`, or an inline module around it is.
    pub(crate) public: bool,
    /// It or an inline module around it has a `#[macro_use]`: the file's macros reach what follows it.
    pub(crate) macro_use: bool,
    /// The predicates of every `cfg` on it and on the inline modules around it, `#![cfg(..)]`s in them included.
    pub(crate) cfgs: Trail,
    /// Those of `cfgs` that may leave it out of a build and that `above` doesn't say: that of a `cfg_attr(.., path = ..)` on an inline
    /// module is in `cfgs` alone.
    pub(crate) unsaid: Trail,
    /// It and every inline module around it is plain `pub`, or handed on by a `pub use name::*;`: nothing in it is private to
    /// a module of this file.
    pub(crate) open: bool,
    /// The declaration has `#[doc(hidden)]`, or a `cfg_attr` that may give it: clippy reads the declaration's attributes and the
    /// file's inner docs as one list, and skips the docs of what is hidden.
    pub(crate) hidden: bool,
}

/// What of a file may load another one in a way that the walk of the module tree doesn't follow: an `include!`, and a `mod` that a
/// macro writes or that is in a function. The `cfg`s on the `mod` that the walk does find then don't say all of such a file.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Loaders {
    /// The ends of the paths that are written out, without what is before a `..`: from where they start isn't always known.
    pub paths: BTreeSet<String>,
    /// The names of the modules.
    pub names: BTreeSet<String>,
    /// It includes what a build script wrote, or a file that isn't named as Rust is: that may load a file of the package.
    pub made: bool,
    /// It may load any file: an `include!` of a path that isn't written out, or a macro's `mod $name;`.
    pub any: bool,
}

impl Loaders {
    /// Whether there is nothing of the kind.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        *self == Loaders::default()
    }

    /// Whether one of these names `file`.
    pub(crate) fn name(&self, file: &Path) -> bool {
        let is_mod = file.file_name().is_some_and(|n| n == "mod.rs");
        let module = if is_mod { file.parent().and_then(Path::file_name) } else { file.file_stem() };
        let named = || module.is_some_and(|m| self.names.contains(&*m.to_string_lossy()));
        (!self.names.is_empty() && named()) || (!self.paths.is_empty() && self.ends(file))
    }

    /// Whether one of the paths is the end of `file`'s: as many looks as the file is deep, whatever the number of paths.
    fn ends(&self, file: &Path) -> bool {
        ends_of(file).any(|end| end.to_str().is_none_or(|end| self.paths.contains(end)))
    }

    /// Add those of `more`.
    pub(crate) fn extend(&mut self, more: &Loaders) {
        self.paths.extend(more.paths.iter().cloned());
        self.names.extend(more.names.iter().cloned());
        self.made |= more.made;
        self.any |= more.any;
    }

    /// Add the names of the files that the paths may lead to through a link. One through a link to a directory is the end of no file of
    /// `files`, and any file with its last name may be it.
    pub(crate) fn follow_links(&mut self, files: &dyn Files) {
        if self.paths.is_empty() {
            return;
        }
        let linked = files.links().iter().filter(|link| self.ends(link)).filter_map(|link| Some(files.real(link).file_name()?.to_owned()));
        let mut more: Vec<OsString> = linked.collect();
        let mut nowhere: BTreeSet<&str> = self.paths.iter().map(String::as_str).collect();
        for end in files.paths().iter().flat_map(|file| ends_of(file)).filter_map(Path::to_str) {
            nowhere.remove(end);
        }
        more.extend(nowhere.into_iter().filter_map(|path| Some(Path::new(path).file_name()?.to_owned())));
        self.paths.extend(more.into_iter().filter_map(|name| name.into_string().ok()));
    }

    /// Those that only one of the two has.
    pub(crate) fn differ(&self, other: &Loaders) -> Loaders {
        Loaders {
            paths: &self.paths ^ &other.paths,
            names: &self.names ^ &other.names,
            made: self.made != other.made,
            any: self.any != other.any,
        }
    }

    fn path(&mut self, path: &str) {
        let path = Path::new(path);
        let after = path.components().rev().take_while(|c| matches!(c, Component::Normal(_)));
        // One from the root of the disk isn't followed: a file of its name may be it.
        let mut end: Vec<Component<'_>> = after.take(if path.is_absolute() { 1 } else { usize::MAX }).collect();
        end.reverse();
        match end.iter().collect::<PathBuf>().to_str() {
            Some(end) if !end.is_empty() => drop(self.paths.insert(end.to_string())),
            _ => self.any = true,
        }
    }

    /// Take the `mod name;` `decl`.
    fn module(&mut self, decl: &ModDecl) {
        decl.path.iter().chain(decl.cfg_paths.iter().map(|(path, _)| path)).for_each(|path| self.path(path));
        self.names.insert(decl.name.clone());
    }

    /// Take the file that an `include!` with the arguments `args`, without spaces, loads.
    fn include(&mut self, args: &[String]) {
        let all = args.concat();
        let strings = |from: usize| -> Option<String> {
            let parts = args[from..].iter().filter(|t| !matches!(t.as_str(), "," | ")"));
            parts.map(|part| crate::cfg::string(part)).collect()
        };
        let path = if all.starts_with("concat!(env!(\"CARGO_MANIFEST_DIR\")") {
            // `concat`, `!`, `(`, `env`, `!`, `(`, the variable and `)`.
            strings(8).map(|path| path.trim_start_matches('/').to_string())
        } else if all.starts_with("concat!(") {
            strings(3)
        } else {
            strings(0)
        };
        match path {
            Some(path) => {
                // What isn't Rust by its name isn't read, and may load any file of the package.
                self.made |= Path::new(&path).extension().is_none_or(|e| e != "rs");
                self.path(&path);
            }
            None if all.contains("\"OUT_DIR\"") => self.made = true,
            None => self.any = true,
        }
    }

    /// Those in the whole file `root`, whose text is `text`: only the places that a scan of the text finds are looked at.
    /// Nothing of a call that `written` has: what that writes is read by itself.
    fn read(&mut self, text: &str, root: &SyntaxNode, written: &Written) {
        let at = |place: usize| token_at(root, TextSize::try_from(place).ok()?);
        let mut decls = Vec::new();
        // Where the last macro's tokens end: they are read once.
        let mut done = 0;
        for token in file_modules(text).filter_map(at) {
            if usize::from(token.text_range().start()) < done {
                continue;
            }
            if let Some(tokens) = token.parent_ancestors().filter(|n| n.kind() == SyntaxKind::TOKEN_TREE).last() {
                done = usize::from(tokens.text_range().end());
                if tokens.parent().is_some_and(|call| written.contains_key(&call)) {
                    continue;
                }
                in_tokens(ast::TokenTree::cast(tokens), &Trail::new(), &mut decls);
            } else if token.kind() == SyntaxKind::MOD_KW
                && token.parent_ancestors().any(|n| n.kind() == SyntaxKind::STMT_LIST)
                && let Some(module) = token.parent().and_then(ast::Module::cast).filter(|m| m.item_list().is_none())
            {
                let texts: Vec<String> = module.attrs().map(|a| attr_text(&a)).collect();
                for path in path_attr(&texts).iter().chain(cfg_paths(&texts).iter().map(|(path, _)| path)) {
                    self.path(path);
                }
            }
        }
        let next = |t: &SyntaxToken| std::iter::successors(t.next_token(), SyntaxToken::next_token).find(|t| !t.kind().is_trivia());
        // One in the arguments of another is what makes that one's path unknown.
        done = 0;
        for token in includes(text).filter_map(at).filter(|t| t.text() == "include") {
            let is_written = || token.parent_ancestors().any(|n| written.contains_key(&n));
            if usize::from(token.text_range().start()) < done || !written.is_empty() && is_written() {
                continue;
            }
            let Some(open) = next(&token).filter(|t| t.text() == "!").and_then(|t| next(&t)) else { continue };
            let (mut args, mut depth) = (Vec::new(), 1_usize);
            let mut inside = next(&open);
            while let Some(token) = inside {
                match token.text() {
                    "(" | "[" | "{" => depth += 1,
                    ")" | "]" | "}" => depth -= 1,
                    _ => {}
                }
                if depth == 0 {
                    break;
                }
                args.push(token.text().to_string());
                done = usize::from(token.text_range().end());
                inside = next(&token);
            }
            self.include(&args);
        }
        for decl in &decls {
            self.module(decl);
        }
    }
}

/// `a/b/c`, `b/c` and `c` of `a/b/c`.
fn ends_of(file: &Path) -> impl Iterator<Item = &Path> {
    let mut parts = file.components();
    std::iter::from_fn(move || {
        let end = parts.as_path();
        parts.next().map(|_| end)
    })
}

/// The token of `root` at `place`, by a search in the children of each node: a file may have many of them.
fn token_at(root: &SyntaxNode, place: TextSize) -> Option<SyntaxToken> {
    let range = TextRange::empty(place).cover_offset(place.checked_add(TextSize::from(1))?);
    let mut node = root.clone();
    if !node.text_range().contains_range(range) {
        return None;
    }
    loop {
        match node.child_or_token_at_range(range)? {
            NodeOrToken::Node(child) => node = child,
            NodeOrToken::Token(token) => return Some(token),
        }
    }
}

/// Each place in `text` that may have an `include!`. A scan, as [`declares_file_module`] is.
fn includes(text: &str) -> impl Iterator<Item = usize> {
    text.match_indices("include")
        .map(|(at, _)| at)
        .filter(|at| after_blanks(&text[at + "include".len()..]).is_none_or(|rest| rest.starts_with('!')))
}

/// What other files need of one file: its kept inner attributes, its `mod name;`s and the names of std's macros that it
/// gives to its own.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Summary {
    /// What the file's own `#![..]`s hand down to its modules, and say of its `mod` in another file.
    pub(crate) inner: Inherited,
    /// The predicates of the file's own `#![cfg(..)]`s.
    #[serde(default)]
    pub(crate) cfgs: Trail,
    pub(crate) mods: Vec<ModDecl>,
    /// The `mod name;`s written among the tokens of the macros called or defined where items are, as `cfg_if!` has them. Where
    /// each is counts, and the levels written on it: nobody knows what the macro makes of the rest, so nothing else is handed down.
    ///
    /// It has no `serde(default)`: a build that doesn't know the field writes a cache back without it, and such a cache must not
    /// answer that there are none.
    pub(crate) in_macros: Vec<ModDecl>,
    /// Each `include!` of a file in `OUT_DIR` where items are, as a `mod` with no name in its place: a build script may write
    /// `mod`s there ([`crate::generated`]). It has no `serde(default)` for the reason above.
    pub(crate) made: Vec<ModDecl>,
    pub(crate) macros: StdNames,
    /// It has no `serde(default)` for the reason above.
    pub(crate) loaders: Loaders,
    /// The text has a `macro_rules!`, which a file that renames a macro of std's may not know the names of.
    pub(crate) has_rules: bool,
    /// Where its `macro_rules!` and its `mod`s are among its items ([`crate::shared_macros`]). A change of these alone reaches no other
    /// file by itself. It has no `serde(default)` for the reason above.
    pub(crate) scopes: Scopes,
    /// Not every `mod` is here: its inline modules have more paths than [`MOST_WAYS`]. The cache keeps none of these.
    #[serde(skip)]
    pub(crate) cut: bool,
}

impl Summary {
    /// Whether this hands the same to the files below as `other`, so that a change from one to the other reaches none of them: where a
    /// macro is, is for the crate's pass to ask.
    pub(crate) fn hands_down_the_same(&self, other: &Summary) -> bool {
        let without = |summary: &Summary| Summary { scopes: Scopes::default(), ..summary.clone() };
        self == other || (self.scopes != other.scopes && without(self) == without(other))
    }

    /// Whether the cache takes it: one that isn't whole has to be said again by each run, and so is one made again that shares so much
    /// that the cache, which writes each list out whole, would have far more than the file.
    pub(crate) fn can_be_kept(&self) -> bool {
        let of_mod = |m: &ModDecl| m.inline.weight() + m.above.attrs.weight() + m.cfgs.weight();
        let of_scope = |item: &Scoped| if let Scoped::Use { path, .. } = item { path.weight() } else { 0 };
        let mods = self.mods.iter().chain(&self.in_macros).chain(&self.made);
        let weight = mods.map(of_mod).sum::<usize>() + self.scopes.items.iter().map(of_scope).sum::<usize>();
        !self.cut && weight <= crate::outline::MOST_WRITTEN
    }
}

/// In how many ways the modules of an inline one are looked for, by the `cfg_attr(.., path = ..)`s on it and on those around it. Real trees
/// have two or three.
const MOST_WAYS: usize = 256;

/// How many items may be read in all for one more of those ways.
const MOST_AGAIN: usize = 1 << 16;

/// The macros and the modules that a file has among its items, in their order.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Scopes {
    /// The file has a `#![macro_use]`, in a `cfg_attr` too: its `mod` hands its macros on.
    pub(crate) macro_use: bool,
    pub(crate) items: Vec<Scoped>,
}

/// One of [`Scopes`]. Places are in bytes. `sure` is whether every build that has the file has it, as far as the `cfg`s on it say.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Scoped {
    /// A `macro_rules!`, without its attributes.
    Rules {
        name: String,
        at: std::ops::Range<u32>,
        sure: bool,
        /// It has a `#[macro_export]`, in a `cfg_attr` too: the crate's root has it by its path.
        exported: bool,
    },
    /// What a `use` that others may name it by gives a name to: its path as it is written, and the name. `None` for a `*`. Not one with
    /// a capital, as few macros have one and most types do.
    Use {
        path: Trail,
        name: Option<String>,
        sure: bool,
    },
    /// What a `use` without a visibility gives a name to, in a module where a `*` with one is: the name comes before what the `*` has, here
    /// and in the modules below.
    Hidden {
        name: String,
    },
    /// The `mod name;` at this place in [`Summary::mods`].
    File {
        module: usize,
        end: u32,
        macro_use: bool,
        sure: bool,
    },
    /// `mod name {`, whose items follow up to its [`Scoped::Close`].
    Open {
        name: String,
        macro_use: bool,
        sure: bool,
    },
    Close {
        end: u32,
    },
}

/// Whether `text` may have a `#![..]` that sets a level or leaves the file out of a build. A scan that may say yes for nothing. It
/// ends at the first item, as each look at a whole text counts.
pub(crate) fn may_say_of_its_mod(text: &str) -> bool {
    let words = ["allow", "cfg", "deny", "expect", "forbid", "warn"];
    let says = |attr: &str| words.iter().any(|word| attr.trim_start().starts_with(word));
    let mut rest = text.trim_start_matches('\u{feff}');
    if rest.starts_with("#!/") {
        rest = rest.split_once('\n').map_or("", |(_, rest)| rest);
    }
    loop {
        rest = rest.trim_start();
        if rest.starts_with("//") {
            rest = rest.split_once('\n').map_or("", |(_, rest)| rest);
        } else if rest.starts_with("/*") || rest.starts_with("#!") {
            // Where one of these ends isn't worth finding out: few files have one here.
            return rest.match_indices("#!").any(|(at, start)| {
                let after = rest[at + start.len()..].trim_start();
                after.strip_prefix('[').is_some_and(says)
            });
        } else {
            return false;
        }
    }
}

/// What the calls of macros among a file's items write, and those in that ([`crate::expansion::of_items`]).
pub(crate) type Written = HashMap<SyntaxNode, SyntaxNode>;

/// The [`Summary`] of a file's text. A file with no `mod name;`, no `include!`, no `#![..]` that sets a level, no macro of one of std's
/// names and no word `macro_rules`, in a comment or a string too, needs no parse. One that nests too deep to be parsed ([`Report::too_deep`](crate::Report::too_deep)) has an empty summary, whatever it declares.
#[must_use]
pub(crate) fn summarize(text: &str) -> Summary {
    let (modules, macros) = (declares_file_module(text), arguments::may_rename_std(text));
    let has_rules = text.contains("macro_rules");
    // Most files have no such word, and each look at a whole text counts: one without a summary to keep is read in every run.
    let include = text.contains("include");
    let made = include && text.contains("OUT_DIR");
    let includes = include && includes(text).next().is_some();
    let inner = may_say_of_its_mod(text);
    // `use std::include as inc;` has any `inc!` load a file.
    let any = (has_rules && names_a_module(text)) || (include && renames_include(text));
    let mut summary = Summary { has_rules, loaders: Loaders { any, ..Loaders::default() }, ..Summary::default() };
    if !modules && !macros && !made && !includes && !inner && !has_rules {
        return summary;
    }
    let Some(source) = nesting::tree(text) else { return summary };
    if modules || made || inner || has_rules {
        read_items(&source, &Written::new(), &mut summary);
    }
    // Most files have every `mod name;` among their items.
    let plain =
        || summary.mods.iter().all(|m| !m.inline.last().is_some_and(|one| one.by_path)) && file_modules(text).count() == summary.mods.len();
    if includes || (modules && !plain()) {
        summary.loaders.read(text, source.syntax(), &Written::new());
    }
    // Inline modules with neither say nothing.
    if !summary.scopes.items.iter().any(|s| matches!(s, Scoped::Rules { .. } | Scoped::File { .. })) {
        summary.scopes.items.clear();
    }
    if macros {
        summary.macros = arguments::std_names(text, source.syntax());
    }
    summary
}

/// `summary`, that of the file `source`, with what its macros write in the place of the calls that `written` has.
pub(crate) fn with_written(summary: &Summary, source: &SourceFile, written: &Written) -> Summary {
    let text = source.syntax().text().to_string();
    let any = summary.loaders.any && (names_a_module(&text) || renames_include(&text));
    let mut out = Summary { has_rules: summary.has_rules, macros: summary.macros.clone(), ..Summary::default() };
    out.loaders.any = any;
    read_items(source, written, &mut out);
    for root in written.values().chain([source.syntax()]) {
        out.loaders.read(&root.text().to_string(), root, written);
    }
    out
}

/// Fill in what the items of `source` and its own `#![..]`s say.
fn read_items(source: &SourceFile, written: &Written, summary: &mut Summary) {
    let texts: Vec<String> = source.attrs().map(|a| attr_text(&a)).collect();
    kept_texts(&texts, &mut summary.inner);
    summary.cfgs = cfgs_of(&texts).into();
    summary.scopes.macro_use = texts.iter().any(|t| t.contains("macro_use"));
    let (none, no_cfgs) = (Inherited::default(), Trail::new());
    let around = Around {
        inline: &Trail::new(),
        above: &none,
        cfgs: &no_cfgs,
        unsaid: &no_cfgs,
        public: false,
        macro_use: false,
        open: true,
        end: None,
        ways: 1,
    };
    let mut reading = Reading { written, out: summary, again: 0 };
    reading.collect(source.items(), &around);
    // Who asks what a file may load by other means takes this for one that may load any.
    summary.loaders.any |= summary.cut;
}

/// The predicates of the `cfg(..)`s among attributes as [`attr_text`] writes them.
fn cfgs_of(texts: &[String]) -> Vec<String> {
    texts.iter().filter_map(|t| Some(t.strip_prefix("cfg(")?.strip_suffix(')')?.to_string())).collect()
}

/// The modules among `items` that a `pub use name::*;` or `pub use self::name::*;` among them hands on: what is `pub` in them is
/// reachable, whatever they are themselves.
fn reexported<'a>(items: impl Iterator<Item = &'a ast::Item>) -> Vec<String> {
    let globs = items.filter_map(|item| match item {
        ast::Item::Use(u) if matches!(u.visibility().map(|v| v.kind()), Some(VisibilityKind::Pub)) => u.use_tree(),
        _ => None,
    });
    let mut names = Vec::new();
    for tree in globs.filter(|t| t.star_token().is_some() && t.use_tree_list().is_none() && t.rename().is_none()) {
        let Some(path) = tree.path() else { continue };
        // From the last segment to the first: `name`, or `name` then `self`.
        let segments: Vec<String> =
            std::iter::successors(Some(path), ast::Path::qualifier).filter_map(|p| Some(p.segment()?.to_string())).collect();
        match segments.as_slice() {
            [name] => names.push(name.clone()),
            [name, first] if first == "self" => names.push(name.clone()),
            _ => {}
        }
    }
    names
}

/// Whether `name` starts with a capital, as a type's does.
pub(crate) fn is_capital(name: &str) -> bool {
    name.starts_with(char::is_uppercase)
}

/// What a `use` gives a name to: the path as it is written, without `r#`, with an empty name before a leading `::`. A `{self}` stays as its
/// last, which is no macro.
pub(crate) struct Import {
    pub(crate) path: Trail,
    /// `None` for a `*`.
    pub(crate) name: Option<String>,
}

/// All that `tree` gives a name to.
pub(crate) fn imports(tree: &ast::UseTree) -> Vec<Import> {
    fn add(tree: &ast::UseTree, above: &Trail, out: &mut Vec<Import>) {
        let of = tree.path().map(|of| crate::outline::segments(&of));
        let path = match of {
            Some(Some(of)) => above.then(of),
            Some(None) => return,
            None => above.clone(),
        };
        if let Some(list) = tree.use_tree_list() {
            list.use_trees().for_each(|t| add(&t, &path, out));
        } else if tree.star_token().is_some() {
            out.push(Import { path, name: None });
        } else if let Some(new) = tree.rename() {
            // `as _` gives it none.
            let name = new.name().map(|n| n.text().trim_start_matches("r#").to_string());
            out.extend(name.map(|name| Import { path, name: Some(name) }));
        } else if let Some(name) = path.names().iter().rfind(|n| **n != "self").map(ToString::to_string) {
            out.push(Import { path, name: Some(name) });
        }
    }
    let mut out = Vec::new();
    add(tree, &Trail::new(), &mut out);
    out
}

/// The definition `rules`. The text of one that a macro writes, whose call ends at `written`, is in no file.
fn definition(rules: &ast::MacroRules, written: Option<u32>) -> Option<Scoped> {
    let own = u32::from(head_start(rules.syntax()))..u32::from(rules.syntax().text_range().end());
    Some(Scoped::Rules {
        name: rules.name()?.text().trim_start_matches("r#").to_string(),
        at: written.map_or(own, |end| end..end),
        sure: written.is_none() && !rules.attrs().any(|a| attr_text(&a).starts_with("cfg")),
        exported: rules.attrs().any(|a| attr_text(&a).contains("macro_export")),
    })
}

/// What is around the items that [`Reading::collect`] reads.
struct Around<'a> {
    inline: &'a Trail<Inline>,
    /// The kept attributes, and the predicates of every `cfg`, of the inline modules around them.
    above: &'a Inherited,
    cfgs: &'a Trail,
    /// See [`ModDecl`].
    unsaid: &'a Trail,
    public: bool,
    macro_use: bool,
    open: bool,
    /// Where the call ends that writes them, for what isn't in the file itself.
    end: Option<u32>,
    /// How many ways there are to find their files, with this one.
    ways: usize,
}

/// A file whose items are read.
struct Reading<'a> {
    written: &'a Written,
    out: &'a mut Summary,
    /// How many items were read for one more way.
    again: usize,
}

/// An item, with the `cfg(..)`s on the calls that write it, and where the outermost of these ends in the file.
struct Placed {
    item: ast::Item,
    on: Vec<String>,
    end: Option<u32>,
}

/// `items`, each call that `written` has replaced by what it writes.
fn placed(items: impl Iterator<Item = ast::Item>, (on, end): (&[String], Option<u32>), written: &Written, out: &mut Vec<Placed>) {
    for item in items {
        let made = if let ast::Item::MacroCall(call) = &item { written.get(call.syntax()) } else { None };
        let Some(made) = made.and_then(|root| SourceFile::cast(root.clone())) else {
            out.push(Placed { item, on: on.to_vec(), end });
            continue;
        };
        // rustc gives a macro's call no level.
        let texts = item.attrs().map(|a| attr_text(&a)).filter(|t| t.starts_with("cfg("));
        let on: Vec<String> = on.iter().cloned().chain(texts).collect();
        let end = end.unwrap_or_else(|| item.syntax().text_range().end().into());
        placed(made.items(), (&on, Some(end)), written, out);
    }
}

impl Reading<'_> {
    /// What `item` has, if it is a macro or a call of one: the attributes `above` and the `cfgs` are those around it.
    fn macros(&mut self, item: ast::Item, end: Option<u32>, around: &Around<'_>, (above, cfgs): (&Inherited, &Trail)) {
        match item {
            ast::Item::MacroCall(call) => {
                in_tokens(call.token_tree(), around.inline, &mut self.out.in_macros);
                self.out.made.extend(made_by_a_script(&call, around, (above, cfgs)));
            }
            ast::Item::MacroRules(rules) => {
                in_tokens(rules.token_tree(), around.inline, &mut self.out.in_macros);
                self.out.scopes.items.extend(definition(&rules, end));
            }
            _ => {}
        }
    }

    fn collect(&mut self, items: impl Iterator<Item = ast::Item>, around: &Around<'_>) {
        let mut items_here = Vec::new();
        placed(items, (&[], around.end), self.written, &mut items_here);
        step(items_here.len());
        if around.ways > 1 {
            self.again += items_here.len();
        }
        let handed_on = reexported(items_here.iter().map(|placed| &placed.item));
        // The `use`s without a visibility, and whether one that has it ends in a `*`.
        let (mut private, mut has_star) = (Vec::new(), false);
        for Placed { item, on: on_call, end: end_of_call } in items_here {
            let (mut above, mut cfgs) = (Cow::Borrowed(around.above), Cow::Borrowed(around.cfgs));
            if !on_call.is_empty() {
                kept_texts(&on_call, above.to_mut());
                *cfgs.to_mut() = cfgs.then(cfgs_of(&on_call));
            }
            let module = match item {
                ast::Item::Module(module) => module,
                // Only the modules below have it, which isn't followed.
                ast::Item::Use(of) if of.visibility().is_none() => {
                    private.push(of);
                    continue;
                }
                ast::Item::Use(of) => {
                    has_star |= hand_on(&of, on_call.is_empty(), &mut self.out.scopes.items);
                    continue;
                }
                other => {
                    self.macros(other, end_of_call, around, (&above, &cfgs));
                    continue;
                }
            };
            let Some(name) = module_name(&module) else { continue };
            let is_pub = matches!(module.visibility().map(|v| v.kind()), Some(VisibilityKind::Pub));
            let public = around.public || is_pub;
            let texts: Vec<String> = module.attrs().map(|a| attr_text(&a)).collect();
            let open = around.open && (is_pub || handed_on.contains(&name));
            let hidden = texts.iter().any(|t| t == "doc(hidden)" || (t.starts_with("cfg_attr(") && t.contains("doc(hidden)")));
            let its_own = texts.iter().any(|t| t.contains("macro_use"));
            let macro_use = around.macro_use || its_own;
            let sure = on_call.is_empty() && !texts.iter().any(|t| t.starts_with("cfg"));
            let end = end_of_call.unwrap_or_else(|| module.syntax().text_range().end().into());
            let mut here = above.clone().into_owned();
            kept_texts(&texts, &mut here);
            let own = here.attrs.len() - above.attrs.len();
            let on = cfgs.then(cfgs_of(&texts));
            if let Some(list) = module.item_list() {
                // An inline module's own `#![..]` sit in its item list.
                let inner: Vec<String> = list.attrs().map(|a| attr_text(&a)).collect();
                kept_texts(&inner, &mut here);
                let on = on.then(cfgs_of(&inner));
                let of_scope = opened(&name, its_own, sure, &inner);
                // Its modules live in the directory of its name, or in the one its `#[path]` names.
                // A `cfg_attr(.., path = ..)` names another directory in the builds where it holds.
                let own_path = path_attr(&texts);
                let given = if own_path.is_some() { Vec::new() } else { cfg_paths(&texts) };
                let unsaid = unsaid_here(around.unsaid, &here, here.attrs.len() - around.above.attrs.len());
                let ways = around.ways.saturating_mul(given.len() + 1);
                let is_followed = given.is_empty() || (ways <= MOST_WAYS && self.again < MOST_AGAIN);
                let ways = if is_followed { ways } else { around.ways };
                let enter = |this: &mut Self, path: Option<String>, cfgs: Vec<String>| {
                    let by_path = path.is_some() || around.inline.last().is_some_and(|one| one.by_path);
                    let around = Around {
                        inline: &around.inline.then(vec![Inline { name: name.clone(), path, by_path }]),
                        above: &here,
                        unsaid: &if cfgs.is_empty() { unsaid.clone() } else { unsaid.join(&self::unsaid(&cfgs, here.attrs.iter())) },
                        cfgs: &on.then(cfgs),
                        public,
                        macro_use,
                        open,
                        end: end_of_call,
                        ways,
                    };
                    this.out.scopes.items.push(of_scope.clone());
                    this.collect(list.items(), &around);
                    this.out.scopes.items.push(Scoped::Close { end });
                };
                // Each way reads the items once more.
                let way = |(path, cfg): &(String, String)| {
                    (is_followed && self.again < MOST_AGAIN).then(|| enter(self, Some(path.clone()), vec![cfg.clone()]))
                };
                let followed = given.iter().map_while(way).count();
                let had = self.out.mods.len() + self.out.in_macros.len() + self.out.made.len();
                enter(self, own_path, given.iter().map(|(_, cfg)| format!("not({cfg})")).collect());
                // One that loads nothing is as it was whatever its path.
                self.out.cut |= followed < given.len() && self.out.mods.len() + self.out.in_macros.len() + self.out.made.len() > had;
            } else {
                let unsaid = unsaid_here(around.unsaid, &here, here.attrs.len() - around.above.attrs.len());
                self.out.scopes.items.push(Scoped::File { module: self.out.mods.len(), end, macro_use: its_own, sure });
                self.out.mods.push(ModDecl {
                    inline: around.inline.clone(),
                    name,
                    path: path_attr(&texts),
                    cfg_paths: cfg_paths(&texts),
                    above: here,
                    own,
                    public,
                    macro_use,
                    cfgs: on,
                    unsaid,
                    open,
                    hidden,
                });
            }
        }
        if has_star {
            hide(&private, &mut self.out.scopes.items);
        }
    }
}

/// The start of the inline module `name`, with `inner` in its braces. `macro_use` and `sure` are what the attributes on it say.
fn opened(name: &str, macro_use: bool, sure: bool, inner: &[String]) -> Scoped {
    Scoped::Open {
        name: name.trim_start_matches("r#").to_string(),
        macro_use: macro_use || inner.iter().any(|t| t.contains("macro_use")),
        sure: sure && !inner.iter().any(|t| t.starts_with("cfg")),
    }
}

/// Of `around`, those that the last `new` attributes of `here` don't say.
fn unsaid_here(around: &Trail, here: &Inherited, new: usize) -> Trail {
    if around.is_empty() || new == 0 {
        return around.clone();
    }
    let said: HashSet<&str> = here.attrs.iter().skip(here.attrs.len() - new).filter_map(|a| predicate(a)).collect();
    around.iter().filter(|cfg| !said.contains(cfg.as_str())).cloned().collect()
}

/// Adds what `of`, which has a visibility, gives a name to. Whether a `*` is among it.
fn hand_on(of: &ast::Use, sure: bool, out: &mut Vec<Scoped>) -> bool {
    let sure = sure && !of.attrs().any(|a| attr_text(&a).starts_with("cfg"));
    let mut given = of.use_tree().map_or_default(|tree| imports(&tree));
    given.retain(|given| !given.name.as_deref().is_some_and(is_capital));
    let has_star = given.iter().any(|given| given.name.is_none());
    out.extend(given.into_iter().map(|Import { path, name }| Scoped::Use { path, name, sure }));
    has_star
}

/// Adds the names that the `use`s `private`, without a visibility, give. A `{self}` is a module.
fn hide(private: &[ast::Use], out: &mut Vec<Scoped>) {
    let given = private.iter().filter_map(ast::Use::use_tree).flat_map(|tree| imports(&tree));
    let names = given.filter(|given| given.path.last().is_some_and(|last| last != "self")).filter_map(|given| given.name);
    out.extend(names.filter(|name| !is_capital(name)).map(|name| Scoped::Hidden { name }));
}

/// The [`Summary::made`] of `call`, which is in `around` and has `above` and `cfgs` over it.
fn made_by_a_script(call: &ast::MacroCall, around: &Around<'_>, (above, cfgs): (&Inherited, &Trail)) -> Option<ModDecl> {
    let name = call.path()?.segment()?.name_ref()?;
    if name.text() != "include" || !call.token_tree()?.syntax().text().to_string().contains("OUT_DIR") {
        return None;
    }
    // rustc gives a macro's call no level.
    let texts: Vec<String> = call.attrs().map(|a| attr_text(&a)).filter(|t| t.starts_with("cfg(")).collect();
    let before = around.above.attrs.len();
    let mut above = above.clone();
    kept_texts(&texts, &mut above);
    Some(ModDecl {
        inline: around.inline.clone(),
        name: String::new(),
        path: None,
        cfg_paths: Vec::new(),
        unsaid: unsaid_here(around.unsaid, &above, above.attrs.len() - before),
        above,
        // Those of the `mod` that loads what it includes are in what the build script wrote.
        own: 0,
        public: false,
        macro_use: false,
        cfgs: cfgs.then(cfgs_of(&texts)),
        open: false,
        hidden: false,
    })
}

/// The `mod name;`s among the tokens of a macro, in the modules `inline` and in those that the tokens themselves open.
fn in_tokens(tree: Option<ast::TokenTree>, inline: &Trail<Inline>, out: &mut Vec<ModDecl>) {
    let Some(tree) = tree else { return };
    let tokens = tree.syntax().descendants_with_tokens().filter_map(NodeOrToken::into_token);
    let mut tokens = tokens.filter(|t| !t.kind().is_trivia()).peekable();
    let mut inline = inline.clone();
    // For each open brace, what was around it where a module's items are in it.
    let mut braces: Vec<Option<Trail<Inline>>> = Vec::new();
    let mut attrs: Vec<String> = Vec::new();
    while let Some(token) = tokens.next() {
        match token.text() {
            "#" if tokens.peek().is_some_and(|t| t.text() == "[") => {
                let (mut text, mut depth) = (String::new(), 0_usize);
                for token in tokens.by_ref() {
                    match token.text() {
                        "[" => depth += 1,
                        "]" => depth -= 1,
                        _ => {}
                    }
                    if depth == 0 {
                        break;
                    }
                    text.extend(kept_token(&token, &text).map(Cow::into_owned));
                }
                attrs.push(text.strip_prefix('[').unwrap_or(&text).to_string());
            }
            "mod" => {
                // `mod $name;` says no name.
                let Some(name) = tokens.next_if(|t| t.kind().is_any_identifier() || t.kind().is_keyword(Edition::LATEST)) else { continue };
                let name = name.text().strip_prefix("r#").unwrap_or(name.text()).to_string();
                let texts = std::mem::take(&mut attrs);
                if tokens.next_if(|t| t.text() == "{").is_some() {
                    let path = path_attr(&texts);
                    let by_path = path.is_some() || inline.last().is_some_and(|one| one.by_path);
                    let within = inline.then(vec![Inline { name, path, by_path }]);
                    braces.push(Some(std::mem::replace(&mut inline, within)));
                } else if tokens.next_if(|t| t.text() == ";").is_some() {
                    let (path, cfg_paths) = (path_attr(&texts), cfg_paths(&texts));
                    let levels: Vec<String> = texts.into_iter().filter(|text| sets_a_level(text)).collect();
                    out.push(ModDecl {
                        inline: inline.clone(),
                        name,
                        path,
                        cfg_paths,
                        own: levels.len(),
                        above: Inherited { attrs: levels.into(), ..Inherited::default() },
                        public: false,
                        macro_use: false,
                        cfgs: Trail::new(),
                        unsaid: Trail::new(),
                        open: false,
                        hidden: false,
                    });
                }
            }
            "{" => {
                attrs.clear();
                braces.push(None);
            }
            "}" => {
                attrs.clear();
                if let Some(Some(before)) = braces.pop() {
                    inline = before;
                }
            }
            ";" => attrs.clear(),
            _ => {}
        }
    }
}

/// The attributes on `decl` itself that set a level.
fn levels_on(decl: &ModDecl) -> Vec<String> {
    let attrs = &decl.above.attrs;
    attrs.iter().skip(attrs.len().saturating_sub(decl.own)).filter(|text| sets_a_level(text)).cloned().collect()
}

/// The files that `decl` loads, in the builds where a `cfg_attr` gives it a path and in the others, each with whether its
/// modules live beside it.
pub(crate) fn may_load(file: &Path, mod_rs: bool, decl: &ModDecl, files: &dyn Files) -> Vec<(PathBuf, bool)> {
    let given = decl.cfg_paths.iter().filter_map(|(path, _)| Some((loads_by(file, mod_rs, decl, Some(path), files)?, true)));
    given.chain(loads(file, mod_rs, decl, files).map(|child| (modules_beside(decl, &child), child)).map(|(b, c)| (c, b))).collect()
}

/// The file that `decl` loads, a `mod name;` in `file`: the first of its [`places`] that there is.
pub(crate) fn loads(file: &Path, mod_rs: bool, decl: &ModDecl, files: &dyn Files) -> Option<PathBuf> {
    loads_by(file, mod_rs, decl, decl.path.as_deref(), files)
}

/// [`loads`], where its `#[path]` is `path`.
fn loads_by(file: &Path, mod_rs: bool, decl: &ModDecl, path: Option<&str>, files: &dyn Files) -> Option<PathBuf> {
    step(1);
    places(file, mod_rs, (decl, path), files).find(|c| files.has(c))
}

/// Where the file that `decl` loads may be, with the `#[path]` `path` if it has one. `mod_rs` says whether the modules of `file` live beside it, as those of a crate
/// root do, or in the directory of its name.
fn places(file: &Path, mod_rs: bool, (decl, path): (&ModDecl, Option<&str>), files: &dyn Files) -> impl Iterator<Item = PathBuf> {
    let (nested, name_of_file) = around(file, mod_rs, decl);
    let by_name = path.is_none();
    let dir = if by_name { nested.join(name_of_file) } else { nested };
    // Most have the first, and the second isn't made for them.
    (0..=usize::from(by_name)).map(move |at| {
        let place = match path {
            Some(path) => dir.join(path),
            None if at == 0 => dir.join(format!("{}.rs", decl.name)),
            None => dir.join(&decl.name).join("mod.rs"),
        };
        normalize(&place, files)
    })
}

/// The directory of the modules of the module that `decl` is in, in `file`.
pub(crate) fn module_dir(file: &Path, mod_rs: bool, decl: &ModDecl, files: &dyn Files) -> PathBuf {
    let (nested, name_of_file) = around(file, mod_rs, decl);
    normalize(&nested.join(name_of_file), files)
}

/// The directory that a `#[path]` of `decl`, in `file`, starts from, and the one in it that its modules without a `#[path]` are in:
/// none, an empty path, when they are in the first.
fn around(file: &Path, mod_rs: bool, decl: &ModDecl) -> (PathBuf, PathBuf) {
    let dir = file.parent().unwrap_or(Path::new(""));
    // As rustc's `mod_dir_path`: the modules of a file that isn't a crate root, a `mod.rs` or a `#[path]` file live in the
    // directory of its name, but a `#[path]` at its top level, or on an inline module, starts from the file's directory.
    let mut name_of_file = (!mod_rs).then(|| file.file_stem().unwrap_or_default());
    let mut nested = dir.to_path_buf();
    for Inline { name, path, .. } in &decl.inline {
        if let Some(path) = path {
            nested.push(path);
            name_of_file = None;
        } else {
            nested.extend(name_of_file.take());
            nested.push(name);
        }
    }
    (nested, name_of_file.map_or_default(PathBuf::from))
}

/// Whether a build with the features `on` may have what is under all of `lists`, one with `cfg(test)` alone where `test` says so. `known` has what
/// was asked of the lists before, for each of the two.
fn may_build(lists: [&Trail; 2], test: bool, on: &Features, known: &mut [HashMap<usize, bool>; 2]) -> bool {
    let tests: &[bool] = if test { &[true] } else { &[false, true] };
    tests.iter().any(|&test| {
        let known = &mut known[usize::from(test)];
        lists.into_iter().all(|list| list.all(known, |cfg| may_have(cfg, test, on)))
    })
}

/// Whether no file can have `path`: it is that of a `mod` in modules with very long names, and is kept nowhere.
fn is_too_long(path: &Path) -> bool {
    path.as_os_str().len() > LONGEST
}

/// Whether `path` is in the tree of `root`.
pub(crate) fn inside(root: &Path, path: &Path) -> bool {
    path.starts_with(root) && (!root.as_os_str().is_empty() || !path.starts_with(".."))
}

/// The files of the crate whose root is `root`, which is one of them.
pub(crate) fn files_below(root: &Path, summaries: &HashMap<PathBuf, Summary>, files: &dyn Files) -> HashSet<PathBuf> {
    let mut seen = HashSet::from([(root.to_path_buf(), true)]);
    let mut todo = vec![(root.to_path_buf(), true)];
    while let Some((file, mod_rs)) = todo.pop() {
        for decl in summaries.get(&file).into_iter().flat_map(|s| &s.mods) {
            if let Some(child) = loads(&file, mod_rs, decl, files) {
                let below = modules_beside(decl, &child);
                if seen.insert((child.clone(), below)) {
                    todo.push((child, below));
                }
            }
        }
    }
    seen.into_iter().map(|(file, _)| file).collect()
}

/// Whether the modules of `child`, which `decl` loads, live beside it.
pub(crate) fn modules_beside(decl: &ModDecl, child: &Path) -> bool {
    decl.path.is_some() || child.file_name().is_some_and(|n| n == "mod.rs")
}

/// A file as one `mod`, or one target whose root it is, has it: clippy lints it once for each.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct View {
    pub(crate) above: Inherited,
    pub(crate) builds: Builds,
    /// Where the attributes of the `mod` that loads it start in `above`; `None` for a crate's root.
    pub(crate) of_mod: Option<usize>,
    /// How many of the first in `above` are the crate's own, when `of_mod` has a place: of a root, all are, and the file's own.
    pub(crate) of_crate: usize,
    /// No module above it is `pub` and its crate is of edition 2018 or later: where clippy looks for
    /// `single_component_path_imports`.
    pub(crate) private: bool,
    /// Every module above it is `pub` (or handed on by a `pub use`), so what is `pub` in it is reachable from outside the crate
    /// unless a module of the file hides it: `false` where that isn't known.
    pub(crate) open: bool,
    /// Its `mod` is `#[doc(hidden)]`: its inner docs are hidden with it.
    pub(crate) hidden: bool,
    /// The modules of the file live beside it, as those of a crate root do, and not in the directory of its name.
    pub(crate) mod_rs: bool,
    /// Its crate is a build script or a proc macro ([`Target::host`](crate::targets::Target::host)).
    pub(crate) host: bool,
    /// Whether a build has it may hang on a `cfg` that `above` doesn't say: a `cfg_attr` that gives a `mod` above it another path
    /// in some builds.
    pub(crate) unsure: bool,
    /// Something that isn't followed may load the file too, or one that loads it ([`Loaders`]): what `above` leaves out of a build,
    /// that build may still have.
    pub(crate) elsewhere: bool,
    /// The levels that the `#![..]`s of the files that its `mod name;`s load set, by the names of the inline modules around the `mod` and
    /// its own. They hold for the `mod` too, after the attributes on it: rustc has one list of both. Filled for a file that is linted, by
    /// [`View::look_below`].
    pub(crate) below: BTreeMap<Vec<String>, Trail>,
}

/// The names by which a `mod` with no `#[path]` may find one of the files that set a level by a `#![..]`.
pub(crate) fn leveled(summaries: &HashMap<PathBuf, Summary>) -> HashSet<&OsStr> {
    let set = summaries.iter().filter(|(_, s)| s.inner.attrs.iter().any(|text| predicate(text).is_none()));
    set.filter_map(|(path, _)| {
        let stem = path.file_stem()?;
        if stem == "mod" { path.parent()?.file_name() } else { Some(stem) }
    })
    .collect()
}

impl View {
    /// Fill [`View::below`] for `file`, which has this `summary`. `leveled` are the [`leveled`] of `summaries`.
    pub(crate) fn look_below(
        &mut self,
        file: &Path,
        summary: &Summary,
        (summaries, leveled): (&HashMap<PathBuf, Summary>, &HashSet<&OsStr>),
        files: &dyn Files,
    ) {
        // What each file sets: many `mod`s may load one.
        let mut set: HashMap<PathBuf, Trail> = HashMap::new();
        let mut set_in = |decl: &ModDecl, path: Option<&str>| {
            // Looking for a file costs, and few set a level.
            if path.is_none() && !leveled.contains(OsStr::new(&decl.name)) {
                return Trail::new();
            }
            let Some(child) = loads_by(file, self.mod_rs, decl, path, files) else { return Trail::new() };
            let Some(of_child) = summaries.get(&child) else { return Trail::new() };
            let levels = || of_child.inner.attrs.iter().filter(|text| predicate(text).is_none()).cloned().collect();
            set.entry(child).or_insert_with(levels).clone()
        };
        let levels_of = |decl: &ModDecl| {
            let mut levels = Vec::new();
            for (path, cfg) in &decl.cfg_paths {
                let given = set_in(decl, Some(path));
                levels.extend(given.iter().map(|text| format!("cfg_attr({cfg},{text})")));
            }
            let plain = set_in(decl, decl.path.as_deref());
            if decl.cfg_paths.is_empty() {
                return plain;
            }
            let given: Vec<&str> = decl.cfg_paths.iter().map(|(_, cfg)| cfg.as_str()).collect();
            levels.extend(plain.iter().map(|text| format!("cfg_attr(not(any({})),{text})", given.join(","))));
            Trail::from(levels)
        };
        let all: Vec<Trail> = summary.mods.iter().map(levels_of).collect();
        // The path of a module in others is long where theirs are: it is made only for a name that has levels somewhere.
        let named: HashSet<&str> =
            summary.mods.iter().zip(&all).filter(|(_, l)| !l.is_empty()).map(|(decl, _)| decl.name.as_str()).collect();
        let mut below: BTreeMap<Vec<String>, Trail> = BTreeMap::new();
        let mut unclear: Vec<Vec<String>> = Vec::new();
        for (decl, levels) in summary.mods.iter().zip(all).filter(|(decl, _)| named.contains(decl.name.as_str())) {
            let names: Vec<String> = decl.inline.iter().map(|one| &one.name).chain([&decl.name]).cloned().collect();
            if below.get(&names).is_some_and(|others| *others != levels) {
                unclear.push(names);
            } else {
                below.insert(names, levels);
            }
        }
        // Of two `mod`s with one name, each under a `cfg`, a finding doesn't say which it is on.
        for names in unclear {
            below.remove(&names);
        }
        below.retain(|_, levels| !levels.is_empty());
        self.below = below;
    }

    /// The levels that the file of the module in which `node` is sets, when that is a `mod name;`.
    pub(crate) fn levels_below(&self, node: &SyntaxNode) -> &Trail {
        const NONE: &Trail = &Trail::new();
        if self.below.is_empty() {
            return NONE;
        }
        let mut modules = node.ancestors().filter_map(ast::Module::cast);
        let Some(module) = modules.next().filter(|m| m.item_list().is_none()) else { return NONE };
        let mut names: Vec<String> = [module].into_iter().chain(modules).filter_map(|m| module_name(&m)).collect();
        names.reverse();
        self.below.get(&names).unwrap_or(NONE)
    }

    /// How a file is had that the `include!` `decl` of [`Summary::made`] loads, in a file with this `summary` that is had as `self`.
    /// Whether the build script's `mod` is `pub` isn't known.
    pub(crate) fn of_included(&self, summary: &Summary, decl: &ModDecl) -> View {
        let mut above = self.above.clone();
        for more in [&summary.inner, &decl.above] {
            above.attrs = above.attrs.join(&more.attrs);
            above.test |= more.test;
            above.test_code |= more.test_code;
            above.cfg_test |= more.cfg_test;
        }
        let of_mod = Some(above.attrs.len() - decl.own);
        View {
            above,
            builds: self.builds,
            of_mod,
            of_crate: self.of_mod.map_or(self.above.attrs.len() + summary.inner.attrs.len(), |_| self.of_crate),
            private: true,
            open: false,
            hidden: false,
            mod_rs: true,
            host: self.host,
            unsure: true,
            elsewhere: false,
            below: BTreeMap::new(),
        }
    }

    /// How a file is had that an `include!` loads, in a file that is had as `self`: `of_file` are that one's `#![..]`s, and `around` the
    /// attributes around the `include!`, as [`attr_text`] writes them.
    #[cfg(feature = "types")]
    pub(crate) fn included(&self, of_file: &[String], around: &[String]) -> View {
        let mut above = self.above.clone();
        kept_texts(of_file, &mut above);
        let of_crate = if self.of_mod.is_none() { above.attrs.len() } else { self.of_crate };
        kept_texts(around, &mut above);
        let of_mod = Some(above.attrs.len());
        View { above, of_mod, of_crate, private: true, open: false, hidden: false, mod_rs: true, below: BTreeMap::new(), ..*self }
    }
}

/// More ways for a package to have a file than this are too many to lint it for. No package written by hand comes near it,
/// and without an end, modules that load each other twice by `#[path]` would double them at each step.
pub(crate) const MOST_VIEWS: usize = 256;

/// How many files a file may be in: real module trees are far shallower.
const DEEPEST: usize = 64;

/// What decides the `cfg`s of a crate in a run with flags of cargo's.
#[derive(Debug)]
struct Exact {
    on: Features,
    triple: Option<String>,
    builds: Builds,
}

/// For each file that a target's crate has, what it inherits, once for each way that differs.
#[derive(Debug, Default)]
pub(crate) struct ModTree {
    /// The root of each crate walked: a manifest is read once for all that ask for these.
    pub(crate) roots: Vec<PathBuf>,
    /// Each way with the package that has it, by its place among those walked.
    files: HashMap<PathBuf, Vec<(usize, View)>>,
    /// The files that a crate has in a way that isn't here: past [`MOST_VIEWS`] or [`DEEPEST`].
    cut: BTreeSet<PathBuf>,
    /// Where a `mod` looks for a file and there is none.
    absent: BTreeSet<PathBuf>,
    /// Those of them that aren't in the tree, each with the file that has the `mod`: nobody can say whether there is one.
    outside: BTreeSet<(PathBuf, PathBuf)>,
    /// The files that a `mod` loads if a `cfg_attr` says so. Their crate isn't known to have them.
    perhaps: BTreeSet<PathBuf>,
    /// Each file with a `mod` that a build may have and that has no file in the tree, and what rustc says of it.
    missing: BTreeSet<(PathBuf, String)>,
    /// Those that only some targets lack, and what rustc says of them there.
    lacking: BTreeSet<(PathBuf, String)>,
    /// The files that a build may have, by package, walked as such.
    built: HashSet<(PathBuf, usize)>,
    /// See [`ModTree::by_macros`].
    by_macros: HashMap<PathBuf, BTreeSet<Vec<String>>>,
    /// The crate that is walked, in a run with flags of cargo's.
    exact: Option<Exact>,
    /// The files whose views are [`View::elsewhere`].
    pub(crate) elsewhere: HashSet<PathBuf>,
    /// See [`ModTree::under`].
    #[cfg(feature = "types")]
    under: HashMap<PathBuf, HashSet<Trail>>,
}

impl ModTree {
    /// Walk every package in `packages` (directories with a `Cargo.toml`, each with the features that are on) from its
    /// targets' roots, reading each file's [`Summary`] from `summaries`. No file is read: a file with no
    /// summary declares nothing.
    #[must_use]
    pub(crate) fn walk<'a>(
        packages: impl IntoIterator<Item = (&'a Path, &'a Features)>,
        summaries: &HashMap<PathBuf, Summary>,
        files: &dyn Files,
    ) -> ModTree {
        let mut tree = ModTree::default();
        for (at, (package, on)) in packages.into_iter().enumerate() {
            for target in targets::built(package, files) {
                let of_host = files.units().filter(|_| target.host).map(|units| units.features_on_host(package));
                let on = of_host.as_ref().unwrap_or(on);
                tree.exact = files.units().map(|units| {
                    let triple = units.target().filter(|_| !target.host).cloned();
                    Exact { on: on.clone(), triple, builds: target.builds }
                });
                let attrs = if target.is_built(on) { Trail::new() } else { vec![format!("cfg({NEVER})")].into() };
                // Clippy looks at the path that cargo gives rustc, which starts at the workspace's root.
                let test_code = target.root.strip_prefix(files.root()).is_ok_and(|p| p.starts_with("tests"));
                let start = Inherited { attrs, test: target.test, test_code, cfg_test: false };
                let view = View {
                    above: start,
                    builds: target.builds,
                    of_mod: None,
                    of_crate: 0,
                    private: !target.edition_2015,
                    open: true,
                    hidden: false,
                    mod_rs: true,
                    host: target.host,
                    unsure: false,
                    elsewhere: false,
                    below: BTreeMap::new(),
                };
                // A target with `required-features` is built with them: `--all-features` does. Its files are judged so.
                let mut conds: Vec<String> = target.needs.iter().map(|f| format!("feature={f:?}")).collect();
                if target.test {
                    conds.push("test".to_string());
                }
                tree.file(&target.root, (at, view), (true, on, &conds.into()), (summaries, files), &mut Vec::new());
                tree.roots.push(target.root);
            }
        }
        tree.follow_macros(summaries, files);
        tree
    }

    /// Mark the views of each file that one of the [`Loaders`] in `summaries` may load, and of those that it loads in turn.
    pub(crate) fn mark_elsewhere(&mut self, summaries: &HashMap<PathBuf, Summary>, files: &dyn Files) {
        let mut all = Loaders::default();
        // The packages with what a build script wrote.
        let mut made: HashSet<usize> = HashSet::new();
        for (file, summary) in summaries.iter().filter(|(_, s)| !s.loaders.is_empty()) {
            all.extend(&summary.loaders);
            if summary.loaders.made {
                made.extend(self.views(file).iter().map(|(package, _)| *package));
            }
        }
        if all.is_empty() {
            return;
        }
        all.follow_links(files);
        // A run with flags of cargo's knows which crate has a file: that one may load any says nothing then.
        if files.units().is_some() {
            all.any = false;
            made.clear();
        }
        let may_be = |file: &Path, views: &[(usize, View)]| all.any || all.name(file) || views.iter().any(|(p, _)| made.contains(p));
        let mut todo: Vec<PathBuf> = self.files.iter().filter(|(file, views)| may_be(file, views)).map(|(file, _)| file.clone()).collect();
        self.elsewhere.extend(todo.iter().cloned());
        while let Some(file) = todo.pop() {
            for decl in summaries.get(&file).into_iter().flat_map(|s| &s.mods) {
                for (child, _) in [true, false].into_iter().flat_map(|beside| may_load(&file, beside, decl, files)) {
                    if self.elsewhere.insert(child.clone()) {
                        todo.push(child);
                    }
                }
            }
        }
        for file in &self.elsewhere {
            self.files.get_mut(file).into_iter().flatten().for_each(|(_, view)| view.elsewhere = true);
        }
    }

    /// Find [`ModTree::by_macros`]: what a crate's file declares in a macro, and all that such a file declares.
    fn follow_macros(&mut self, summaries: &HashMap<PathBuf, Summary>, files: &dyn Files) {
        let declaring = summaries.iter().filter(|(_, s)| !s.in_macros.is_empty());
        let ways = declaring.flat_map(|(file, _)| self.views(file).iter().map(move |(_, view)| (file.clone(), view.mod_rs)));
        let mut seen: HashSet<(PathBuf, bool)> = ways.collect();
        let mut todo: Vec<(PathBuf, bool, usize)> = seen.iter().map(|(file, mod_rs)| (file.clone(), *mod_rs, 0)).collect();
        while let Some((file, mod_rs, depth)) = todo.pop() {
            let Some(summary) = summaries.get(&file) else { continue };
            if summary.cut {
                self.cut.insert(file.clone());
            }
            // The walk followed the others of a crate's file.
            let plain: &[ModDecl] = if self.files.contains_key(&file) { &[] } else { &summary.mods };
            for (decl, (child, below)) in plain
                .iter()
                .chain(&summary.in_macros)
                .flat_map(|decl| may_load(&file, mod_rs, decl, files).into_iter().map(move |to| (decl, to)))
            {
                if self.files.contains_key(&child) {
                    continue;
                }
                let new = seen.insert((child.clone(), below));
                // A link to a directory above it gives a file no end of paths.
                if new && depth >= DEEPEST {
                    self.cut.insert(child);
                    continue;
                }
                self.by_macros.entry(child.clone()).or_default().insert(levels_on(decl));
                if new {
                    todo.push((child, below, depth + 1));
                }
            }
        }
    }

    /// Add `file`, had as `views` say, and what it loads, but for what the crates of `known` have: the files that are new here or had
    /// in one more way. What a `mod` in them finds no file for isn't noted.
    pub(crate) fn guess(
        &mut self,
        file: &Path,
        views: &[(usize, View)],
        known: &ModTree,
        (summaries, files): (&HashMap<PathBuf, Summary>, &dyn Files),
    ) -> Vec<PathBuf> {
        let mut one = ModTree::default();
        for of in views {
            one.file(file, of.clone(), (false, &Features::new(), &Trail::new()), (summaries, files), &mut Vec::new());
        }
        self.cut.extend(one.cut);
        let mut added = Vec::new();
        for (file, views) in one.files.into_iter().filter(|(file, _)| !known.files.contains_key(file)) {
            let have = self.files.entry(file.clone()).or_default();
            for view in views {
                if !have.contains(&view) {
                    have.push(view);
                }
            }
            added.push(file);
        }
        added
    }

    /// Say nothing of a file that isn't one of `these`, nor of one that is had in more ways than are followed: half a guess is none.
    pub(crate) fn keep(&mut self, these: &HashSet<PathBuf>) {
        self.files.retain(|file, views| these.contains(file) && views.len() <= MOST_VIEWS && !self.cut.contains(file));
        self.cut.clear();
    }

    /// The files that a `mod` among the tokens of a macro names, with those that they load: a crate may have them, and nobody
    /// knows what they inherit but the levels on the `mod` itself, which are here once for each that differs. None of them has
    /// [`ModTree::views`].
    pub(crate) fn by_macros(&self) -> &HashMap<PathBuf, BTreeSet<Vec<String>>> {
        &self.by_macros
    }

    /// What `file` inherits, once for each crate and `mod` that has it when they differ, with the crate's package; none
    /// when no target's crate has it.
    pub(crate) fn views(&self, file: &Path) -> &[(usize, View)] {
        self.files.get(file).map_or(&[], Vec::as_slice)
    }

    /// The predicates of every `cfg` above `file`, once for each `mod` or target that has it: a view has only those that nagz
    /// judges, which none on a target's name is.
    #[cfg(feature = "types")]
    pub(crate) fn under(&self, file: &Path) -> Vec<Vec<String>> {
        let mut all: Vec<Vec<String>> = self.under.get(file).into_iter().flatten().map(|cfgs| cfgs.iter().cloned().collect()).collect();
        all.sort_unstable();
        all
    }

    /// Whether no target's crate has any file.
    pub(crate) fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// Whether a `mod` looks for a file in `dir` or below it and finds none.
    pub(crate) fn lacks(&self, dir: &Path) -> bool {
        any_in(&self.absent, dir)
    }

    /// The files that a `mod` loads from outside of the tree, each with the file that has the `mod`.
    pub(crate) fn outside(&self) -> &BTreeSet<(PathBuf, PathBuf)> {
        &self.outside
    }

    /// Each file with a `mod` that a build may have and whose file isn't in the tree, and why: rustc refuses the crate.
    pub(crate) fn missing(&self) -> &BTreeSet<(PathBuf, String)> {
        &self.missing
    }

    /// Each file with a `mod` whose file only some targets lack, and why: a warning.
    pub(crate) fn lacking(&self) -> &BTreeSet<(PathBuf, String)> {
        &self.lacking
    }

    /// The files that a crate has, or may have by a `cfg_attr` or a macro, with those that these load.
    pub(crate) fn reached(&self, summaries: &HashMap<PathBuf, Summary>, files: &dyn Files) -> HashSet<PathBuf> {
        let perhaps = self.perhaps.iter().filter(|p| !self.files.contains_key(*p)).flat_map(|p| files_below(p, summaries, files));
        self.files.keys().chain(self.by_macros.keys()).cloned().chain(perhaps).collect()
    }

    /// The files whose answer, or that of the files below them, lacks a crate's.
    pub(crate) fn cut(&self) -> &BTreeSet<PathBuf> {
        &self.cut
    }

    /// Keep those of `places`, where a `mod` of `file` may have its file, that are outside the tree.
    fn look_outside(&mut self, file: &Path, places: &[PathBuf], files: &dyn Files) {
        let outside = places.iter().filter(|p| !is_too_long(p) && !inside(files.root(), p));
        self.outside.extend(outside.map(|p| (p.clone(), file.to_path_buf())));
    }

    /// `file`, as `view` has it. `root` says its modules live beside it, as a crate root's, a `mod.rs`'s or a
    /// `#[path]` file's do. `around` are the files that this one is in. `built` says whether a build of the package, with
    /// the features that are on, may have it.
    fn file(
        &mut self,
        file: &Path,
        (package, view): (usize, View),
        (built, on, conds): (bool, &Features, &Trail),
        (summaries, files): (&HashMap<PathBuf, Summary>, &dyn Files),
        around: &mut Vec<PathBuf>,
    ) {
        // rustc refuses a file that loads itself.
        if around.iter().any(|f| f == file) {
            return;
        }
        #[cfg(feature = "types")]
        self.under.entry(file.to_path_buf()).or_default().insert(conds.clone());
        let known = self.files.entry(file.to_path_buf()).or_default();
        let seen = known.iter().any(|(of, known)| *of == package && *known == view);
        // A way that is known is walked again only when a build may have it and the walks before had it in none.
        if seen && (!built || self.built.contains(&(file.to_path_buf(), package))) {
            return;
        }
        if !seen && (around.len() > DEEPEST || known.iter().filter(|(of, _)| *of == package).count() >= MOST_VIEWS) {
            self.cut.insert(file.to_path_buf());
            return;
        }
        if !seen {
            known.push((package, view.clone()));
        }
        if built {
            self.built.insert((file.to_path_buf(), package));
        }
        let Some(summary) = summaries.get(file) else { return };
        if summary.cut {
            self.cut.insert(file.to_path_buf());
        }
        // Each `mod` is under those of the modules around it: what those say is asked once.
        let mut known: [HashMap<usize, bool>; 2] = Default::default();
        let mut may_build = |cfgs: &Trail, test: bool| may_build([&summary.cfgs, cfgs], test, on, &mut known);
        let View { above: mut here, builds, of_mod, of_crate, private, open, mod_rs, host, unsure, .. } = view;
        here = here.then(&summary.inner);
        let of_crate = of_mod.map_or(here.attrs.len(), |_| of_crate);
        around.push(file.to_path_buf());
        let (mut for_tests, mut lacking) = (HashMap::new(), HashMap::new());
        let said = OnceCell::new();
        let is_said = |cfg: &String| {
            let read = || here.attrs.iter().filter_map(|a| predicate(a)).collect::<HashSet<&str>>();
            said.get_or_init(read).contains(cfg.as_str())
        };
        for decl in &summary.mods {
            let built = built && may_build(&decl.cfgs, here.test || decl.above.test);
            // The predicates of every build that has the `mod`.
            let mut has = conds.join(&summary.cfgs).join(&decl.cfgs);
            let for_test = here.test || decl.above.test;
            if for_test && [conds, &summary.cfgs, &decl.cfgs].into_iter().all(|list| list.all(&mut for_tests, |c| c != "test")) {
                has.push("test".to_string());
            }
            let inherit = || here.then(&decl.above);
            let below = |above: Inherited, mod_rs: bool, unsaid: bool| View {
                above,
                builds,
                of_mod: Some(here.attrs.len() + decl.above.attrs.len() - decl.own),
                of_crate,
                private: private && !decl.public,
                open: open && decl.open,
                hidden: decl.hidden,
                mod_rs,
                host,
                unsure: unsure || unsaid || !decl.unsaid.iter().all(is_said),
                elsewhere: false,
                below: BTreeMap::new(),
            };
            for (path, cfg) in &decl.cfg_paths {
                let place = places(file, mod_rs, (decl, Some(path)), files).collect::<Vec<_>>();
                let found = loads_by(file, mod_rs, decl, Some(path), files);
                let with = has.then(vec![cfg.clone()]);
                if found.is_none() && built {
                    let lacking = self.lacking_in(&with);
                    self.lost(file, decl, &place, lacking, files);
                }
                // Walked as the file of its name is, in the builds where the `cfg_attr` holds.
                if let Some(child) = &found {
                    let mut inherited = inherit();
                    let kept = format!("cfg({cfg})");
                    if may_leave_out(cfg) && !inherited.attrs.iter().any(|a| *a == kept) {
                        inherited.attrs.push(kept);
                    }
                    let view = below(inherited, true, false);
                    let built = built && may_build(&vec![cfg.clone()].into(), here.test || decl.above.test);
                    self.file(child, (package, view), (built, on, &with), (summaries, files), around);
                }
                self.perhaps.extend(found);
                self.look_outside(file, &place, files);
            }
            let Some(child) = loads(file, mod_rs, decl, files) else {
                let places: Vec<PathBuf> = places(file, mod_rs, (decl, decl.path.as_deref()), files).collect();
                if built {
                    // Only the builds where no `cfg_attr` gives it a path look for the file of its name.
                    let lacking = if decl.cfg_paths.is_empty() {
                        // Most are under the `cfg`s of the modules around them alone.
                        let key = (decl.cfgs.address(), for_test);
                        *lacking.entry(key).or_insert_with(|| self.lacking_in(&has))
                    } else {
                        self.lacking_in(&has.then(decl.cfg_paths.iter().map(|(_, cfg)| format!("not({cfg})")).collect()))
                    };
                    self.lost(file, decl, &places, lacking, files);
                }
                self.look_outside(file, &places, files);
                self.absent.extend(places.into_iter().filter(|p| !is_too_long(p)));
                continue;
            };
            let view = below(inherit(), modules_beside(decl, &child), !decl.cfg_paths.is_empty());
            self.file(&child, (package, view), (built, on, &has), (summaries, files), around);
        }
        around.pop();
    }

    /// Which targets lack the file of a `mod` that is in the builds where all of `cfgs` hold, and has none in the tree.
    fn lacking_in(&self, cfgs: &Trail) -> Targets {
        let Some(Exact { on, triple, builds }) = &self.exact else {
            return crate::cfg::targets_with(cfgs.iter().map(String::as_str));
        };
        let has = |test: bool| cfgs.iter().all(|cfg| crate::cfg::holds_here(cfg, test, on, triple.as_deref()) == Some(true));
        if builds.all().iter().any(|&test| has(test)) { Targets::All } else { Targets::None }
    }

    /// Note that `decl` in `file` finds none of `places` in the tree on the targets `lacking`. One outside of
    /// the tree is [`ModTree::outside`]'s. Where only some targets lack it, it is a warning: a crate may refuse the others
    /// with a `compile_error!`.
    fn lost(&mut self, file: &Path, decl: &ModDecl, places: &[PathBuf], lacking: Targets, files: &dyn Files) {
        let is_too_long = places.iter().any(|p| is_too_long(p));
        if !is_too_long && places.iter().any(|p| !inside(files.root(), p)) {
            return;
        }
        let names: Vec<String> =
            places.iter().filter(|_| !is_too_long).map(|p| format!("`{}`", p.strip_prefix(files.root()).unwrap_or(p).display())).collect();
        let names = if is_too_long { format!("whose path has more than {LONGEST} bytes") } else { names.join(" or ") };
        match lacking {
            Targets::None => {}
            Targets::Some(count, first) => {
                let of = crate::cfg::target_count();
                let why = format!(
                    "on {count} of {of} targets, such as {first}, rustc refuses its crate: there is no file for `mod {}`, {names}",
                    decl.name
                );
                self.lacking.insert((file.to_path_buf(), why));
            }
            Targets::All => {
                let why = format!("rustc refuses its crate: there is no file for `mod {}`, {names}", decl.name);
                self.missing.insert((file.to_path_buf(), why));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Memory;
    use ra_ap_syntax::SourceFile;

    fn attrs_of(text: &str) -> Inherited {
        let source = SourceFile::parse(text, Edition::Edition2024).tree();
        let mut out = Inherited::default();
        kept(source.attrs(), &mut out);
        out
    }

    #[test]
    fn keeps_allows_and_cfg_test_and_drops_the_rest() {
        let got = attrs_of("#![allow(clippy::unwrap_used)]\n#![doc = \"x\"]\n#![cfg(test)]\n#![cfg_attr(test, allow(clippy::todo))]\n");
        assert_eq!(got.attrs.names(), ["allow(clippy::unwrap_used)", "cfg_attr(test,allow(clippy::todo))"]);
        assert!(got.test);
    }

    #[test]
    fn an_attribute_s_text_has_no_comment_and_no_reason() {
        let text = "#![allow(a /*, b, */, // c\n d, reason = \"e, f) g\")]\n#![warn(a, reason = r#\"b, \" c\"#)]\n#![cfg_attr(feature = \"a b\", deny(c))]\n";
        let got: Vec<String> = SourceFile::parse(text, Edition::Edition2024).tree().attrs().map(|a| attr_text(&a)).collect();
        assert_eq!(got, ["allow(a,d,reason=\"\")", "warn(a,reason=\"\")", "cfg_attr(feature=\"a b\",deny(c))"]);
    }

    /// Files that load the next one twice, each time with another attribute.
    #[test]
    fn a_file_has_an_end_to_the_ways_it_inherits() {
        let lints = crate::Lint::ALL;
        let twice = |i: usize| {
            let lint = lints[i % lints.len()].name();
            format!(
                "#[allow({lint})]\n#[path = \"{}.rs\"]\nmod a;\n#[path = \"{}.rs\"]\nmod b;\n#[path = \"lib.rs\"]\nmod c;\n",
                i + 1,
                i + 1
            )
        };
        let named = (0..60).map(|i| (PathBuf::from(if i == 0 { "src/lib.rs".into() } else { format!("src/{i}.rs") }), twice(i)));
        let texts: HashMap<PathBuf, String> =
            named.chain([(PathBuf::from("Cargo.toml"), "[package]\nname = \"a\"\n".to_string())]).collect();
        let files = crate::Memory::new(texts.iter().map(|(p, t)| (p.clone(), t.as_bytes().to_vec())));
        let summaries = texts.iter().map(|(p, t)| (p.clone(), summarize(t))).collect();
        let tree = ModTree::walk([(Path::new(""), &Features::new())], &summaries, &files);
        let count = |file: &str| tree.views(Path::new(file)).len();
        assert_eq!((count("src/lib.rs"), count("src/1.rs"), count("src/4.rs")), (1, 2, 16));
        assert_eq!(count("src/59.rs"), MOST_VIEWS);
        // What is lost there isn't lost in silence.
        assert!(tree.cut().contains(Path::new("src/59.rs")) && !tree.cut().contains(Path::new("src/4.rs")));
    }

    #[test]
    fn only_what_nagz_reads_makes_a_way_of_its_own() {
        let got = attrs_of(
            "#![allow(unused_variables)]\n#![cfg_attr(docsrs, feature(a))]\n#![cfg_attr(test, warn(let_underscore))]\n#![cfg(not(miri))]\n",
        );
        assert!(got.is_empty(), "{got:?}");
        // A `cfg` that some build lacks does: a level under a `cfg_attr` may not be there with it.
        let got = attrs_of("#![cfg(unix)]\n#![cfg(feature = \"a\")]\n#![cfg(miri)]\n#![cfg(all(test, unix))]\n#![deny(warnings)]\n");
        assert_eq!(got.attrs.names(), ["cfg(unix)", "cfg(feature=\"a\")", "cfg(miri)", "cfg(all(test,unix))", "deny(warnings)"]);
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
    fn a_cfg_with_too_many_names_to_try_does_not_need_test() {
        // 12 names, and `not(test)` is one more.
        let names: String = (0..11).map(|i| format!("feature = \"{i}\", ")).collect();
        assert!(!attrs_of(&format!("#![cfg(any({names}feature = \"test\"))]\n")).test);
        assert!(attrs_of("#![cfg(all(unix, test))]\n").test);
    }

    /// A caller may give as many directories that can't be listed as the tree has links, and a crate may lack as many files.
    #[test]
    fn asking_what_a_directory_lacks_looks_at_one_path() {
        let tree = ModTree { absent: (0..2_000).map(|i| PathBuf::from(format!("src/m{i}/x.rs"))).collect(), ..ModTree::default() };
        let mut found = 0;
        let steps = crate::work::steps(|| {
            found = (0..3_000).filter(|i| tree.lacks(Path::new(&format!("src/m{i}")))).count();
        });
        assert_eq!((found, steps), (2_000, 3_000));
        assert!(tree.lacks(Path::new("src")) && tree.lacks(Path::new("src/m1/x.rs")) && !tree.lacks(Path::new("src/m")));
    }

    #[test]
    fn a_module_s_name_is_its_file_s() {
        let mods = plain::summarize("mod gen;\nmod r#type;\nmod async { mod r#gen; }\nmod b;\n").mods;
        let names: Vec<(&[String], &str)> = mods.iter().map(|m| (m.inline.as_slice(), m.name.as_str())).collect();
        assert_eq!(names, [(&[][..], "gen"), (&[], "type"), (&["async".to_string()], "gen"), (&[], "b")]);
    }

    #[test]
    fn a_module_in_a_macro_s_tokens_is_where_the_tokens_say() {
        let text = "cfg_if! { if #[cfg(unix)] { pub(crate) mod a; mod in_it { #[path = \"p/x.rs\"] mod b; fn f() { g(); } mod c; } } else {\n\
                    #[cfg_attr(windows, path = \"w.rs\")] mod r#type; } }\n\
                    mod out { m! { #[path = \"d\"] mod e { mod f; } } }\n\
                    macro_rules! n { ($($i:ident)*) => { $(mod $i;)* mod g; } }\n\
                    #[path = \"no.rs\"] struct S; fn body() { m! { mod h; } } mod last;\n";
        let summary = plain::summarize(text);
        let shown = |m: &plain::ModDecl| {
            let given: Vec<&str> = m.path.iter().chain(m.cfg_paths.iter().map(|(p, _)| p)).map(String::as_str).collect();
            format!("{}/{} {}", m.inline.join("/"), m.name, given.join(" "))
        };
        let got: Vec<String> = summary.in_macros.iter().map(shown).collect();
        assert_eq!(got, ["/a ", "in_it/b p/x.rs", "in_it/c ", "/type w.rs", "out/e/f ", "/g "]);
        assert_eq!(summary.in_macros[4].inline_paths, [None, Some("d".to_string())]);
        assert_eq!(summary.mods.iter().map(shown).collect::<Vec<_>>(), ["/last "]);
    }

    /// Only the levels on the `mod` itself: not its other attributes, nor those of a module that the tokens open around it.
    #[test]
    fn a_module_in_a_macro_s_tokens_has_the_levels_on_it() {
        let text = "#![warn(clippy::todo)]\nm! { #[cfg(test)] #[allow(clippy::todo)] #[doc = \"x\"] #[path = \"b.rs\"] pub mod a;\n\
                    #[deny(clippy::todo)] mod o { #[cfg_attr(test, warn(clippy::todo))] mod c; mod d; } }\n";
        let summary = plain::summarize(text);
        let got: Vec<(&str, &[String])> = summary.in_macros.iter().map(|m| (m.name.as_str(), m.above.attrs.as_slice())).collect();
        let (allow, warn) = (["allow(clippy::todo)".to_string()], ["cfg_attr(test,warn(clippy::todo))".to_string()]);
        assert_eq!(got, [("a", &allow[..]), ("c", &warn[..]), ("d", &[][..])]);
        assert!(summary.in_macros.iter().all(|m| m.own == m.above.attrs.len() && !m.above.test));
    }

    #[test]
    fn nothing_kept_is_empty() {
        assert!(attrs_of("#![doc = \"x\"]\n").is_empty());
    }

    /// A file with no `mod` has a summary for what it says of its own.
    #[test]
    fn a_file_s_levels_are_in_its_summary_and_what_sets_none_needs_no_parse() {
        assert_eq!(summarize("#![allow(clippy::todo)]\nfn f() {}\n").inner.attrs.names(), ["allow(clippy::todo)"]);
        for text in ["//! a\n\n#![ cfg_attr(test, allow(x))]\n", "/* a */ #![deny(x)]", "\u{feff}#!/bin/x\n#! [no_std]\n#![warn(x)]\n"] {
            assert!(may_say_of_its_mod(text), "{text}");
        }
        for text in
            ["#![no_std]\n#![doc = \"a\"]\n#[allow(x)]\nfn f() {}\n", "// #![allow(x)]\nfn f() {}\n", "mod a {\n    #![allow(x)]\n}\n", ""]
        {
            assert!(!may_say_of_its_mod(text), "{text}");
        }
    }

    /// Two `mod`s of one name, each under a `cfg`: what their files say counts only when it is the same.
    #[test]
    fn of_two_modules_with_one_name_no_file_s_levels_are_taken_unless_they_agree() {
        let allow = "#![allow(clippy::todo)]\n";
        let below = |b: &str| {
            let lib = "#[cfg(unix)]\nmod a;\n#[cfg(windows)]\n#[path = \"b.rs\"]\nmod a;\nmod c;\n";
            let files = [("lib.rs", lib), ("a.rs", allow), ("b.rs", b), ("c.rs", allow)];
            let summaries: HashMap<PathBuf, Summary> = files.iter().map(|(p, t)| (PathBuf::from(p), summarize(t))).collect();
            let memory = Memory::new(files.map(|(p, t)| (PathBuf::from(p), t.as_bytes().to_vec())));
            let root = Path::new("lib.rs");
            let mut view = View {
                above: Inherited::default(),
                builds: Builds::Both,
                of_mod: None,
                of_crate: 0,
                private: true,
                open: false,
                hidden: false,
                mod_rs: true,
                host: false,
                unsure: false,
                elsewhere: false,
                below: BTreeMap::new(),
            };
            view.look_below(root, &summaries[root], (&summaries, &leveled(&summaries)), &memory);
            view.below.into_keys().map(|names| names.join("::")).collect::<Vec<_>>()
        };
        assert_eq!(below(""), ["c"]);
        assert_eq!(below(allow), ["a", "c"]);
    }

    const ITEMS: &str = "macro_rules! items { ($($i:item)*) => { $($i)* }; }\n";
    const NAMES: &str = "macro_rules! names { ($($n:ident)*) => { $(pub mod $n;)* }; }\n";
    const QUIET: &str = "macro_rules! quiet { ($($i:item)*) => { $(#[allow(clippy::zero_prefixed_literal)] $i)* }; }\n";
    const ALLOW: &str = "#[allow(clippy::zero_prefixed_literal)]\n";
    const ONE: &str = "pub const A: u8 = 01;\n";

    /// Where a `01` is found in `files`, on this machine.
    fn ones(files: &[(&str, &str)]) -> Vec<String> {
        crate::crate_lints::tests::found_here(files, crate::Lint::ZeroPrefixedLiteral)
    }

    /// Each as clippy 1.100.1 has it (2026-12-30).
    #[test]
    fn a_module_that_a_macro_writes_has_the_levels_of_its_place() {
        let a = ("src/a.rs", ONE);
        for (lib, found) in [
            (format!("{ITEMS}items! {{ pub mod a; }}\n"), &["src/a.rs:1"][..]),
            (format!("{QUIET}quiet! {{ pub mod a; }}\n"), &[]),
            (format!("{ITEMS}items! {{ {ALLOW} pub mod a; }}\n"), &[]),
            // rustc gives a call no level.
            (format!("{ITEMS}{ALLOW}items! {{ pub mod a; }}\n"), &["src/a.rs:1"]),
            (format!("{ITEMS}#[cfg(any())]\nitems! {{ pub mod a; }}\n"), &[]),
            // The word that keeps a file's macros from being expanded for lints.
            (format!("// The msrv.\n{QUIET}quiet! {{ pub mod a; }}\n"), &[]),
            // The last definition before the call is its macro.
            (format!("{QUIET}macro_rules! quiet {{ ($i:item) => {{ $i }}; }}\nquiet! {{ pub mod a; }}\n"), &["src/a.rs:1"]),
            // One in what another writes, of either.
            (format!("{ITEMS}{QUIET}items! {{ quiet! {{ pub mod a; }} }}\n"), &[]),
            (format!("{ITEMS}macro_rules! w {{ ($($i:item)*) => {{ $(#[cfg(any())] $i)* }}; }}\nw! {{ items! {{ pub mod a; }} }}\n"), &[]),
        ] {
            assert_eq!(ones(&[("src/lib.rs", &lib), a]), found, "{lib}");
        }
        let inline = format!("{ITEMS}{ALLOW}pub mod i {{ items! {{ pub mod a; }} }}\n");
        assert_eq!(ones(&[("src/lib.rs", &inline), ("src/i/a.rs", ONE)]), [""; 0]);
    }

    /// rustc takes a string that is given as an `expr` in an attribute, in what another macro hands on too.
    #[test]
    fn a_path_that_a_macro_is_given_as_an_expression_is_followed() {
        assert_eq!(without_parentheses(r#"cfg_attr(a=(("b)")),path=("c"),d="=(e)")"#), r#"cfg_attr(a="b)",path="c",d="=(e)")"#);
        for path in ["#[path = $p]", "#[cfg_attr(all(), path = $p)]"] {
            let rules = format!("macro_rules! load {{ ($n:ident, $p:expr) => {{ {path} pub mod $n; }}; }}\n");
            for call in ["load!(a, \"imp/x.rs\");", "macro_rules! deep { ($p:expr) => { load!(a, $p); }; }\ndeep!(\"imp/x.rs\");"] {
                let lib = format!("{rules}{ALLOW}pub mod quiet {{}}\n{call}\n");
                let files = [("Cargo.toml", "[package]\nname = \"p\"\nedition = \"2024\"\n"), ("src/lib.rs", &lib), ("src/imp/x.rs", ONE)];
                let files = Memory::new(files.map(|(path, text)| (PathBuf::from(path), text.as_bytes().to_vec())));
                let report = crate::lint_files(&files, &crate::Config::with_every_preview(), &mut crate::Cache::default(), 1);
                assert_eq!((report.unchecked(), report.alone), (Vec::new(), Vec::new()), "{lib}");
            }
        }
    }

    /// An `include!` by another name may load any file, also beside a macro that writes a `mod`.
    #[test]
    fn a_renamed_include_still_counts_where_a_macro_writes_a_module() {
        let lib =
            format!("{ITEMS}use std::include as inc;\nitems! {{ mod b; }}\n#[cfg(any())]\nmod a;\nmod i {{ super::inc!(\"a.rs\"); }}\n");
        assert_eq!(ones(&[("src/lib.rs", &lib), ("src/a.rs", ONE), ("src/b.rs", "")]), ["src/a.rs:1"]);
    }

    /// The macro is of another file, by its name, a path or a `use`, and the module's name is what the call gives.
    #[test]
    fn a_module_is_written_by_a_macro_of_another_file() {
        let shared = format!("{NAMES}{QUIET}pub(crate) use names;\n");
        let lib = format!("#[macro_use]\nmod mac;\n{ALLOW}pub mod x;\npub mod y;\n");
        let (mac, x_a, y_a, y_b) = (("src/mac.rs", shared.as_str()), ("src/x/a.rs", ONE), ("src/y/a.rs", ONE), ("src/y/b.rs", ONE));
        for call in ["names!(a);\n", "crate::mac::names!(a);\n", "use crate::mac::names;\nnames!(a);\n"] {
            let files =
                [("src/lib.rs", lib.as_str()), mac, ("src/x.rs", call), x_a, ("src/y.rs", "names!(a);\nquiet! { mod b; }\n"), y_a, y_b];
            assert_eq!(ones(&files), ["src/y/a.rs:1"], "{call}");
        }
    }

    /// The next macro, or its call, is in a file that the last one loads.
    #[test]
    fn a_module_that_a_macro_writes_may_have_the_next_one() {
        let lib = format!("{ITEMS}{ALLOW}pub mod q {{ items! {{ pub mod a; }} }}\n");
        let deep = [("src/lib.rs", lib.as_str()), ("src/q/a.rs", "items! { mod b; }\n"), ("src/q/a/b.rs", "items! { mod c; }\n")];
        assert_eq!(ones(&[&deep[..], &[("src/q/a/b/c.rs", ONE)]].concat()), [""; 0]);
        let one = "macro_rules! one { () => { pub const A: u8 = 01; }; }\n";
        let lib = format!("{ITEMS}items! {{ #[macro_use] mod mac; }}\nmod a;\n");
        assert_eq!(ones(&[("src/lib.rs", &lib), ("src/mac.rs", one), ("src/a.rs", "one!();\n")]), ["src/mac.rs:1"]);
        let lib = format!("{one}{ITEMS}items! {{ mod a; }}\n");
        assert_eq!(ones(&[("src/lib.rs", &lib), ("src/a.rs", "one!();\n")]), ["src/lib.rs:1"]);
        // One that loads itself by a macro ends.
        let lib = format!("{ITEMS}mod a;\n");
        assert_eq!(
            ones(&[("src/lib.rs", &lib), ("src/a.rs", "items! { #[path = \"a.rs\"] mod a; }\nconst A: u8 = 01;\n")]),
            ["src/a.rs:2"]
        );
    }

    /// A `cfg_if!` of the crate's own calls itself for each of its branches.
    #[test]
    fn a_macro_with_many_branches_writes_the_module_of_each() {
        let rules = "macro_rules! pick {\n    ($(if #[cfg($m:meta)] { $($i:item)* })else*) => { pick! { @ () ; $(($m) ($($i)*),)* } };\n    (@ ($($n:meta,)*) ;) => {};\n    (@ ($($n:meta,)*) ; ($m:meta) ($($i:item)*), $($rest:tt)*) => {\n        pick! { @each cfg(all($m, not(any($($n),*)))), $($i)* }\n        pick! { @ ($($n,)* $m,) ; $($rest)* }\n    };\n    (@each $m:meta, $($i:item)*) => { $(#[$m] $i)* };\n}\n";
        let branch = |i: usize| format!("if #[cfg({})] {{ mod m{i}; }}", if i < 30 { format!("k{i}") } else { "all()".to_string() });
        let lib = format!("{rules}pick! {{ {} }}\n", (0..32).map(branch).collect::<Vec<_>>().join(" else "));
        let names: Vec<String> = (0..32).map(|i| format!("src/m{i}.rs")).collect();
        let mut files: Vec<(&str, &str)> = names.iter().map(|name| (name.as_str(), ONE)).collect();
        files.push(("src/lib.rs", &lib));
        // The first branch that holds has the only one that is built.
        assert_eq!(ones(&files), ["src/m30.rs:1"]);
    }

    /// The second run has what the macros write from the cache, and asks again when only a definition in another file changes.
    #[test]
    fn what_a_macro_writes_is_kept_by_the_text_of_its_definition() {
        let run = |mac: &str, cache: &mut crate::Cache| {
            let files = [("Cargo.toml", "[package]\nname = \"p\"\n"), ("src/lib.rs", "#[macro_use]\nmod mac;\nquiet! { mod a; }\n")];
            let files = files.into_iter().chain([("src/mac.rs", mac), ("src/a.rs", ONE)]);
            let files = files.map(|(path, text)| (PathBuf::from(path), text.as_bytes().to_vec()));
            let report = crate::lint_files(&Memory::new(files), &crate::Config::with_every_preview(), cache, 1);
            report.findings.iter().filter(|(_, f)| f.lint == crate::Lint::ZeroPrefixedLiteral).count()
        };
        let mut cache = crate::Cache::default();
        let loud = ITEMS.replace("items", "quiet");
        assert_eq!([QUIET, QUIET, &loud, QUIET].map(|mac| run(mac, &mut cache)), [0, 0, 1, 0]);
    }
}
