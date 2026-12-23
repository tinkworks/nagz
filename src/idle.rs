//! The files that only a target which cargo doesn't have would load: with `autobins = false`, a `src/bin/x.rs` that no `[[bin]]`
//! names. `cargo clippy` never reads them, so nagz has no finding there.
//!
//! [`crate::targets`] says which files in the usual places are no target. Such a file, and one that only such files declare by a
//! `mod`, is idle unless something else may load it:
//!
//! - a crate's `mod`, by any attribute, or a `mod` among the tokens of a macro ([`ModTree::reached`]);
//! - what a file that isn't idle gives to a macro or a `#[path]`: `include!("bin/x.rs")`, `modules!(x)`,
//!   `automod::dir!("tests")`. What the macro makes of it isn't known, so the name is enough.
//!
//! Any other file that no crate is seen to have, such as a `src/old.rs`, isn't idle: nothing says that cargo leaves it out, and
//! nagz lints it by itself.

use crate::files::Files;
use crate::modtree::{ModTree, Summary, attr_text, may_load};
use crate::needed::Whole;
use crate::{nesting, tree::on_threads};
use ra_ap_rustc_lexer::{FrontmatterAllowed, TokenKind, tokenize};
use ra_ap_syntax::ast::{self, HasName};
use ra_ap_syntax::{AstNode, AstToken, NodeOrToken, SyntaxKind, SyntaxNode, SyntaxToken};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

/// The idle files, of the `roots` that are no target, each with its package's directory. `texts` are the files read.
pub(crate) fn idle<'t>(
    roots: &[(PathBuf, PathBuf)],
    tree: &ModTree,
    summaries: &HashMap<PathBuf, Summary>,
    files: &Whole<'_>,
    texts: impl Iterator<Item = (&'t Path, &'t [u8])>,
    threads: usize,
) -> HashSet<PathBuf> {
    if roots.is_empty() {
        return HashSet::new();
    }
    let texts: Vec<(&Path, &[u8])> = texts.collect();
    let live = tree.reached(summaries, files);
    // A package in the package, such as `examples/x/`, has its own say.
    let own = roots.iter().filter(|(dir, root)| package_of(root, files) == Some(dir));
    let own = own.map(|(_, root)| (root.clone(), true));
    let mut idle = below(own.collect(), summaries, files, &|from, to| {
        !live.contains(to) && from.is_none_or(|from| package_of(from, files) == package_of(to, files))
    });
    let mut asked: HashSet<&Path> = HashSet::new();
    loop {
        // A file that turns out not to be idle may name another.
        let asking: Vec<&(&Path, &[u8])> = texts.iter().filter(|(path, _)| !idle.contains_key(*path) && asked.insert(path)).collect();
        if idle.is_empty() || asking.is_empty() {
            return idle.into_keys().collect();
        }
        let names = Names::new(idle.keys());
        let named = on_threads(&asking, threads, |(path, bytes)| {
            std::str::from_utf8(bytes).map_or_default(|text| names.named_in(path, package_of(path, files), text))
        });
        let named: BTreeSet<PathBuf> = named.into_iter().flatten().collect();
        let starts = named.iter().flat_map(|path| [true, false].map(|mod_rs| (path.clone(), mod_rs))).collect();
        for path in below(starts, summaries, files, &|_, to| idle.contains_key(to)).into_keys() {
            idle.remove(&path);
        }
    }
}

/// The directory of the nearest package above `path`.
fn package_of<'p>(path: &'p Path, files: &Whole<'_>) -> Option<&'p Path> {
    path.ancestors().skip(1).take_while(|dir| dir.starts_with(files.root())).find(|dir| files.lists(&dir.join("Cargo.toml")))
}

/// `starts`, each with whether its modules live beside it, and what they load, as far as `follow` says of the file that loads
/// (none for one of `starts`) and the one that is loaded.
fn below(
    starts: Vec<(PathBuf, bool)>,
    summaries: &HashMap<PathBuf, Summary>,
    files: &dyn Files,
    follow: &dyn Fn(Option<&Path>, &Path) -> bool,
) -> HashMap<PathBuf, [bool; 2]> {
    let mut seen: HashMap<PathBuf, [bool; 2]> = HashMap::new();
    let mut todo: Vec<(PathBuf, bool)> = starts.into_iter().filter(|(path, _)| follow(None, path)).collect();
    while let Some((file, mod_rs)) = todo.pop() {
        if std::mem::replace(&mut seen.entry(file.clone()).or_default()[usize::from(mod_rs)], true) {
            continue;
        }
        let Some(summary) = summaries.get(&file) else { continue };
        let loaded = summary.mods.iter().chain(&summary.in_macros).flat_map(|decl| may_load(&file, mod_rs, decl, files));
        todo.extend(loaded.filter(|(child, _)| follow(Some(&file), child)));
    }
    seen
}

/// The idle files, by the words that a text which names one of them has.
struct Names<'a> {
    /// By the name of the module that it would be: `x` for `x.rs` and for `x/mod.rs`.
    by_module: HashMap<&'a str, Vec<&'a Path>>,
    /// By the name of the directory that it is in, for a macro that loads all in it.
    by_dir: HashMap<&'a str, Vec<&'a Path>>,
    /// By the name of the file.
    by_file: HashMap<&'a str, Vec<&'a Path>>,
    /// A module's name has a character that [`of_word`] doesn't take, such as `x.y` for `x.y.rs`.
    odd: bool,
}

fn of_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-' || !byte.is_ascii()
}

fn name(path: Option<&Path>) -> &str {
    path.and_then(Path::file_name).and_then(|n| n.to_str()).unwrap_or_default()
}

fn stem(path: &Path) -> &str {
    path.file_stem().and_then(|n| n.to_str()).unwrap_or_default()
}

/// The module that the file `path` would be, and the directory of the `mod` for it.
fn module_of(path: &Path) -> (&str, &Path) {
    let dir = path.parent().unwrap_or(Path::new(""));
    match stem(path) {
        "mod" => (name(Some(dir)), dir.parent().unwrap_or(Path::new(""))),
        own => (own, dir),
    }
}

impl<'a> Names<'a> {
    fn new(idle: impl Iterator<Item = &'a PathBuf>) -> Names<'a> {
        let mut names = Names { by_module: HashMap::new(), by_dir: HashMap::new(), by_file: HashMap::new(), odd: false };
        for path in idle {
            let (module, dir) = module_of(path);
            names.by_module.entry(module).or_default().push(path);
            names.by_dir.entry(name(Some(dir))).or_default().push(path);
            names.by_file.entry(name(Some(path))).or_default().push(path);
            names.odd |= !module.bytes().all(of_word);
        }
        names
    }

    /// The idle files that a macro's call or definition, or a `#[path]` in a body, in the file `path` of `package` may load.
    fn named_in(&self, path: &Path, package: Option<&Path>, text: &str) -> Vec<PathBuf> {
        if !self.may_name(text) || !self.gives_one_away(text) {
            return Vec::new();
        }
        let all = || self.by_module.values().flatten().map(|p| p.to_path_buf()).collect();
        // What can't be parsed can't be ruled out.
        let Some(file) = nesting::tree(text) else { return all() };
        let mut out = Vec::new();
        for node in file.syntax().descendants() {
            if let Some(call) = ast::MacroCall::cast(node.clone()) {
                let called = call.path().and_then(|p| p.segment()).map_or_default(|s| s.to_string());
                let item = !node
                    .parent()
                    .is_some_and(|p| matches!(p.kind(), SyntaxKind::MACRO_EXPR | SyntaxKind::MACRO_PAT | SyntaxKind::MACRO_TYPE));
                if !OF_STD.contains(&called.as_str()) || includes(&node) {
                    self.in_tokens((path, package), &node, item, called == "include", &mut out);
                }
            } else if ast::MacroRules::can_cast(node.kind()) || ast::MacroDef::can_cast(node.kind()) {
                self.in_tokens((path, package), &node, false, false, &mut out);
            } else if let Some(attr) = ast::Attr::cast(node.clone())
                && attr_text(&attr).contains("path=")
                // The module tree has followed the others.
                && node.ancestors().any(|n| ast::BlockExpr::can_cast(n.kind()))
            {
                self.in_tokens((path, package), &node, false, false, &mut out);
            }
        }
        out
    }

    /// Whether `text` has a word that may name one: a scan, not a parse. That word is a name in a macro, or the last or the only
    /// part of a path.
    fn may_name(&self, text: &str) -> bool {
        if !text.contains('!') && !text.contains("path") {
            return false;
        }
        if self.odd {
            return true;
        }
        let bytes = text.as_bytes();
        let mut at = 0;
        while at < bytes.len() {
            let len = bytes[at..].iter().take_while(|b| of_word(**b)).count();
            if len == 0 {
                at += 1;
                continue;
            }
            let (word, rest) = (&text[at..at + len], &bytes[at + len..]);
            at += len;
            let ends = rest.starts_with(b"\"") || rest.starts_with(b"/\"");
            if ends && self.by_dir.contains_key(word) {
                return true;
            }
            // `fn main` is in every program.
            if self.by_module.contains_key(word) && (word != "main" || rest.starts_with(b".rs\"")) {
                return true;
            }
            // One that has the name of its directory.
            if word == "mod" && rest.starts_with(b".rs\"") {
                return true;
            }
        }
        false
    }

    /// Whether a macro's call or definition, or a `path = ".."`, in `text` has such a word: a look at the tokens, for the parse
    /// that it saves. One of [`OF_STD`] doesn't count, but what is called in its arguments does.
    fn gives_one_away(&self, text: &str) -> bool {
        let mut at = 0;
        let tokens = tokenize(text, FrontmatterAllowed::No).filter_map(|token| {
            let from = at;
            at += usize::try_from(token.len).unwrap_or(0);
            let nothing = matches!(token.kind, TokenKind::Whitespace | TokenKind::LineComment { .. } | TokenKind::BlockComment { .. });
            (!nothing).then(|| (token.kind, text.get(from..at).unwrap_or_default()))
        });
        // How many brackets are open since such a macro's name, and the last tokens before this one.
        let (mut open, mut in_macro) = (0_usize, false);
        let mut before = ["", "", ""];
        for (kind, text) in tokens {
            let [_, second, first] = before;
            match kind {
                TokenKind::OpenParen | TokenKind::OpenBracket | TokenKind::OpenBrace if in_macro => open += 1,
                TokenKind::CloseParen | TokenKind::CloseBracket | TokenKind::CloseBrace if in_macro => {
                    open = open.saturating_sub(1);
                    in_macro = open > 0;
                }
                // A `macro name(..) { .. }`, which only a nightly has.
                TokenKind::Ident if first == "macro" => return true,
                TokenKind::Bang if !in_macro => {
                    in_macro = first.starts_with(|c: char| c == '_' || c.is_alphabetic()) && !OF_STD.contains(&first);
                }
                // `a != b` and `!a` call nothing; `macro_rules! name` has a name first.
                TokenKind::Ident if in_macro && open == 0 && !(first == "!" && second == "macro_rules") => in_macro = false,
                TokenKind::Ident | TokenKind::RawIdent if in_macro && open > 0 => {
                    if self.by_module.contains_key(text.trim_start_matches("r#")) {
                        return true;
                    }
                }
                TokenKind::Literal { .. } if in_macro || (first == "=" && second == "path") => {
                    if text.contains('\\') {
                        return true;
                    }
                    let value = text.trim_start_matches('r').trim_matches('#').trim_matches('"').trim_end_matches('/');
                    let last = value.rsplit('/').next().unwrap_or_default();
                    if self.by_file.contains_key(last) || self.by_module.contains_key(last) || self.by_dir.contains_key(last) {
                        return true;
                    }
                }
                _ if in_macro && open == 0 => in_macro = false,
                _ => {}
            }
            before = [second, first, text];
        }
        false
    }

    /// Put in `out` the files that the tokens of `node`, in the file `path` of `package`, name. `item` says that it is a macro's call in the
    /// place of an item, which may write a `mod`, and `include` that it loads a file from anywhere.
    fn in_tokens(&self, (path, package): (&Path, Option<&Path>), node: &SyntaxNode, item: bool, include: bool, out: &mut Vec<PathBuf>) {
        let tokens: Vec<SyntaxToken> =
            node.descendants_with_tokens().filter_map(NodeOrToken::into_token).filter(|t| !t.kind().is_trivia()).collect();
        let words: HashSet<&str> =
            tokens.iter().filter(|t| t.kind().is_any_identifier()).map(|t| t.text().trim_start_matches("r#")).collect();
        let include = include || words.contains("include");
        for (at, token) in tokens.iter().enumerate() {
            let before = |n: usize| at.checked_sub(n).map_or("", |i| tokens[i].text());
            if token.kind().is_any_identifier() && item && !matches!(before(1), "fn" | "." | "::") {
                let named = self.by_module.get(token.text().trim_start_matches("r#")).into_iter().flatten();
                out.extend(named.filter(|p| may_declare(path, node, &words, p)).map(|p| p.to_path_buf()));
            } else if let Some(string) = ast::String::cast(token.clone())
                && !(before(2) == "!" && reads_a_file(before(3)))
            {
                let Ok(value) = string.value() else { continue };
                // From the file's directory or the package's, whichever the macro takes; only a `..` leads out of the package.
                let parts: Vec<&str> = value.split(['/', '\\']).filter(|p| !p.is_empty() && *p != ".").collect();
                let up = parts.iter().rposition(|p| *p == "..").map_or(0, |i| i + 1);
                let Some(last) = parts[up..].last() else { continue };
                let within = |p: &&Path| up > 0 || package.is_none_or(|dir| p.starts_with(dir));
                let written: PathBuf = parts[up..].iter().collect();
                let by_file = self.by_file.get(last).into_iter().flatten().copied().filter(|p| p.ends_with(&written));
                out.extend(by_file.filter(within).map(Path::to_path_buf));
                if item || include {
                    let by_part = self.by_module.get(last).into_iter().chain(self.by_dir.get(last)).flatten().copied();
                    out.extend(by_part.filter(within).map(Path::to_path_buf));
                }
            }
        }
    }
}

/// The macros of std that load no code. A crate's own of such a name is taken for std's.
const OF_STD: &[&str] = &[
    "assert",
    "assert_eq",
    "assert_ne",
    "cfg",
    "column",
    "compile_error",
    "concat",
    "dbg",
    "debug_assert",
    "debug_assert_eq",
    "debug_assert_ne",
    "env",
    "eprint",
    "eprintln",
    "file",
    "format",
    "format_args",
    "include_bytes",
    "include_str",
    "line",
    "matches",
    "module_path",
    "option_env",
    "panic",
    "print",
    "println",
    "stringify",
    "thread_local",
    "todo",
    "unimplemented",
    "unreachable",
    "vec",
    "write",
    "writeln",
];

/// Whether an `include` is among the tokens of `node`.
fn includes(node: &SyntaxNode) -> bool {
    node.descendants_with_tokens().filter_map(NodeOrToken::into_token).any(|t| t.text() == "include")
}

/// Whether the macro `name` takes a file for its text, and not for code.
fn reads_a_file(name: &str) -> bool {
    matches!(name, "include_str" | "include_bytes")
}

/// Whether a `mod` that the macro called at `node`, with `words` among its tokens, writes in the file `path` may load `file`: it
/// looks in the directory of `path`, in the one of its name, and in those of the modules around it and in it.
fn may_declare(path: &Path, node: &SyntaxNode, words: &HashSet<&str>, file: &Path) -> bool {
    let (_, dir) = module_of(file);
    let Ok(rest) = dir.strip_prefix(path.parent().unwrap_or(Path::new(""))) else { return around(node).any(|m| has_path(&m)) };
    let modules: Vec<ast::Module> = around(node).collect();
    let inline: HashSet<String> = modules.iter().filter_map(|m| Some(m.name()?.text().trim_start_matches("r#").to_string())).collect();
    modules.iter().any(has_path)
        || rest.iter().enumerate().all(|(at, part)| {
            let part = part.to_str().unwrap_or_default();
            words.contains(part) || inline.contains(part) || (at == 0 && part == stem(path))
        })
}

/// The inline modules around `node`.
fn around(node: &SyntaxNode) -> impl Iterator<Item = ast::Module> {
    node.ancestors().filter_map(ast::Module::cast)
}

fn has_path(module: &ast::Module) -> bool {
    use ra_ap_syntax::ast::HasAttrs;
    module.attrs().any(|a| attr_text(&a).contains("path="))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crate_lints::tests::found;
    use crate::{Cache, Config, Lint, Memory, lint_files};

    const OFF: &str = "autobins = false\nautotests = false\nautoexamples = false\n";
    const MODS: &str = "macro_rules! mods { ($($n:ident)*) => { $(mod $n;)* } }\n";

    fn manifest(more: &str) -> String {
        format!("[package]\nname = \"a\"\nedition = \"2024\"\n{more}\n[lints.clippy]\nunwrap_used = \"warn\"\n")
    }

    /// The files with a finding, of `files` with one in each, in a package with `more` in its manifest.
    fn read(more: &str, files: &[(&str, &str)]) -> Vec<String> {
        let texts: Vec<String> = files.iter().map(|(_, text)| format!("{text}pub fn f(o: Option<u8>) -> u8 {{ o.unwrap() }}\n")).collect();
        let manifest = manifest(more);
        let files = files.iter().zip(&texts).map(|((path, _), text)| (*path, text.as_str())).chain([("Cargo.toml", manifest.as_str())]);
        let lines = found(&files.collect::<Vec<_>>(), Lint::UnwrapUsed);
        lines.iter().filter_map(|l| Some(l.rsplit_once(':')?.0.to_string())).collect()
    }

    // The files are those with a finding of real clippy 1.100.1 (2026-12-22), but where a comment says otherwise.

    #[test]
    fn a_file_that_the_manifest_makes_no_target_has_no_finding() {
        let files = [
            ("src/lib.rs", ""),
            ("src/main.rs", ""),
            ("src/bin/x.rs", ""),
            ("src/bin/y/main.rs", "mod h;\n"),
            ("src/bin/y/h.rs", ""),
            ("examples/e.rs", ""),
            ("tests/t.rs", ""),
        ];
        assert_eq!(read(OFF, &files), ["src/lib.rs"]);
        assert_eq!(read("", &files).len(), files.len());
        let named = format!("{OFF}[[bin]]\nname = \"y\"\n[[example]]\nname = \"z\"\npath = \"src/bin/x.rs\"\n");
        assert_eq!(read(&named, &files), ["src/bin/x.rs", "src/bin/y/h.rs", "src/bin/y/main.rs", "src/lib.rs"]);
        assert_eq!(read("build = false\n", &[("src/lib.rs", ""), ("build.rs", "")]), ["src/lib.rs"]);
        let elsewhere = [("src/lib.rs", "mod h;\n"), ("src/h.rs", ""), ("src/real.rs", "")];
        assert_eq!(read("[lib]\npath = \"src/real.rs\"\n", &elsewhere), ["src/real.rs"]);
        // Clippy doesn't read this one either: nothing says so, and nagz lints it by itself.
        assert_eq!(read(OFF, &[("src/lib.rs", ""), ("src/old.rs", "")]), ["src/lib.rs", "src/old.rs"]);
    }

    #[test]
    fn a_file_that_a_crate_may_load_is_not_idle() {
        let lib = |text: &'static str| ("src/lib.rs", text);
        let (x, z) = (("src/bin/x.rs", ""), ("src/bin/z.rs", ""));
        let both = ["src/bin/x.rs", "src/lib.rs"];
        assert_eq!(read(OFF, &[lib("#[path = \"bin/x.rs\"] mod x;\n"), x, z]), both);
        assert_eq!(read(OFF, &[lib("pub mod m { include!(\"bin/x.rs\"); }\n"), x, z]), both);
        assert_eq!(read(OFF, &[lib("pub fn g() { #[path = \"bin/x.rs\"] mod a; }\n"), x, z]), both);
        let inline = format!("{MODS}pub mod bin {{ mods!(x); }}\n");
        assert_eq!(read(OFF, &[("src/lib.rs", &inline), x, z]), both);
        // Its text names a third.
        let chain = [
            lib("pub mod m { include!(\"bin/x.rs\"); }\n"),
            ("src/bin/x.rs", "pub mod n { include!(\"y.rs\"); }\n"),
            ("src/bin/y.rs", ""),
            z,
        ];
        assert_eq!(read(OFF, &chain), ["src/bin/x.rs", "src/bin/y.rs", "src/lib.rs"]);
        let tests = format!("{OFF}[[test]]\nname = \"all\"\n");
        let mods = format!("{MODS}mods!(x);\n");
        for (all, x) in [
            (mods.as_str(), "tests/x.rs"),
            (mods.as_str(), "tests/x/mod.rs"),
            ("macro_rules! c { ($($i:item)*) => { $($i)* } }\nc! { mod x; }\n", "tests/x.rs"),
        ] {
            let files =
                [("src/lib.rs", ""), ("tests/all.rs", all), (x, "mod h;\n"), ("tests/h.rs", ""), ("tests/x/h.rs", ""), ("tests/z.rs", "")];
            let read = read(&tests, &files);
            assert!(read.contains(&x.to_string()) && !read.contains(&"tests/z.rs".to_string()), "{all}: {read:?}");
        }
        // `automod` lists the directory.
        let listed = [("src/lib.rs", ""), ("tests/all.rs", "automod::dir!(\"tests\");\n"), ("tests/x.rs", "")];
        assert_eq!(read(&tests, &listed), ["src/lib.rs", "tests/all.rs", "tests/x.rs"]);
    }

    #[test]
    fn a_word_that_loads_nothing_leaves_a_file_idle() {
        for lib in [
            "#![doc = include_str!(\"bin/x.rs\")]\npub const A: &str = include_str!(\"bin/x.rs\");\n",
            "macro_rules! m { ($n:ident) => { pub fn $n() {} } }\nm!(x);\n",
            "pub fn g(x: u8) { assert_eq!(x, 1, \"x\"); println!(\"bin/x.rs\"); }\n",
            "macro_rules! m { ($n:ident) => { $n } }\npub fn g(x: u8) -> u8 { println!(\"bin/x.rs\"); m!(x) }\n",
            "// include!(\"bin/x.rs\")\npub const B: &str = \"bin/x.rs\";\n",
        ] {
            assert_eq!(read(OFF, &[("src/lib.rs", lib), ("src/bin/x.rs", "")]), ["src/lib.rs"], "{lib}");
        }
    }

    /// Cargo builds nothing then, so nothing says which files it leaves out.
    #[test]
    fn a_manifest_that_cargo_refuses_makes_no_file_idle() {
        let edition = "[package]\nname = \"a\"\nedition = \"2024\"\nautobins = false\nautoexamples = false\n";
        let lints = "[lints.clippy]\nunwrap_used = \"warn\"\n";
        for (bad, refused) in [
            (String::new(), false),
            (format!("{edition}{lints}x = \n"), true),
            (format!("{}{lints}", edition.replace("name = \"a\"\n", "")), true),
            (format!("{edition}[[bin]]\nname = \"gone\"\n{lints}"), true),
            (format!("{edition}[[bin]]\npath = \"src/lib.rs\"\n{lints}"), true),
            (
                format!("{edition}[[test]]\nname = \"t\"\npath = \"src/lib.rs\"\n[[test]]\nname = \"t\"\npath = \"src/lib.rs\"\n{lints}"),
                true,
            ),
            (format!("{edition}autolib = false\n{lints}"), true),
        ] {
            let text = if refused { bad } else { format!("{edition}{lints}") };
            let unwrap = b"pub fn f(o: Option<u8>) -> u8 { o.unwrap() }\n".to_vec();
            let files = ["src/lib.rs", "src/bin/x.rs", "examples/e.rs"].map(|path| (PathBuf::from(path), unwrap.clone()));
            let memory = Memory::new(files.into_iter().chain([(PathBuf::from("Cargo.toml"), text.clone().into_bytes())]));
            let report = lint_files(&memory, &Config::default(), &mut Cache::default(), 1);
            assert_eq!((report.files, !report.unchecked().is_empty()), if refused { (3, true) } else { (1, false) }, "{text}");
        }
    }

    #[test]
    fn a_package_in_the_directory_and_a_member_have_their_own_say() {
        let unwrap = "pub fn f(o: Option<u8>) -> u8 { o.unwrap() }\n";
        let root = format!("{}[workspace]\nmembers = [\"examples/n\", \"m\"]\n", manifest(OFF));
        let nested = manifest("[[bin]]\nname = \"n\"\npath = \"main.rs\"\n");
        let member = manifest("");
        let files = [
            ("Cargo.toml", root.as_str()),
            ("src/lib.rs", unwrap),
            ("examples/n/Cargo.toml", nested.as_str()),
            ("examples/n/main.rs", unwrap),
            ("examples/o.rs", unwrap),
            ("m/Cargo.toml", member.as_str()),
            ("m/src/lib.rs", "pub mod m { include!(\"x.in\"); }\nmod_of!(\"examples/o.rs\");\n"),
            ("m/src/bin/x.rs", unwrap),
        ];
        assert_eq!(found(&files, Lint::UnwrapUsed), ["examples/n/main.rs:1", "m/src/bin/x.rs:1", "src/lib.rs:1"]);
        // Cargo refuses the one in `examples/n`, so nothing says which of its files it leaves out.
        let refused = member.replace("name = \"a\"", "");
        let files = files.map(|(path, text)| (path, if path == "examples/n/Cargo.toml" { refused.as_str() } else { text }));
        assert_eq!(found(&files, Lint::UnwrapUsed), ["examples/n/main.rs:1", "m/src/bin/x.rs:1", "src/lib.rs:1"]);
    }

    #[test]
    fn what_an_idle_file_says_counts_for_no_crate() {
        // Its macro isn't the library's `println!`, and its attribute isn't that of a file which nagz lints by itself.
        let println = manifest(OFF).replace("unwrap_used", "print_stdout");
        let files = [
            ("Cargo.toml", println.as_str()),
            ("src/lib.rs", "pub fn f() { println!(\"a\"); }\n"),
            ("src/main.rs", "#![allow(clippy::print_stdout)]\n#[macro_export]\nmacro_rules! println { () => {} }\n"),
            ("src/old.rs", "pub fn f() { println!(\"a\"); }\n"),
        ];
        assert_eq!(found(&files, Lint::PrintStdout), ["src/lib.rs:1", "src/old.rs:1"]);
    }

    #[test]
    fn an_idle_file_that_cannot_be_read_is_skipped() {
        let files = [("Cargo.toml", manifest(OFF).into_bytes()), ("src/lib.rs", Vec::new()), ("src/bin/x.rs", vec![0xff])];
        let memory = Memory::new(files.into_iter().map(|(path, bytes)| (PathBuf::from(path), bytes)));
        let report = lint_files(&memory, &Config::default(), &mut Cache::default(), 1);
        assert_eq!((report.skipped, report.unreadable, report.files), (vec!["src/bin/x.rs".to_string()], Vec::new(), 1));
    }
}
