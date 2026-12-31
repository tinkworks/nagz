//! The files that only a target which cargo doesn't have would load: with `autobins = false`, a `src/bin/x.rs` that no `[[bin]]`
//! names. `cargo clippy` never reads them, so nagz has no finding there.
//!
//! [`crate::targets`] says which files in the usual places are no target. Such a file, and one that only such files declare by a
//! `mod`, is idle unless something else may load it. To leave out a file that clippy reads is worse than to lint one that it
//! doesn't, so a mention is enough, and what the macro makes of it isn't asked:
//!
//! - a `mod`, by any attribute or among the tokens of a macro, in a file that isn't idle: a crate's ([`ModTree::reached`]), or one
//!   that no crate is seen to have, such as a file that an `include!` loads;
//! - its name, as a word or in a string, in a macro's call or definition or in an attribute: `include!("bin/x.rs")`,
//!   `modules!(x)`, `macro_rules! all { () => { mod x; } }`, `automod::dir!("tests")`. Only what is given to the macros of
//!   [`Kind::Code`] doesn't count, as in `println!("{}", x)`; a macro called in there does;
//! - an `include!` whose path can't be told: then no file of the package is idle, unless the text says `OUT_DIR`.
//!
//! Any other file that no crate is seen to have, such as a `src/old.rs`, isn't idle: nothing says that cargo leaves it out, and
//! nagz lints it by itself, or as the module that [`crate::generated`] takes it for.

use crate::files::{Files, normalize};
use crate::modtree::{ModTree, Summary, may_load};
use crate::needed::Whole;
use crate::tree::on_threads;
use ra_ap_rustc_lexer::{FrontmatterAllowed, LiteralKind, TokenKind, tokenize};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

/// A file that was read.
pub(crate) struct Text<'t> {
    pub(crate) path: &'t Path,
    pub(crate) bytes: &'t [u8],
    /// Its `mod`s aren't known: it nests too deep.
    pub(crate) too_deep: bool,
}

/// The idle files, of the `roots` that are no target, each with its package's directory. `texts` are the files read.
pub(crate) fn idle(
    roots: &[(PathBuf, PathBuf)],
    tree: &ModTree,
    summaries: &HashMap<PathBuf, Summary>,
    files: &Whole<'_>,
    texts: &[Text<'_>],
    threads: usize,
) -> HashSet<PathBuf> {
    if roots.is_empty() {
        return HashSet::new();
    }
    let live = tree.reached(summaries, files);
    // A package in the package, such as `examples/x/`, has its own say.
    let own = roots.iter().filter(|(dir, root)| package_of(root, files) == Some(dir));
    let own = own.map(|(_, root)| (root.clone(), true));
    let mut idle: HashSet<PathBuf> = below(own.collect(), summaries, files, &|from, to| {
        !live.contains(to) && from.is_none_or(|from| package_of(from, files) == package_of(to, files))
    });
    let either = |path: &PathBuf| [true, false].map(|mod_rs| (path.clone(), mod_rs));
    // The module tree hasn't followed the `mod`s of a file that it doesn't have.
    let others = summaries.keys().filter(|path| !live.contains(*path) && !idle.contains(*path)).flat_map(either).collect();
    for path in below(others, summaries, files, &|from, to| from.is_none() || idle.contains(to)) {
        idle.remove(&path);
    }
    unnamed(idle, None, (summaries, files, texts), threads).0
}

/// What [`crate::generated`] asks: which files no code names, but for the `include!`s of what a build script wrote.
pub(crate) struct Guessing<'g> {
    /// The files that are no code of any crate.
    pub(crate) idle: &'g HashSet<PathBuf>,
    /// The files that only a build script has: of them, an `include!` counts and nothing else.
    pub(crate) scripts: &'g HashSet<PathBuf>,
}

/// Those of `idle` that none of the `texts` names, but for the texts of these, and the packages with an `include!` that may load any
/// file. [`idle`] takes all files of such a package for named; one that is `guessing` is told.
pub(crate) fn unnamed(
    mut idle: HashSet<PathBuf>,
    guessing: Option<&Guessing<'_>>,
    (summaries, files, texts): (&HashMap<PathBuf, Summary>, &Whole<'_>, &[Text<'_>]),
    threads: usize,
) -> (HashSet<PathBuf>, HashSet<PathBuf>) {
    let either = |path: &PathBuf| [true, false].map(|mod_rs| (path.clone(), mod_rs));
    let mut open: HashSet<PathBuf> = HashSet::new();
    // Those of the start: to build them again for each file that turns out not to be idle would make a long chain slow.
    let first = idle.clone();
    let names = Names::new(&first, files);
    let known: HashMap<&Path, &Text<'_>> = texts.iter().map(|text| (text.path, text)).collect();
    let mut of_tree: Vec<&Text<'_>> =
        texts.iter().filter(|text| !idle.contains(text.path) && !guessing.is_some_and(|g| g.idle.contains(text.path))).collect();
    let mut asked: HashSet<PathBuf> = HashSet::new();
    // The files that have no `.rs` name or aren't listed, and that one of the others names.
    let mut more: Vec<(PathBuf, Vec<u8>)> = Vec::new();
    loop {
        let of_tree_now = of_tree.iter().map(|text| (text.path, text.bytes, text.too_deep, Kind::Code));
        let named = more.iter().map(|(path, bytes)| (path.as_path(), bytes.as_slice(), false, Kind::Load));
        let asking: Vec<_> = of_tree_now.chain(named).filter(|(path, ..)| asked.insert(path.to_path_buf())).collect();
        if idle.is_empty() || asking.is_empty() {
            return (idle, open);
        }
        let found = on_threads(&asking, threads, |(path, bytes, too_deep, kind)| {
            let Ok(text) = std::str::from_utf8(bytes) else { return Found::default() };
            let mut asker = Asker {
                path,
                package: package_of(path, files),
                names: &names,
                files,
                known: &known,
                asked: HashSet::new(),
                leaves: false,
                guessing: guessing.is_some(),
                only_includes: guessing.is_some_and(|g| g.scripts.contains(*path)),
                found: Found::default(),
            };
            scan(text, *kind, &mut asker);
            asker.found.unsure |= too_deep;
            asker.found.asked = asker.asked;
            asker.found
        });
        let (mut loaded, mut others, mut unsure) = (BTreeSet::new(), BTreeSet::new(), HashSet::new());
        // What is asked for, once for all the files of a package: a thousand of them may each name a directory of a thousand.
        let mut wanted: HashSet<(By, String, Option<&Path>)> = HashSet::new();
        for (one, (path, ..)) in found.into_iter().zip(&asking) {
            loaded.extend(one.loaded);
            others.extend(one.others);
            let package = package_of(path, files);
            if one.unsure {
                unsure.insert(package.unwrap_or(files.root()));
            }
            wanted.extend(one.asked.into_iter().map(|(by, name, anywhere)| (by, name, package.filter(|_| !anywhere))));
        }
        for (by, name, package) in &wanted {
            let named = names.get(*by, name).iter().filter(|path| package.is_none_or(|package| path.starts_with(package)));
            loaded.extend(named.map(|path| path.to_path_buf()));
        }
        if guessing.is_some() {
            open.extend(unsure.into_iter().map(Path::to_path_buf));
        } else if !unsure.is_empty() {
            loaded.extend(idle.iter().filter(|path| path.ancestors().any(|dir| unsure.contains(dir))).cloned());
        }
        let starts = loaded.iter().filter(|path| idle.contains(*path)).flat_map(either).collect();
        // A file that turns out not to be idle may name another.
        of_tree.clear();
        for path in below(starts, summaries, files, &|_, to| idle.contains(to)) {
            idle.remove(&path);
            of_tree.extend(known.get(path.as_path()));
        }
        more = others
            .into_iter()
            .filter(|path| !asked.contains(path))
            .filter_map(|path| Some((files.read(&path)?, path)))
            .map(|(b, p)| (p, b))
            .collect();
    }
}

/// The directory of the nearest package above `path`.
fn package_of<'p>(path: &'p Path, files: &Whole<'_>) -> Option<&'p Path> {
    path.ancestors().skip(1).take_while(|dir| dir.starts_with(files.root())).find(|dir| files.lists(&dir.join("Cargo.toml")))
}

/// `starts`, each with whether its modules live beside it, and what they load, as far as `follow` says of the file that loads
/// (none for one of `starts`) and the one that is loaded.
pub(crate) fn below(
    starts: Vec<(PathBuf, bool)>,
    summaries: &HashMap<PathBuf, Summary>,
    files: &dyn Files,
    follow: &dyn Fn(Option<&Path>, &Path) -> bool,
) -> HashSet<PathBuf> {
    let mut seen: HashSet<(PathBuf, bool)> = HashSet::new();
    let mut todo: Vec<(PathBuf, bool)> = starts.into_iter().filter(|(path, _)| follow(None, path)).collect();
    while let Some((file, mod_rs)) = todo.pop() {
        if !seen.insert((file.clone(), mod_rs)) {
            continue;
        }
        let Some(summary) = summaries.get(&file) else { continue };
        let loaded = summary.mods.iter().chain(&summary.in_macros).flat_map(|decl| may_load(&file, mod_rs, decl, files));
        todo.extend(loaded.filter(|(child, _)| follow(Some(&file), child)));
    }
    seen.into_iter().map(|(file, _)| file).collect()
}

/// The idle files, by what a text that names one of them has.
struct Names<'a> {
    all: Vec<&'a Path>,
    /// By the name of the module that it would be: `x` for `x.rs` and for `x/mod.rs`.
    modules: HashMap<String, Vec<&'a Path>>,
    /// By the name of each directory that it is below, for a macro that loads all in it.
    dirs: HashMap<String, Vec<&'a Path>>,
    /// By each end of its path: `x.rs`, `bin/x.rs` and `src/bin/x.rs`.
    ends: HashMap<PathBuf, Vec<&'a Path>>,
    /// By where it is without a link.
    reals: HashMap<PathBuf, Vec<&'a Path>>,
}

fn is_rust(path: &str) -> bool {
    Path::new(path).extension().is_some_and(|e| e == "rs")
}

fn name(path: Option<&Path>) -> String {
    path.and_then(Path::file_name).unwrap_or_default().to_string_lossy().into_owned()
}

impl<'a> Names<'a> {
    fn new(idle: &'a HashSet<PathBuf>, files: &dyn Files) -> Names<'a> {
        let all = idle.iter().map(PathBuf::as_path).collect();
        let mut names = Names { all, modules: HashMap::new(), dirs: HashMap::new(), ends: HashMap::new(), reals: HashMap::new() };
        for file in idle {
            names.add(file, file, files.root());
            names.reals.entry(files.real(file)).or_default().push(file);
        }
        if !files.links().is_empty() {
            // By where each is without a link, and by the directory of that.
            let mut reals: HashMap<PathBuf, Vec<(PathBuf, &PathBuf)>> = HashMap::new();
            for file in idle {
                let real = files.real(file);
                let (dir, own) = (real.parent().unwrap_or(Path::new("")).to_path_buf(), PathBuf::from(name(Some(&real))));
                reals.entry(dir).or_default().push((own, file));
                reals.entry(real).or_default().push((PathBuf::new(), file));
            }
            for link in files.links() {
                for (rest, file) in reals.get(&files.real(link)).into_iter().flatten() {
                    names.add(&if rest.as_os_str().is_empty() { link.clone() } else { link.join(rest) }, file, files.root());
                }
            }
        }
        names
    }

    /// The files that `name` leads to.
    fn get(&self, by: By, name: &str) -> &[&'a Path] {
        let named = match by {
            By::Any => Some(&self.all),
            By::Module => self.modules.get(name),
            By::Dir => self.dirs.get(name),
            By::End => self.ends.get(Path::new(name)),
        };
        named.map_or(&[], Vec::as_slice)
    }

    /// `file` is at `path` too, in the tree at `root`.
    fn add(&mut self, path: &Path, file: &'a Path, root: &Path) {
        let dir = name(path.parent());
        let stem = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let module = if stem == "mod" { dir.clone() } else { stem };
        self.modules.entry(module).or_default().push(file);
        // Not those above the tree, nor its own: a name that says where the tree is names no file in it.
        for above in path.ancestors().skip(1).take_while(|above| *above != root && above.file_name().is_some()) {
            self.dirs.entry(name(Some(above))).or_default().push(file);
        }
        let mut end = PathBuf::new();
        for part in path.iter().rev() {
            end = if end.as_os_str().is_empty() { part.into() } else { Path::new(part).join(end) };
            self.ends.entry(end.clone()).or_default().push(file);
        }
    }
}

/// The longest path that Linux takes, in bytes.
const LONGEST: usize = 4096;

/// How a text names files.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum By {
    Any,
    Module,
    Dir,
    End,
}

/// What a text says of the idle files.
#[derive(Default)]
struct Found {
    loaded: Vec<PathBuf>,
    /// [`Asker::asked`].
    asked: HashSet<(By, String, bool)>,
    /// The files that it names and that weren't read: they may name one too.
    others: Vec<PathBuf>,
    /// It may load any file of its package.
    unsure: bool,
}

struct Asker<'a> {
    path: &'a Path,
    package: Option<&'a Path>,
    names: &'a Names<'a>,
    files: &'a Whole<'a>,
    /// The files that are read anyway.
    known: &'a HashMap<&'a Path, &'a Text<'a>>,
    /// The names that were asked for, each with whether files of any package count: one may be there a thousand times, and lead to a
    /// thousand files.
    asked: HashSet<(By, String, bool)>,
    /// A string before this place names a directory above: a `mod` after it may be in another package.
    leaves: bool,
    /// [`Guessing`]: an `include!` of what a build script wrote names no file, and one that isn't among items may load any.
    guessing: bool,
    /// [`Guessing::scripts`] has the file.
    only_includes: bool,
    found: Found,
}

impl Asker<'_> {
    /// Take the files that `name` leads to: `anywhere`, as a macro's definition may be used in another package, or those that a path
    /// from the asker's package leads to without a `..`, in it or in one below.
    fn named(&mut self, by: By, name: &str, anywhere: bool) {
        if !self.names.get(by, name).is_empty() {
            self.asked.insert((by, name.to_string(), anywhere));
        }
    }

    /// The word `word` in a macro, by its call or in its definition.
    fn word(&mut self, word: &str, defined: bool) {
        if !self.only_includes {
            self.named(By::Module, word, defined || self.leaves);
        }
    }

    /// The string `value`: in an attribute of rustc's own (`of_attr`) or in a macro, by its call or in its definition. `include` says
    /// that it is all that an `include!` has.
    fn string(&mut self, value: &str, of_attr: bool, defined: bool, include: bool) {
        // No system takes a longer path, and a text may have a great many `/`.
        if value.len() > LONGEST || (self.only_includes && !include) {
            return;
        }
        let names = self.names;
        let parts: Vec<&str> = value.split(['/', '\\']).filter(|p| !p.is_empty() && *p != ".").collect();
        let up = parts.iter().rposition(|p| *p == "..").map_or(0, |i| i + 1);
        self.leaves |= up > 0 && !is_rust(value);
        let Some(last) = parts[up..].last().copied() else { return };
        let anywhere = defined || up > 0;
        // A pattern may lead to any file below the directory before it: `tests/**/*.rs`.
        let is_pattern = |part: &str| part.contains(['*', '?', '[', '{']);
        let pattern = parts[up..].iter().position(|part| is_pattern(part));
        let is_file = last.contains('.') && pattern.is_none();
        let from_here: Vec<PathBuf> = if is_file || include {
            let dirs = self.path.parent().into_iter().chain(self.package);
            dirs.map(|dir| normalize(&dir.join(value), self.files)).filter(|p| self.files.has(p)).collect()
        } else {
            Vec::new()
        };
        self.found.others.extend(from_here.iter().filter(|p| !self.known.contains_key(p.as_path())).cloned());
        for path in &from_here {
            let named = names.reals.get(&self.files.real(path)).into_iter().flatten();
            self.found.loaded.extend(named.map(|path| path.to_path_buf()));
        }
        if names.ends.contains_key(Path::new(last)) {
            let written = parts[up..].join("/");
            if names.ends.contains_key(Path::new(&written)) {
                self.named(By::End, &written, anywhere);
            } else if from_here.is_empty() {
                // By a directory that isn't known, such as a link's.
                self.named(By::End, last, anywhere);
            }
        } else if include && from_here.is_empty() && !is_rust(last) {
            self.found.unsure = true;
        }
        if of_attr {
            return;
        }
        if let Some(at) = pattern {
            if let Some(dir) = parts[up..up + at].last() {
                self.named(By::Dir, dir, anywhere);
            } else if is_rust(last) || parts[up..].iter().any(|part| part.chars().all(|c| c == '*')) {
                // By no directory's name. `"{}"` and the like in another macro are no path.
                self.named(By::Any, "", anywhere);
            }
        }
        if pattern.is_some() || !is_rust(last) {
            self.named(By::Module, last, anywhere);
            // A part of a path, or a directory whose files the macro loads.
            for dir in parts[up..].iter().rev().take(2) {
                self.named(By::Dir, dir, anywhere);
            }
        }
    }
}

/// What the tokens in a pair of brackets are for.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    /// Code, or what one of std's macros takes as code or as text.
    Code,
    /// An attribute of rustc's own: a `path` in it names a file.
    Attr,
    /// What a macro is given or defined as: it may load what this names.
    Load,
}

/// The macros of std that load no code by what they are given, but for a macro called in there. A crate's own of such a name is
/// taken for std's.
const CODE: &[&str] = &[
    "assert",
    "assert_eq",
    "assert_ne",
    "compile_error",
    "dbg",
    "debug_assert",
    "debug_assert_eq",
    "debug_assert_ne",
    "eprint",
    "eprintln",
    "format",
    "format_args",
    "include_bytes",
    "include_str",
    "matches",
    "panic",
    "print",
    "println",
    "thread_local",
    "todo",
    "unimplemented",
    "unreachable",
    "vec",
    "write",
    "writeln",
];

/// The macros of std that make a text of what they are given: it counts as much as what is around them.
const TEXT: &[&str] = &["cfg", "column", "concat", "env", "file", "line", "module_path", "option_env", "stringify"];

/// The attributes of rustc's own that take arguments, and the predicates in them: no other macro has these.
const ATTRS: &[&str] = &[
    "all",
    "allow",
    "any",
    "cfg",
    "cfg_attr",
    "deny",
    "deprecated",
    "derive",
    "doc",
    "expect",
    "feature",
    "forbid",
    "inline",
    "link",
    "macro_use",
    "must_use",
    "not",
    "repr",
    "should_panic",
    "target_feature",
    "warn",
];

/// The keywords that a `!` and a bracket may follow in code: `if !(a)`.
const BEFORE_NOT: &[&str] = &["break", "else", "if", "in", "match", "move", "return", "while", "yield"];

/// Tell `asker` of each word and string in `text` that a macro may load a file by: a look at the tokens, not a parse. `kind` is
/// what the whole text is.
fn scan(text: &str, kind: Kind, asker: &mut Asker<'_>) {
    #[derive(Clone, Copy)]
    struct Open {
        kind: Kind,
        /// In a macro's definition, or in a file that a macro names.
        defined: bool,
        /// Items are here: at the top of the file, or in the braces of a `mod`.
        items: bool,
    }
    // What a build script wrote isn't read.
    let made = text.contains("OUT_DIR");
    // Where the last `include!` of a file in `OUT_DIR` ends, when that names no file, and the last one of another.
    let (mut skipped, mut other) = (0, 0);
    let mut open = vec![Open { kind, defined: kind == Kind::Load, items: true }];
    let mut at = 0;
    // The last three tokens, but for blanks and comments.
    let mut before = ["", "", ""];
    // After a `macro name`, which only a nightly has, until its body.
    let mut declared = false;
    for token in tokenize(text, FrontmatterAllowed::No) {
        let from = at;
        at += usize::try_from(token.len).unwrap_or(0);
        if matches!(token.kind, TokenKind::Whitespace | TokenKind::LineComment { .. } | TokenKind::BlockComment { .. }) {
            continue;
        }
        if from < skipped {
            before = ["", "", ""];
            continue;
        }
        let word = text.get(from..at).unwrap_or_default();
        let [third, second, first] = before;
        let here = open.last().copied().unwrap_or(Open { kind, defined: false, items: false });
        // What an `include!` has first says what it loads. A `$path` in a definition is what the call gives.
        let include = second == "!" && third == "include" && matches!(first, "(" | "[" | "{") && here.kind == Kind::Load;
        if asker.guessing && made && second == "include" && first == "!" && matches!(word, "(" | "[" | "{") && from >= other {
            let (end, in_out_dir) = brackets(&text[from..]);
            if in_out_dir {
                // The module tree sees one among items ([`Summary::made`]).
                asker.found.unsure |= !here.items;
                skipped = from + end;
                before = ["", "", ""];
                continue;
            }
            other = from + end;
        }
        let literal = matches!(token.kind, TokenKind::Literal { kind: LiteralKind::Str { .. } | LiteralKind::RawStr { .. }, .. });
        if include && !literal && word != "$" && (!made || asker.guessing) {
            asker.found.unsure = true;
        }
        match token.kind {
            TokenKind::OpenParen | TokenKind::OpenBracket | TokenKind::OpenBrace => {
                let is_name = first.starts_with(|c: char| c == '_' || c.is_alphabetic());
                let next = if declared || (second == "!" && third == "macro_rules") {
                    declared &= word != "{";
                    Open { kind: Kind::Load, defined: true, items: false }
                } else if word == "[" && (first == "#" || (first == "!" && second == "#")) {
                    Open { kind: if here.kind == Kind::Load { Kind::Load } else { Kind::Attr }, ..here }
                } else if first == "!" && !BEFORE_NOT.contains(&second) && second.ends_with(|c: char| c == '_' || c.is_alphanumeric()) {
                    match second {
                        _ if CODE.contains(&second) => Open { kind: Kind::Code, ..here },
                        _ if TEXT.contains(&second) => here,
                        _ => Open { kind: Kind::Load, ..here },
                    }
                } else if here.kind == Kind::Attr && is_name && !ATTRS.contains(&first) {
                    Open { kind: Kind::Load, ..here }
                } else {
                    here
                };
                let module = word == "{" && second == "mod" && is_name;
                open.push(Open { items: here.items && module, ..next });
            }
            TokenKind::CloseParen | TokenKind::CloseBracket | TokenKind::CloseBrace if open.len() > 1 => {
                open.pop();
            }
            TokenKind::Ident if first == "macro" => declared = true,
            // `fn main` is in every program, and `$x` and `a.x` are no module.
            TokenKind::Ident | TokenKind::RawIdent if here.kind == Kind::Load && !matches!(first, "fn" | "$" | ".") => {
                asker.word(word.trim_start_matches("r#"), here.defined);
            }
            TokenKind::Literal { kind: kind @ (LiteralKind::Str { .. } | LiteralKind::RawStr { .. }), .. } if here.kind != Kind::Code => {
                if let Some(value) = value_of(word, matches!(kind, LiteralKind::RawStr { .. })) {
                    asker.string(&value, here.kind == Kind::Attr, here.defined, include);
                } else if here.kind == Kind::Load || first == "=" {
                    asker.found.unsure = true;
                }
            }
            _ => {}
        }
        before = [second, first, word];
    }
}

/// Where the brackets that `text` starts with end, and whether they have the word `OUT_DIR` in a string.
fn brackets(text: &str) -> (usize, bool) {
    let (mut at, mut depth, mut found) = (0, 0_usize, false);
    for token in tokenize(text, FrontmatterAllowed::No) {
        let from = at;
        at += usize::try_from(token.len).unwrap_or(0);
        match token.kind {
            TokenKind::OpenParen | TokenKind::OpenBracket | TokenKind::OpenBrace => depth += 1,
            TokenKind::CloseParen | TokenKind::CloseBracket | TokenKind::CloseBrace => depth = depth.saturating_sub(1),
            TokenKind::Literal { .. } => found |= text.get(from..at).is_some_and(|word| word.contains("OUT_DIR")),
            _ => {}
        }
        if depth == 0 {
            break;
        }
    }
    (at, found)
}

/// The text of a string's literal; none when it has an escape that isn't one.
fn value_of(literal: &str, raw: bool) -> Option<String> {
    let inner = literal.trim_start_matches('r').trim_matches('#');
    let inner = inner.strip_prefix('"').unwrap_or(inner);
    let inner = inner.strip_suffix('"').unwrap_or(inner);
    if raw || !inner.contains('\\') {
        return Some(inner.to_string());
    }
    let mut out = String::new();
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next()? {
                'n' | 'r' | 't' | '0' => out.push(' '),
                c @ ('\\' | '"' | '\'') => out.push(c),
                'x' => out.push(char::from_u32(u32::from_str_radix(&chars.by_ref().take(2).collect::<String>(), 16).ok()?)?),
                'u' => {
                    let digits: String = chars.by_ref().take_while(|c| *c != '}').filter(|c| !matches!(c, '{' | '_')).collect();
                    out.push(char::from_u32(u32::from_str_radix(&digits, 16).ok()?)?);
                }
                // The blanks at the start of the next line are no part of it.
                '\n' => {
                    let rest = chars.as_str().trim_start();
                    chars = rest.chars();
                }
                _ => return None,
            },
            c => out.push(c),
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crate_lints::tests::{found, found_with_links};
    use crate::{Cache, Config, Lint, Memory, lint_files};

    const OFF: &str = "autobins = false\nautotests = false\nautoexamples = false\n";
    const MODS: &str = "macro_rules! mods { ($($n:ident)*) => { $(mod $n;)* } }\n";

    fn manifest(more: &str) -> String {
        format!("[package]\nname = \"a\"\nedition = \"2024\"\n{more}\n[lints.clippy]\nunwrap_used = \"warn\"\n")
    }

    /// The files with a finding, of `files` with one in each, in a package with `more` in its manifest.
    fn read(more: &str, files: &[(&str, &str)]) -> Vec<String> {
        read_with(more, files, &[], &[])
    }

    /// [`read`] with `others`, files as they are, and symbolic links.
    fn read_with(more: &str, files: &[(&str, &str)], others: &[(&str, &str)], links: &[(&str, &str)]) -> Vec<String> {
        let texts: Vec<String> = files.iter().map(|(_, text)| format!("{text}pub fn f(o: Option<u8>) -> u8 {{ o.unwrap() }}\n")).collect();
        let manifest = manifest(more);
        let files = files.iter().zip(&texts).map(|((path, _), text)| (*path, text.as_str())).chain([("Cargo.toml", manifest.as_str())]);
        let lines = found_with_links(&files.chain(others.iter().copied()).collect::<Vec<_>>(), links, Lint::UnwrapUsed);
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
        let ui = "tests/ui/main.rs";
        for (pattern, in_ui, beside) in [
            ("tests/*.rs", true, true),
            ("tests/**/*.rs", true, true),
            ("tests/{ui,no}/*.rs", true, true),
            ("tests/ui/m[a-n]in.rs", true, false),
            ("tests/*/main.rs", true, true),
            ("tests/ui/*", true, false),
            ("./*.rs", true, true),
            ("**/ma?n.rs", true, true),
            ("tests", true, true),
            // No path: a text for another macro.
            ("{} of {:?}", false, false),
        ] {
            let all = format!("globs!(\"{pattern}\");\n");
            let read = read(&tests, &[("src/lib.rs", ""), ("tests/all.rs", &all), ("tests/x.rs", ""), (ui, "")]);
            assert_eq!([ui, "tests/x.rs"].map(|file| read.contains(&file.to_string())), [in_ui, beside], "{pattern}");
        }
    }

    /// Each is a crate that clippy finds `x.rs` in (2026-12-22), by a way that isn't a `mod` or an `include!` with its path: the file
    /// is linted, and one that nothing names isn't.
    #[test]
    fn a_file_that_a_macro_names_in_any_way_is_not_idle() {
        let tests = format!("{OFF}[[test]]\nname = \"all\"\n");
        let load = "macro_rules! load { ($p:literal) => { { mod q { include!($p); } q::f(None) } } }\n";
        let stringify = "macro_rules! m { ($n:ident) => { pub mod $n { include!(concat!(\"bin/\", stringify!($n), \".rs\")); } } }\n";
        let own = |lib: &str| vec![("src/lib.rs", lib.to_string()), ("src/bin/x.rs", String::new()), ("src/bin/z.rs", String::new())];
        let test = |all: &str, file: &'static str, text: &str| {
            let quiet = [("src/lib.rs", String::new()), ("tests/x.rs", String::new()), ("tests/z.rs", String::new())];
            quiet.into_iter().chain([("tests/all.rs", all.to_string()), (file, text.to_string())]).collect::<Vec<_>>()
        };
        let (off, mac) = (OFF, "#[macro_use] mod mac;\nall!();\n");
        for (case, more, files) in [
            ("a definition in another file", &*tests, test(mac, "tests/mac/mod.rs", "macro_rules! all { () => { mod x; } }\n")),
            (
                "a macro called in a definition",
                &tests,
                test(
                    mac,
                    "tests/mac/mod.rs",
                    "macro_rules! mods { ($n:ident) => { mod $n; } }\nmacro_rules! all { () => { mods! { x } } }\n",
                ),
            ),
            (
                "a definition in the library",
                &tests,
                test("a::all!();\n", "src/lib.rs", "#[macro_export]\nmacro_rules! all { () => { mod x; } }\n"),
            ),
            ("a macro in println!", off, own(&format!("{load}pub fn g() {{ println!(\"{{}}\", load!(\"bin/x.rs\")); }}\n"))),
            ("a macro in vec!", off, own(&format!("{load}pub fn g() -> Vec<u8> {{ vec![load!(\"bin/x.rs\")] }}\n"))),
            (
                "a macro in assert_eq!",
                &tests,
                test(&format!("{load}#[test]\nfn t() {{ assert_eq!(load!(\"x.rs\"), 1); }}\n"), "src/m.rs", ""),
            ),
            ("a name for concat!", off, own(&format!("{stringify}m!(x);\n"))),
            ("an escape", off, own("pub mod p { include!(\"bin\\u{2f}x\\x2ers\"); }\n")),
            ("a file that is no .rs", &tests, test("include!(\"list.in\");\n", "tests/list.in", "mod x;\n")),
        ] {
            let mut files = files;
            // The last one of a path is the one that counts.
            let last: std::collections::BTreeMap<&str, String> = files.drain(..).collect();
            let sources: Vec<(&str, &str)> = last.iter().filter(|(p, _)| is_rust(p)).map(|(p, t)| (*p, t.as_str())).collect();
            let others: Vec<(&str, &str)> = last.iter().filter(|(p, _)| !is_rust(p)).map(|(p, t)| (*p, t.as_str())).collect();
            let read = read_with(more, &sources, &others, &[]);
            let has = |stem: &str| read.iter().any(|p| p.ends_with(&format!("/{stem}.rs")));
            assert!(has("x"), "{case}: {read:?}");
            // An `include!` whose path is put together may load any.
            assert_eq!(has("z"), case == "a name for concat!", "{case}: {read:?}");
        }
        // The program itself, as a module.
        let main = format!("{MODS}mods!(main);\n");
        assert_eq!(read(OFF, &[("src/lib.rs", &main), ("src/main.rs", "")]), ["src/lib.rs", "src/main.rs"]);
    }

    /// The `mod`s of a file that an `include!` or a macro loads, which is in no crate's module tree.
    #[test]
    fn a_mod_in_a_file_that_is_in_no_module_tree_counts() {
        let x = ("src/bin/x.rs", "");
        let included =
            [("src/lib.rs", "pub mod p { include!(\"parts/a.rs\"); }\n"), ("src/parts/a.rs", "#[path = \"../bin/x.rs\"] pub mod x;\n"), x];
        assert!(read(OFF, &included).contains(&"src/bin/x.rs".to_string()));
        let mods = format!("{MODS}mods!(b);\n");
        let by_macro =
            [("src/lib.rs", "pub mod a;\n"), ("src/a/mod.rs", &mods), ("src/a/b.rs", "#[path = \"../bin/x.rs\"] pub mod x;\n"), x];
        assert!(read(OFF, &by_macro).contains(&"src/bin/x.rs".to_string()));
        // No string names this one.
        let plain = [
            ("src/lib.rs", ""),
            ("tests/all.rs", "mod c { include!(\"../examples/common/a.rs\"); }\n"),
            ("examples/common/a.rs", "mod main;\n"),
            ("examples/common/main.rs", ""),
        ];
        assert!(read(&format!("{OFF}[[test]]\nname = \"all\"\n"), &plain).contains(&"examples/common/main.rs".to_string()));
    }

    #[test]
    fn a_link_to_a_file_names_it() {
        let lib = [("src/lib.rs", "pub mod p { include!(\"y.rs\"); }\n"), ("src/bin/x.rs", ""), ("src/bin/z.rs", "")];
        let both = ["src/bin/x.rs", "src/lib.rs"];
        assert_eq!(read_with(OFF, &lib, &[], &[("src/y.rs", "bin/x.rs")]), both);
        let lib = [("src/lib.rs", "pub mod p { include!(\"tools/x.rs\"); }\n"), ("src/bin/x.rs", ""), ("src/bin/z.rs", "")];
        assert_eq!(read_with(OFF, &lib, &[], &[("src/tools", "bin")]), both);
        let lib = [("src/lib.rs", "pub mod p { include!(\"../all/bin/x.rs\"); }\n"), ("src/bin/x.rs", ""), ("src/bin/z.rs", "")];
        assert_eq!(read_with(OFF, &lib, &[], &[("all", "src")]), both);
        // By the link's name alone. The macro loads the link, which is a file of the crate by its own name, as after a `mod y;`.
        let lib = format!("{MODS}mods!(y);\n");
        let files = [("src/lib.rs", lib.as_str()), ("src/bin/x.rs", ""), ("src/bin/z.rs", "")];
        assert_eq!(read_with(OFF, &files, &[], &[("src/y.rs", "bin/x.rs")]), ["src/bin/x.rs", "src/lib.rs", "src/y.rs"]);
    }

    /// A text may name the same thousand files a thousand times, by strings that differ.
    #[test]
    fn a_text_takes_each_file_a_few_times_at_most() {
        let idle: HashSet<PathBuf> = (0..200).map(|i| PathBuf::from(format!("examples/e{i}/main.rs"))).collect();
        let memory = Memory::new(idle.iter().map(|path| (path.clone(), Vec::new())));
        let files = Whole::new(&memory);
        let names = Names::new(&idle, &files);
        let known = HashMap::new();
        for text in
            [|i: usize| format!("\"q{i}/main.rs\" "), |i| format!("\"q{i}/main\" main "), |i| format!("\"examples/e{}/main.rs\" ", i % 200)]
        {
            let text: String = (0..2_000).map(text).collect();
            let (path, asked, found) = (Path::new("src/lib.rs"), HashSet::new(), Found::default());
            let mut asker = Asker {
                path,
                package: None,
                names: &names,
                files: &files,
                known: &known,
                asked,
                leaves: false,
                guessing: false,
                only_includes: false,
                found,
            };
            scan(&text, Kind::Load, &mut asker);
            let asked = asker.asked.iter().map(|(by, name, _)| names.get(*by, name).len());
            let taken = asker.found.loaded.len() + asked.sum::<usize>();
            assert!((idle.len()..=idle.len() * 4).contains(&taken), "{taken} of {}", idle.len());
        }
    }

    /// A word doesn't say what the macro makes of it: clippy reads none of these, and nagz lints them, as it did before #66.
    #[test]
    fn a_mention_is_enough() {
        for lib in [
            "macro_rules! m { ($n:ident) => { pub fn $n() {} } }\nm!(x);\n",
            "macro_rules! m { ($n:expr) => { $n } }\npub fn g(x: u8) -> u8 { m!(x) }\n",
            "pub mod p { include!(env!(\"SOME_FILE\")); }\n",
        ] {
            assert_eq!(read(OFF, &[("src/lib.rs", lib), ("src/bin/x.rs", "")]), ["src/bin/x.rs", "src/lib.rs"], "{lib}");
        }
        // But not what a build script wrote.
        let lib = "pub mod p { include!(concat!(env!(\"OUT_DIR\"), \"/made.rs\")); }\n";
        assert_eq!(read(OFF, &[("src/lib.rs", lib), ("src/bin/x.rs", "")]), ["src/lib.rs"]);
    }

    #[test]
    fn a_word_that_loads_nothing_leaves_a_file_idle() {
        for lib in [
            "#![doc = include_str!(\"bin/x.rs\")]\npub const A: &str = include_str!(\"bin/x.rs\");\n",
            "pub fn g(x: u8) { assert_eq!(x, 1, \"x\"); println!(\"bin/x.rs\"); }\n",
            "pub fn g(x: bool) -> u8 { println!(\"bin/x.rs\"); if !(x) { 1 } else { 2 } }\n",
            "#[cfg(feature = \"x\")]\npub fn x() {}\nmacro_rules! m { ($x:expr) => { $x.x + { fn x() -> u8 { 1 } 2 } } }\n",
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
            let report = lint_files(&memory, &Config::with_every_preview(), &mut Cache::default(), 1);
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
        // A path that leads out of the package counts, by a `mod` and by an `include!`.
        for lib in ["#[path = \"../../examples/o.rs\"] pub mod o;\n", "pub mod o { include!(\"../../examples/o.rs\"); }\n"] {
            let files = files.map(|(path, text)| (path, if path == "m/src/lib.rs" { lib } else { text }));
            let read = found(&files, Lint::UnwrapUsed);
            assert_eq!(read, ["examples/n/main.rs:1", "examples/o.rs:1", "m/src/bin/x.rs:1", "src/lib.rs:1"], "{lib}");
        }
        // Cargo refuses the one in `examples/n`, so nothing says which of its files it leaves out.
        let refused = member.replace("name = \"a\"", "");
        let files = files.map(|(path, text)| (path, if path == "examples/n/Cargo.toml" { refused.as_str() } else { text }));
        assert_eq!(found(&files, Lint::UnwrapUsed), ["examples/n/main.rs:1", "m/src/bin/x.rs:1", "src/lib.rs:1"]);
    }

    /// `m/src/bin/x.rs` is no target of `m`, and another package has it. Clippy 1.100.1 finds it in each (2026-12-22).
    #[test]
    fn a_file_that_another_package_names_is_not_idle() {
        let unwrap = "pub fn f(o: Option<u8>) -> u8 { o.unwrap() }\n";
        let member = manifest(OFF).replace("\"a\"", "\"m\"");
        let root = manifest("[workspace]\nmembers = [\"m\", \"n\"]\n[dependencies]\nn = { path = \"n\" }\n");
        let beside = manifest("[dependencies]\nm = { path = \"../m\" }\n").replace("\"a\"", "\"n\"");
        let to_dir = format!("{MODS}#[path = \"../../m/src/bin\"]\npub mod bin {{ mods!(x); }}\n");
        let to_dir_below = format!("{MODS}#[path = \"../m/src/bin\"]\npub mod bin {{ mods!(x); }}\n");
        let below = "pub mod p { include!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/m/src/bin/x.rs\")); }\n";
        let up = "macro_rules! at { ($p:literal) => { include!(concat!(env!(\"CARGO_MANIFEST_DIR\"), $p)); } }\npub mod p { at!(\"/../m/src/bin/x.rs\"); }\n";
        let whole = "#[macro_export]\nmacro_rules! all { () => { #[path = \"../../m/src/bin/x.rs\"] pub mod x; } }\n";
        let word = "#[macro_export]\nmacro_rules! all { () => { pub mod x; } }\n";
        let at = "#[macro_export]\nmacro_rules! at { ($p:literal) => { include!(concat!(env!(\"CARGO_MANIFEST_DIR\"), $p)); } }\n";
        let put_together = "#[macro_export]\nmacro_rules! all { () => { pub mod p { include!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/m/src/bin/x.rs\")); } } }\n";
        for (package, lib, of_other, z) in [
            ("", "n::all!();\n", put_together, false),
            // Below the caller's package, so without a `..`.
            ("", "pub mod p { n::at!(\"/m/src/bin/x.rs\"); }\n", at, false),
            ("", "pub mod p { include!(\"../m/src/bin/x.rs\"); }\n", "", false),
            // An `include!` whose path is put together may load any.
            ("", below, "", true),
            ("", to_dir_below.as_str(), "", false),
            ("", "#[path = \"../m/src/bin\"]\npub mod bin { n::all!(); }\n", word, false),
            ("n/", up, "", false),
            ("n/", to_dir.as_str(), "", false),
            ("n/", "m::all!();\n", whole, false),
            ("n/", "#[path = \"../../m/src/bin\"]\npub mod bin { m::all!(); }\n", word, false),
        ] {
            let files = [
                ("Cargo.toml", root.as_str()),
                ("src/lib.rs", if package.is_empty() { lib } else { "" }),
                ("n/Cargo.toml", beside.as_str()),
                ("n/src/lib.rs", if package.is_empty() { of_other } else { lib }),
                ("m/Cargo.toml", member.as_str()),
                ("m/src/lib.rs", if package.is_empty() { "" } else { of_other }),
                ("m/src/bin/x.rs", unwrap),
                ("m/src/bin/z.rs", unwrap),
            ];
            let read = found(&files, Lint::UnwrapUsed);
            assert_eq!(read, ["m/src/bin/x.rs:1", "m/src/bin/z.rs:1"][..if z { 2 } else { 1 }], "{lib}{of_other}");
        }
    }

    /// Nobody knows then what it loads.
    #[test]
    fn a_file_that_nests_too_deep_keeps_every_file_of_its_package() {
        let deep = format!("mod q;\npub fn g() -> u8 {{ {}1{} }}\n", "(".repeat(20_000), ")".repeat(20_000));
        let files = [("Cargo.toml", manifest(OFF)), ("src/lib.rs", "mod m;\n".into()), ("src/m.rs", deep), ("src/bin/x.rs", String::new())];
        let memory = Memory::new(files.into_iter().map(|(path, text)| (PathBuf::from(path), text.into_bytes())));
        let report = lint_files(&memory, &Config::with_every_preview(), &mut Cache::default(), 1);
        assert_eq!((report.files, report.too_deep), (3, vec!["src/m.rs".to_string()]));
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
        let report = lint_files(&memory, &Config::with_every_preview(), &mut Cache::default(), 1);
        assert_eq!((report.skipped, report.unreadable, report.files), (vec!["src/bin/x.rs".to_string()], Vec::new(), 1));
    }
}
