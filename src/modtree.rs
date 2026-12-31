//! The module tree: what a file inherits from the `mod` declarations that reach it.
//!
//! A file doesn't see the attributes of the file that declares it. rustc does: an
//! `#![allow(..)]` in `a.rs` covers `a/b.rs` after `mod b;`, and `#[cfg(test)] mod b;` makes all
//! of `b` test code. So each package's targets are walked from their roots ([`crate::targets`]), following
//! `mod x;` to `x.rs`, `x/mod.rs` or a `#[path]`, and each file reached gets the attributes above
//! it. Only attributes that change an answer are kept: the lint levels, `cfg_attr` and `cfg(test)`.

use crate::builds::{Features, NEVER, may_have};
use crate::cfg::Targets;
use crate::config::sets_a_level;
use crate::files::{Files, normalize};
use crate::needed::any_in;
use crate::nesting;
use crate::source::{cfg_attr, head_start, is_cfg_test, is_test_attr, needs_test, predicate};
use crate::syntax::arguments::{self, StdNames};
use crate::targets::{self, Builds};
use crate::work::step;
use ra_ap_syntax::ast::{self, HasAttrs, HasModuleItem, HasName, HasVisibility, SourceFile, VisibilityKind};
use ra_ap_syntax::{AstNode, AstToken, Edition, NodeOrToken, SyntaxKind, SyntaxNode, SyntaxToken, TextRange, TextSize};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::path::{Component, Path, PathBuf};

/// What a file inherits from the modules above it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Inherited {
    /// The attributes above the file, outermost first, as `allow(clippy::x)` (no `#`, brackets or
    /// spaces), and `cfg(all(test,..))`: those that set the level of a lint nagz knows or leave it out of a build. The file's own inner attributes aren't here: the file has those.
    pub attrs: Vec<String>,
    /// The file is compiled only for tests, where a `cfg_attr(test, ..)` applies: it is an integration test's, or a
    /// module above it has a `#[cfg(..)]` that needs `test`.
    pub test: bool,
    /// The file is what clippy calls test code, which `allow-unwrap-in-tests` and the like are about: a module above it
    /// has a `#[cfg(test)]` and nothing more in that `cfg`, or its crate is in the workspace's own `tests` directory.
    pub test_code: bool,
    /// A module above the file has a `#[cfg(test)]` and nothing more in that `cfg`, wherever its crate is.
    pub cfg_test: bool,
}

impl Inherited {
    /// Whether nothing is inherited.
    #[must_use]
    pub fn is_empty(&self) -> bool {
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
    for text in texts {
        let text = text.clone();
        out.test |= needs_test(&text);
        out.test_code |= is_test_attr(&text);
        out.cfg_test |= is_cfg_test(&text);
        if text == "cfg(test)" {
            // Said by `test`.
        } else if let Some(predicate) = text.strip_prefix("cfg(").and_then(|t| t.strip_suffix(')')) {
            if may_leave_out(predicate) && !out.attrs.contains(&text) {
                out.attrs.push(text);
            }
        } else if sets_a_level(&text) || gives_a_cfg(&text) {
            out.attrs.push(text);
        }
    }
}

/// Whether a build may lack `decl` by a `cfg` that isn't among the attributes above it, in a file with `above` over it: that of a
/// `cfg_attr(.., path = ..)` on an inline module, which is in its `cfgs` alone.
fn has_an_unsaid_cfg(decl: &ModDecl, above: &Inherited) -> bool {
    let said = |cfg: &str| above.attrs.iter().chain(&decl.above.attrs).any(|a| predicate(a) == Some(cfg));
    decl.cfgs.iter().any(|cfg| cfg != "test" && may_leave_out(cfg) && !said(cfg))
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

/// One `mod name;` in a file: where it is and what it hands down.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModDecl {
    /// The inline modules around it, outermost first.
    pub inline: Vec<String>,
    /// The `#[path]` of each of them that has one, at its place in `inline`: the directory of its modules.
    #[serde(default)]
    pub inline_paths: Vec<Option<String>>,
    pub name: String,
    /// `#[path = ".."]`, if it has one.
    pub path: Option<String>,
    /// The paths that a `cfg_attr` may give it, each with the predicate that gives it.
    pub cfg_paths: Vec<(String, String)>,
    /// The kept attributes of the inline modules around it and of the declaration itself.
    pub above: Inherited,
    /// How many of the last in `above` are the declaration's own.
    pub own: usize,
    /// It is `pub`, or an inline module around it is.
    pub public: bool,
    /// It or an inline module around it has a `#[macro_use]`: the file's macros reach what follows it.
    pub macro_use: bool,
    /// The predicates of every `cfg` on it and on the inline modules around it, `#![cfg(..)]`s in them included.
    #[serde(default)]
    pub cfgs: Vec<String>,
    /// It and every inline module around it is plain `pub`, or handed on by a `pub use name::*;`: nothing in it is private to
    /// a module of this file.
    #[serde(default)]
    pub open: bool,
    /// The declaration has `#[doc(hidden)]`, or a `cfg_attr` that may give it: clippy reads the declaration's attributes and the
    /// file's inner docs as one list, and skips the docs of what is hidden.
    #[serde(default)]
    pub hidden: bool,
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
                in_tokens(ast::TokenTree::cast(tokens), &[], &mut decls);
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
pub struct Summary {
    /// What the file's own `#![..]`s hand down to its modules, and say of its `mod` in another file.
    pub inner: Inherited,
    /// The predicates of the file's own `#![cfg(..)]`s.
    #[serde(default)]
    pub cfgs: Vec<String>,
    pub mods: Vec<ModDecl>,
    /// The `mod name;`s written among the tokens of the macros called or defined where items are, as `cfg_if!` has them. Where
    /// each is counts, and the levels written on it: nobody knows what the macro makes of the rest, so nothing else is handed down.
    ///
    /// It has no `serde(default)`: a build that doesn't know the field writes a cache back without it, and such a cache must not
    /// answer that there are none.
    pub in_macros: Vec<ModDecl>,
    /// Each `include!` of a file in `OUT_DIR` where items are, as a `mod` with no name in its place: a build script may write
    /// `mod`s there ([`crate::generated`]). It has no `serde(default)` for the reason above.
    pub made: Vec<ModDecl>,
    pub macros: StdNames,
    /// It has no `serde(default)` for the reason above.
    pub loaders: Loaders,
    /// The text has a `macro_rules!`, which a file that renames a macro of std's may not know the names of.
    pub has_rules: bool,
    /// Where its `macro_rules!` and its `mod`s are among its items ([`crate::shared_macros`]). A change of these alone reaches no other
    /// file by itself. It has no `serde(default)` for the reason above.
    pub scopes: Scopes,
}

impl Summary {
    /// Whether this hands the same to the files below as `other`, so that a change from one to the other reaches none of them: where a
    /// macro is, is for the crate's pass to ask.
    pub(crate) fn hands_down_the_same(&self, other: &Summary) -> bool {
        let without = |summary: &Summary| Summary { scopes: Scopes::default(), ..summary.clone() };
        self == other || (self.scopes != other.scopes && without(self) == without(other))
    }
}

/// The macros and the modules that a file has among its items, in their order.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Scopes {
    /// The file has a `#![macro_use]`, in a `cfg_attr` too: its `mod` hands its macros on.
    pub macro_use: bool,
    pub items: Vec<Scoped>,
}

/// One of [`Scopes`]. Places are in bytes. `sure` is whether every build that has the file has it, as far as the `cfg`s on it say.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Scoped {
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
        path: Vec<String>,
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
pub fn summarize(text: &str) -> Summary {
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
    let plain = || summary.mods.iter().all(|m| m.inline_paths.is_empty()) && file_modules(text).count() == summary.mods.len();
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
    summary.cfgs = cfgs_of(&texts);
    summary.scopes.macro_use = texts.iter().any(|t| t.contains("macro_use"));
    let none = Inherited::default();
    let around = Around { above: &none, cfgs: &[], public: false, macro_use: false, open: true, end: None };
    collect(source.items(), &mut Vec::new(), &around, written, summary);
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
    pub(crate) path: Vec<String>,
    /// `None` for a `*`.
    pub(crate) name: Option<String>,
}

/// All that `tree` gives a name to.
pub(crate) fn imports(tree: &ast::UseTree) -> Vec<Import> {
    fn add(tree: &ast::UseTree, above: &[String], out: &mut Vec<Import>) {
        let mut path = above.to_vec();
        if let Some(of) = tree.path() {
            let Some(of) = crate::outline::segments(&of) else { return };
            path.extend(of);
        }
        if let Some(list) = tree.use_tree_list() {
            list.use_trees().for_each(|t| add(&t, &path, out));
        } else if tree.star_token().is_some() {
            out.push(Import { path, name: None });
        } else if let Some(new) = tree.rename() {
            // `as _` gives it none.
            let name = new.name().map(|n| n.text().trim_start_matches("r#").to_string());
            out.extend(name.map(|name| Import { path, name: Some(name) }));
        } else if let Some(name) = path.iter().rfind(|n| *n != "self").cloned() {
            out.push(Import { path, name: Some(name) });
        }
    }
    let mut out = Vec::new();
    add(tree, &[], &mut out);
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

/// What is around the items that [`collect`] reads.
struct Around<'a> {
    /// The kept attributes, and the predicates of every `cfg`, of the inline modules around them.
    above: &'a Inherited,
    cfgs: &'a [String],
    /// See [`ModDecl`].
    public: bool,
    macro_use: bool,
    open: bool,
    /// Where the call ends that writes them, for what isn't in the file itself.
    end: Option<u32>,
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

fn collect(
    items: impl Iterator<Item = ast::Item>,
    inline: &mut Vec<(String, Option<String>)>,
    around: &Around<'_>,
    written: &Written,
    out: &mut Summary,
) {
    let mut items_here = Vec::new();
    placed(items, (&[], around.end), written, &mut items_here);
    let handed_on = reexported(items_here.iter().map(|placed| &placed.item));
    // The `use`s without a visibility, and whether one that has it ends in a `*`.
    let (mut private, mut has_star) = (Vec::new(), false);
    for Placed { item, on: on_call, end: end_of_call } in items_here {
        let (mut above, mut cfgs) = (Cow::Borrowed(around.above), Cow::Borrowed(around.cfgs));
        if !on_call.is_empty() {
            kept_texts(&on_call, above.to_mut());
            cfgs.to_mut().extend(cfgs_of(&on_call));
        }
        let module = match item {
            ast::Item::Module(module) => module,
            ast::Item::MacroCall(call) => {
                in_tokens(call.token_tree(), inline, &mut out.in_macros);
                out.made.extend(made_by_a_script(&call, inline, (&above, &cfgs)));
                continue;
            }
            ast::Item::MacroRules(rules) => {
                in_tokens(rules.token_tree(), inline, &mut out.in_macros);
                out.scopes.items.extend(definition(&rules, end_of_call));
                continue;
            }
            // Only the modules below have it, which isn't followed.
            ast::Item::Use(of) if of.visibility().is_none() => {
                private.push(of);
                continue;
            }
            ast::Item::Use(of) => {
                has_star |= hand_on(&of, on_call.is_empty(), &mut out.scopes.items);
                continue;
            }
            _ => continue,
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
        let mut on = cfgs.into_owned();
        on.extend(cfgs_of(&texts));
        if let Some(list) = module.item_list() {
            // An inline module's own `#![..]` sit in its item list.
            let inner: Vec<String> = list.attrs().map(|a| attr_text(&a)).collect();
            kept_texts(&inner, &mut here);
            on.extend(cfgs_of(&inner));
            let of_scope = Scoped::Open {
                name: name.trim_start_matches("r#").to_string(),
                macro_use: its_own || inner.iter().any(|t| t.contains("macro_use")),
                sure: sure && !inner.iter().any(|t| t.starts_with("cfg")),
            };
            // Its modules live in the directory of its name, or in the one its `#[path]` names.
            // A `cfg_attr(.., path = ..)` names another directory in the builds where it holds.
            let given = if path_attr(&texts).is_some() { Vec::new() } else { cfg_paths(&texts) };
            for (path, cfg) in &given {
                let mut with = on.clone();
                with.push(cfg.clone());
                inline.push((name.clone(), Some(path.clone())));
                out.scopes.items.push(of_scope.clone());
                collect(
                    list.items(),
                    inline,
                    &Around { above: &here, cfgs: &with, public, macro_use, open, end: end_of_call },
                    written,
                    out,
                );
                out.scopes.items.push(Scoped::Close { end });
                inline.pop();
            }
            on.extend(given.iter().map(|(_, cfg)| format!("not({cfg})")));
            inline.push((name, path_attr(&texts)));
            out.scopes.items.push(of_scope);
            collect(list.items(), inline, &Around { above: &here, cfgs: &on, public, macro_use, open, end: end_of_call }, written, out);
            out.scopes.items.push(Scoped::Close { end });
            inline.pop();
        } else {
            let (inline, inline_paths) = around_it(inline);
            out.scopes.items.push(Scoped::File { module: out.mods.len(), end, macro_use: its_own, sure });
            out.mods.push(ModDecl {
                inline,
                inline_paths,
                name,
                path: path_attr(&texts),
                cfg_paths: cfg_paths(&texts),
                above: here,
                own,
                public,
                macro_use,
                cfgs: on,
                open,
                hidden,
            });
        }
    }
    if has_star {
        hide(&private, &mut out.scopes.items);
    }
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

/// The [`Summary::made`] of `call`, in the modules `inline` that hand down `above` and are under `cfgs`.
fn made_by_a_script(call: &ast::MacroCall, inline: &[(String, Option<String>)], (above, cfgs): (&Inherited, &[String])) -> Option<ModDecl> {
    let name = call.path()?.segment()?.name_ref()?;
    if name.text() != "include" || !call.token_tree()?.syntax().text().to_string().contains("OUT_DIR") {
        return None;
    }
    // rustc gives a macro's call no level.
    let texts: Vec<String> = call.attrs().map(|a| attr_text(&a)).filter(|t| t.starts_with("cfg(")).collect();
    let mut above = above.clone();
    kept_texts(&texts, &mut above);
    let (inline, inline_paths) = around_it(inline);
    Some(ModDecl {
        inline,
        inline_paths,
        name: String::new(),
        path: None,
        cfg_paths: Vec::new(),
        above,
        // Those of the `mod` that loads what it includes are in what the build script wrote.
        own: 0,
        public: false,
        macro_use: false,
        cfgs: cfgs.iter().cloned().chain(cfgs_of(&texts)).collect(),
        open: false,
        hidden: false,
    })
}

/// The names of the modules `inline` and their `#[path]`s, as a [`ModDecl`] has them.
fn around_it(inline: &[(String, Option<String>)]) -> (Vec<String>, Vec<Option<String>>) {
    let any = inline.iter().any(|(_, path)| path.is_some());
    let paths = if any { inline.iter().map(|(_, path)| path.clone()).collect() } else { Vec::new() };
    (inline.iter().map(|(name, _)| name.clone()).collect(), paths)
}

/// The `mod name;`s among the tokens of a macro, in the modules `inline` and in those that the tokens themselves open.
fn in_tokens(tree: Option<ast::TokenTree>, inline: &[(String, Option<String>)], out: &mut Vec<ModDecl>) {
    let Some(tree) = tree else { return };
    let tokens = tree.syntax().descendants_with_tokens().filter_map(NodeOrToken::into_token);
    let mut tokens = tokens.filter(|t| !t.kind().is_trivia()).peekable();
    let mut inline = inline.to_vec();
    // For each open brace, whether a module's items are in it.
    let mut braces: Vec<bool> = Vec::new();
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
                    inline.push((name, path_attr(&texts)));
                    braces.push(true);
                } else if tokens.next_if(|t| t.text() == ";").is_some() {
                    let (inline, inline_paths) = around_it(&inline);
                    let (path, cfg_paths) = (path_attr(&texts), cfg_paths(&texts));
                    let levels: Vec<String> = texts.into_iter().filter(|text| sets_a_level(text)).collect();
                    out.push(ModDecl {
                        inline,
                        inline_paths,
                        name,
                        path,
                        cfg_paths,
                        own: levels.len(),
                        above: Inherited { attrs: levels, ..Inherited::default() },
                        public: false,
                        macro_use: false,
                        cfgs: Vec::new(),
                        open: false,
                        hidden: false,
                    });
                }
            }
            "{" => {
                attrs.clear();
                braces.push(false);
            }
            "}" => {
                attrs.clear();
                if braces.pop() == Some(true) {
                    inline.pop();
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
    attrs[attrs.len().saturating_sub(decl.own)..].iter().filter(|text| sets_a_level(text)).cloned().collect()
}

/// The files that `decl` loads, in the builds where a `cfg_attr` gives it a path and in the others, each with whether its
/// modules live beside it.
pub(crate) fn may_load(file: &Path, mod_rs: bool, decl: &ModDecl, files: &dyn Files) -> Vec<(PathBuf, bool)> {
    let load = |d: &ModDecl| loads(file, mod_rs, d, files).map(|child| (modules_beside(d, &child), child)).map(|(b, c)| (c, b));
    let given = decl.cfg_paths.iter().filter_map(|(path, _)| load(&ModDecl { path: Some(path.clone()), ..decl.clone() }));
    given.chain(load(decl)).collect()
}

/// The file that `decl` loads, a `mod name;` in `file`: the first of its [`places`] that there is.
pub(crate) fn loads(file: &Path, mod_rs: bool, decl: &ModDecl, files: &dyn Files) -> Option<PathBuf> {
    step(1);
    places(file, mod_rs, decl, files).find(|c| files.has(c))
}

/// Where the file that `decl` loads may be. `mod_rs` says whether the modules of `file` live beside it, as those of a crate
/// root do, or in the directory of its name.
fn places(file: &Path, mod_rs: bool, decl: &ModDecl, files: &dyn Files) -> impl Iterator<Item = PathBuf> {
    let (nested, name_of_file) = around(file, mod_rs, decl);
    let by_name = decl.path.is_none();
    let dir = if by_name { nested.join(name_of_file) } else { nested };
    // Most have the first, and the second isn't made for them.
    (0..=usize::from(by_name)).map(move |at| {
        let place = match &decl.path {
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
    for (at, name) in decl.inline.iter().enumerate() {
        if let Some(path) = decl.inline_paths.get(at).and_then(Option::as_ref) {
            nested.push(path);
            name_of_file = None;
        } else {
            nested.extend(name_of_file.take());
            nested.push(name);
        }
    }
    (nested, name_of_file.map_or_default(PathBuf::from))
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
    pub(crate) below: BTreeMap<Vec<String>, Vec<String>>,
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
        let mut below: BTreeMap<Vec<String>, Vec<String>> = BTreeMap::new();
        let mut unclear: Vec<Vec<String>> = Vec::new();
        for decl in &summary.mods {
            let set_in = |decl: &ModDecl| {
                // Looking for a file costs, and few set a level.
                if decl.path.is_none() && !leveled.contains(OsStr::new(&decl.name)) {
                    return Vec::new();
                }
                let of_child = loads(file, self.mod_rs, decl, files).and_then(|child| summaries.get(&child));
                let attrs = of_child.into_iter().flat_map(|s| &s.inner.attrs);
                attrs.filter(|text| predicate(text).is_none()).cloned().collect::<Vec<String>>()
            };
            let mut levels = Vec::new();
            for (path, cfg) in &decl.cfg_paths {
                let given = set_in(&ModDecl { path: Some(path.clone()), ..decl.clone() });
                levels.extend(given.into_iter().map(|text| format!("cfg_attr({cfg},{text})")));
            }
            let plain = set_in(decl);
            if decl.cfg_paths.is_empty() {
                levels.extend(plain);
            } else {
                let given: Vec<&str> = decl.cfg_paths.iter().map(|(_, cfg)| cfg.as_str()).collect();
                levels.extend(plain.into_iter().map(|text| format!("cfg_attr(not(any({})),{text})", given.join(","))));
            }
            let names: Vec<String> = decl.inline.iter().chain([&decl.name]).cloned().collect();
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
    pub(crate) fn levels_below(&self, node: &SyntaxNode) -> &[String] {
        if self.below.is_empty() {
            return &[];
        }
        let mut modules = node.ancestors().filter_map(ast::Module::cast);
        let Some(module) = modules.next().filter(|m| m.item_list().is_none()) else { return &[] };
        let mut names: Vec<String> = [module].into_iter().chain(modules).filter_map(|m| module_name(&m)).collect();
        names.reverse();
        self.below.get(&names).map_or(&[], Vec::as_slice)
    }

    /// How a file is had that the `include!` `decl` of [`Summary::made`] loads, in a file with this `summary` that is had as `self`.
    /// Whether the build script's `mod` is `pub` isn't known.
    pub(crate) fn of_included(&self, summary: &Summary, decl: &ModDecl) -> View {
        let mut above = self.above.clone();
        for more in [&summary.inner, &decl.above] {
            above.attrs.extend(more.attrs.iter().cloned());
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
    under: HashMap<PathBuf, BTreeSet<Vec<String>>>,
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
                let attrs = if target.is_built(on) { Vec::new() } else { vec![format!("cfg({NEVER})")] };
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
                tree.file(&target.root, (at, view), (true, on, &conds), (summaries, files), &mut Vec::new());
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
            one.file(file, of.clone(), (false, &Features::new(), &[]), (summaries, files), &mut Vec::new());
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
        self.under.get(file).into_iter().flatten().cloned().collect()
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

    /// `file`, as `view` has it. `root` says its modules live beside it, as a crate root's, a `mod.rs`'s or a
    /// `#[path]` file's do. `around` are the files that this one is in. `built` says whether a build of the package, with
    /// the features that are on, may have it.
    fn file(
        &mut self,
        file: &Path,
        (package, view): (usize, View),
        (built, on, conds): (bool, &Features, &[String]),
        (summaries, files): (&HashMap<PathBuf, Summary>, &dyn Files),
        around: &mut Vec<PathBuf>,
    ) {
        // rustc refuses a file that loads itself.
        if around.iter().any(|f| f == file) {
            return;
        }
        #[cfg(feature = "types")]
        self.under.entry(file.to_path_buf()).or_default().insert(conds.to_vec());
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
        let may_build = |cfgs: &[String], test: bool| {
            let tests: &[bool] = if test { &[true] } else { &[false, true] };
            tests.iter().any(|&test| summary.cfgs.iter().chain(cfgs).all(|cfg| may_have(cfg, test, on)))
        };
        let View { above: mut here, builds, of_mod, of_crate, private, open, mod_rs, host, unsure, .. } = view;
        here.attrs.extend(summary.inner.attrs.iter().cloned());
        let of_crate = of_mod.map_or(here.attrs.len(), |_| of_crate);
        here.test |= summary.inner.test;
        here.test_code |= summary.inner.test_code;
        here.cfg_test |= summary.inner.cfg_test;
        around.push(file.to_path_buf());
        for decl in &summary.mods {
            let built = built && may_build(&decl.cfgs, here.test || decl.above.test);
            // The predicates of every build that has the `mod`.
            let mut has = conds.to_vec();
            has.extend(summary.cfgs.iter().chain(&decl.cfgs).cloned());
            if (here.test || decl.above.test) && !has.iter().any(|c| c == "test") {
                has.push("test".to_string());
            }
            let inherit = || {
                let mut inherited = here.clone();
                inherited.attrs.extend(decl.above.attrs.iter().cloned());
                inherited.test |= decl.above.test;
                inherited.test_code |= decl.above.test_code;
                inherited.cfg_test |= decl.above.cfg_test;
                inherited
            };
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
                unsure: unsure || unsaid || has_an_unsaid_cfg(decl, &here),
                elsewhere: false,
                below: BTreeMap::new(),
            };
            for (path, cfg) in &decl.cfg_paths {
                let one = ModDecl { path: Some(path.clone()), ..decl.clone() };
                let (place, found) = (places(file, mod_rs, &one, files).collect::<Vec<_>>(), loads(file, mod_rs, &one, files));
                let with: Vec<String> = has.iter().chain([cfg]).cloned().collect();
                if found.is_none() && built {
                    self.lost(file, &one, &place, &with, files);
                }
                // Walked as the file of its name is, in the builds where the `cfg_attr` holds.
                if let Some(child) = &found {
                    let mut inherited = inherit();
                    let kept = format!("cfg({cfg})");
                    if may_leave_out(cfg) && !inherited.attrs.contains(&kept) {
                        inherited.attrs.push(kept);
                    }
                    let view = below(inherited, true, false);
                    let built = built && may_build(std::slice::from_ref(cfg), here.test || decl.above.test);
                    self.file(child, (package, view), (built, on, &with), (summaries, files), around);
                }
                self.perhaps.extend(found);
                self.outside.extend(place.into_iter().filter(|p| !inside(files.root(), p)).map(|p| (p, file.to_path_buf())));
            }
            let Some(child) = loads(file, mod_rs, decl, files) else {
                let places: Vec<PathBuf> = places(file, mod_rs, decl, files).collect();
                if built {
                    // Only the builds where no `cfg_attr` gives it a path look for the file of its name.
                    let off = decl.cfg_paths.iter().map(|(_, cfg)| format!("not({cfg})"));
                    let without: Vec<String> = has.iter().cloned().chain(off).collect();
                    self.lost(file, decl, &places, &without, files);
                }
                self.outside.extend(places.iter().filter(|p| !inside(files.root(), p)).map(|p| (p.clone(), file.to_path_buf())));
                self.absent.extend(places);
                continue;
            };
            let view = below(inherit(), modules_beside(decl, &child), !decl.cfg_paths.is_empty());
            self.file(&child, (package, view), (built, on, &has), (summaries, files), around);
        }
        around.pop();
    }

    /// Note that `decl` in `file` finds none of `places` in the tree in the builds where all of `cfgs` hold. One outside of
    /// the tree is [`ModTree::outside`]'s. Where only some targets lack it, it is a warning: a crate may refuse the others
    /// with a `compile_error!`.
    fn lost(&mut self, file: &Path, decl: &ModDecl, places: &[PathBuf], cfgs: &[String], files: &dyn Files) {
        if places.iter().any(|p| !inside(files.root(), p)) {
            return;
        }
        let names: Vec<String> = places.iter().map(|p| format!("`{}`", p.strip_prefix(files.root()).unwrap_or(p).display())).collect();
        let names = names.join(" or ");
        let refused = || format!("rustc refuses its crate: there is no file for `mod {}`, {names}", decl.name);
        if let Some(Exact { on, triple, builds }) = &self.exact {
            let has = |test: bool| cfgs.iter().all(|cfg| crate::cfg::holds_here(cfg, test, on, triple.as_deref()) == Some(true));
            if builds.all().iter().any(|&test| has(test)) {
                self.missing.insert((file.to_path_buf(), refused()));
            }
            return;
        }
        match crate::cfg::targets_with(cfgs.iter().map(String::as_str)) {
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
                self.missing.insert((file.to_path_buf(), refused()));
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
        assert_eq!(got.attrs, ["allow(clippy::unwrap_used)", "cfg_attr(test,allow(clippy::todo))"]);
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
        assert_eq!(got.attrs, ["cfg(unix)", "cfg(feature=\"a\")", "cfg(miri)", "cfg(all(test,unix))", "deny(warnings)"]);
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
        let mods = summarize("mod gen;\nmod r#type;\nmod async { mod r#gen; }\nmod b;\n").mods;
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
        let summary = summarize(text);
        let shown = |m: &ModDecl| {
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
        let summary = summarize(text);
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
        assert_eq!(summarize("#![allow(clippy::todo)]\nfn f() {}\n").inner.attrs, ["allow(clippy::todo)"]);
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
