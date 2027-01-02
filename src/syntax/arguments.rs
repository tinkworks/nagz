//! The arguments of std's macros, as the lints of this module see them.
//!
//! clippy's early passes see a macro's arguments where the macro puts them, with the places they are written at. What
//! another macro does with its tokens isn't known here, so only those of std whose arguments stay expressions are
//! read. They are parsed as a call's arguments, an array or a `match`, in a text whose every token is as far from the
//! next as in the file. Arguments that don't parse as that are left alone.

use super::{Place, bare};
use crate::nesting;
use crate::source::{head_start, in_tests_within, own_attrs};
use crate::work::{counted, metered, step};
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, AstToken, HasArgList, HasName};
use ra_ap_syntax::{GreenNode, NodeOrToken, SyntaxElement, SyntaxKind, SyntaxNode, SyntaxToken, TextRange, TextSize};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::cell::OnceCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::ops::Deref;

/// What takes a finding in arguments: the lint, where, the message and the attributes above it in the arguments.
pub(super) type Inner<'a> = dyn FnMut(Lint, TextSize, Cow<'static, str>, Above) + 'a;

/// What is around a finding within a macro's arguments.
#[derive(Default)]
pub(super) struct Above {
    /// The attributes, outermost first.
    pub(super) attrs: Vec<String>,
    /// The one build that has the finding, as a [`super::BuildSink`] is told.
    pub(super) build: Option<bool>,
    /// Where the node that the finding is on ends, when a lint gave one.
    pub(super) end: Option<TextSize>,
    /// As [`crate::tokens::Scope::in_tests`].
    pub(super) in_tests: Option<bool>,
}

impl From<Vec<String>> for Above {
    fn from(attrs: Vec<String>) -> Above {
        Above { attrs, ..Above::default() }
    }
}

/// What a macro makes of its arguments.
#[derive(Clone, Copy)]
enum Takes {
    /// Expressions, with the index of the format string among them.
    Values(Option<usize>),
    Array,
    /// A value and a pattern, perhaps with a guard.
    Pattern,
}

fn takes(name: &str) -> Option<Takes> {
    Some(match name {
        // `try!` before edition 2018, and `r#try!` after it.
        "dbg" | "try" => Takes::Values(None),
        "eprint" | "eprintln" | "format" | "format_args" | "panic" | "print" | "println" | "todo" | "unimplemented" | "unreachable" => {
            Takes::Values(Some(0))
        }
        "assert" | "debug_assert" | "write" | "writeln" => Takes::Values(Some(1)),
        "assert_eq" | "assert_ne" | "debug_assert_eq" | "debug_assert_ne" => Takes::Values(Some(2)),
        "vec" => Takes::Array,
        "assert_matches" | "debug_assert_matches" | "matches" => Takes::Pattern,
        _ => return None,
    })
}

/// Is `name` that of a macro of std's that takes values, an array or a pattern?
pub(super) fn is_known(name: &str) -> bool {
    takes(name).is_some()
}

/// How deep one call's arguments may be in another's: each level is parsed again.
const DEEPEST: usize = 8;

/// Where the call around the arguments starts in their text. What is in them starts after it.
pub(super) const CALL_AT: u32 = 7;

/// Is `node` the call that this put around the arguments of `outside`?
pub(super) fn is_wrapper(node: &SyntaxNode, outside: Option<&Place<'_>>) -> bool {
    outside.is_some() && node.text_range().start() == TextSize::from(CALL_AT) && node.kind() == SyntaxKind::CALL_EXPR
}

/// Is `node` the `match` that this made of the arguments of `outside`, a `matches!`?
pub(super) fn is_the_match_of_a_macro(node: &SyntaxNode, outside: Option<&Place<'_>>) -> bool {
    outside.is_some() && node.text_range().start() == TextSize::from(CALL_AT) && node.kind() == SyntaxKind::MATCH_EXPR
}

/// The macro's arguments, when `node` is a whole one.
fn arguments_with(node: &SyntaxNode, outside: Option<&Place<'_>>) -> Option<impl Iterator<Item = SyntaxNode> + use<>> {
    let list = node.parent().filter(|l| l.kind() == SyntaxKind::ARG_LIST)?;
    is_wrapper(&list.parent()?, outside).then(|| counted(list.children()))
}

/// Is `node` a macro's format string, which is no expression when clippy looks?
pub(super) fn is_format_string(node: &SyntaxNode, outside: Option<&Place<'_>>) -> bool {
    let Some(format) = outside.and_then(|p| p.format) else { return false };
    arguments_with(node, outside).is_some_and(|mut all| all.nth(format).as_ref() == Some(node))
}

/// Is the macro call `node` a whole argument of the macro around it, which puts it where it likes?
pub(super) fn is_whole(node: &SyntaxNode, outside: Option<&Place<'_>>) -> bool {
    if outside.is_none() {
        return false;
    }
    let value = node.parent().filter(|e| e.kind() == SyntaxKind::MACRO_EXPR);
    let Some(around) = value.as_ref().and_then(SyntaxNode::parent) else { return false };
    match around.kind() {
        SyntaxKind::ARG_LIST => around.parent().is_some_and(|call| is_wrapper(&call, outside)),
        // `[a, b]` and `match a { b => {} }` are all that there is of the function that the arguments were put in.
        SyntaxKind::ARRAY_EXPR | SyntaxKind::MATCH_EXPR => around.ancestors().nth(3).is_some_and(|f| f.text_range().start() == 0.into()),
        _ => false,
    }
}

/// How many arguments `tree` has, those of a macro that takes values.
pub(super) fn count(tree: &SyntaxNode, year: u16) -> Option<usize> {
    // Off the green tokens, which makes no node of the tree. A comma ends an argument unless a closure or generics have it, and the last may
    // end with one.
    let (mut count, mut ended, mut hides) = (0, true, false);
    let green = tree.green();
    let inside = green.children().len().checked_sub(2)?;
    for element in counted(green.children().skip(1).take(inside)) {
        let kind = SyntaxKind::from(element.kind().0);
        if kind == SyntaxKind::COMMA {
            ended = true;
        } else if !kind.is_trivia() {
            count += usize::from(std::mem::take(&mut ended));
            hides |= matches!(kind, SyntaxKind::PIPE | SyntaxKind::L_ANGLE);
        }
    }
    if count < 2 || !hides {
        return Some(count);
    }
    let (root, _) = parse(tree, Takes::Values(None), year)?;
    let call = root.descendants().find(|n| n.kind() == SyntaxKind::CALL_EXPR && n.text_range().start() == TextSize::from(CALL_AT))?;
    Some(ast::CallExpr::cast(call)?.arg_list()?.args().count())
}

/// Is the assignment `node` a named argument, `name = value`?
pub(super) fn is_named(node: &SyntaxNode, outside: Option<&Place<'_>>) -> bool {
    let Some(format) = outside.and_then(|p| p.format) else { return false };
    arguments_with(node, outside).is_some_and(|all| all.take(format + 1).all(|n| n != *node))
}

/// The last name in the path of a macro's `call` and its arguments, with as few nodes as that takes: most calls are
/// of other macros, or have nothing to find.
pub(super) fn name_and_tree(call: &SyntaxNode) -> Option<(SyntaxToken, SyntaxNode)> {
    let tree = call.last_child().filter(|n| n.kind() == SyntaxKind::TOKEN_TREE)?;
    let mut before = std::iter::successors(tree.first_token()?.prev_token(), SyntaxToken::prev_token).filter(|t| !t.kind().is_trivia());
    before.next().filter(|t| t.kind() == SyntaxKind::BANG)?;
    Some((before.next().filter(|t| t.kind() == SyntaxKind::IDENT)?, tree))
}

/// Is `call` of std's macro of that name, as far as its path and the file say? A crate's own `try!` in edition 2015 is taken
/// for std's: it is written to do the same with another error (lewton 0.10.2), and clippy sees its argument in it.
pub(super) fn is_std(call: &ast::MacroCall, own: &OwnMacros<'_>) -> bool {
    let Some(path) = call.path() else { return false };
    if let Some(q) = path.qualifier() {
        return matches!(q.to_string().as_str(), "std" | "core" | "alloc" | "::std" | "::core") && !own.defines(call);
    }
    let is_try = || path.segment().and_then(|s| s.name_ref()).is_some_and(|n| bare(n.text()) == "try");
    !own.defines(call) || (own.year < 2018 && is_try())
}

/// Is `call` of a macro of std's that nagz knows by name and that writes no item? `thread_local!` writes constants.
pub(super) fn is_known_std(call: &ast::MacroCall, own: &OwnMacros<'_>) -> bool {
    let name = call.path().and_then(|p| p.segment()?.name_ref());
    name.is_some_and(|n| bare(n.text()) != "thread_local" && is_std_name(bare(n.text()))) && is_std(call, own)
}

/// Crates with macros that have the names of some of std's and take the same arguments, beside std's own.
const LIKE_STD: &[&str] = &["alloc", "assert_matches", "core", "pretty_assertions", "std"];

/// The macros of std that a lint knows by name and that have no arguments in [`takes`].
const OTHERS: &[&str] =
    &["cfg", "concat", "env", "global_asm", "include_bytes", "include_str", "module_path", "option_env", "stringify", "thread_local"];

/// May a `macro_rules!` in `text` have the name of one of std's macros? A scan, not a parse: it may say yes for one in a
/// comment or a string.
pub(crate) fn may_rename_std(text: &str) -> bool {
    text.match_indices("macro_rules").any(|(at, word)| {
        let after = text[at + word.len()..].trim_start();
        let Some(rest) = after.strip_prefix('!') else { return after.starts_with('/') };
        let rest = rest.trim_start();
        let name = rest.strip_prefix("r#").unwrap_or(rest);
        let end = name.find(|c: char| c != '_' && !c.is_alphanumeric()).unwrap_or(name.len());
        rest.starts_with('/') || is_std_name(&name[..end])
    })
}

/// Whether `text` may have `use std::println as p;` or the like: an `as` after the name of a macro of std's that a lint
/// looks for (`dbg`, `todo`, the three that panic and the four prints), with spaces or a comment between. Found in the text, so that a file with
/// none parses no imports for it.
pub(crate) fn may_rename_a_lint_s_macro(text: &str) -> bool {
    let in_word = |c: char| c == '_' || c.is_alphanumeric();
    text.match_indices("as").any(|(at, _)| {
        if text[..at].ends_with(in_word) || text[at + 2..].starts_with(in_word) {
            return false;
        }
        let before = text[..at].trim_end();
        // A comment of a line ends with it.
        let after_a_line = || text[before.len()..at].contains('\n') && before.lines().next_back().is_some_and(|line| line.contains("//"));
        if before.ends_with("*/") || after_a_line() {
            return true;
        }
        let word = before.rsplit(|c: char| !in_word(c)).next().unwrap_or("");
        matches!(word, "dbg" | "todo" | "print" | "println" | "eprint" | "eprintln" | "panic" | "unimplemented" | "unreachable")
    })
}

fn is_std_name(name: &str) -> bool {
    takes(name).is_some() || OTHERS.contains(&name)
}

/// The names of std's macros that the `macro_rules!` of some files have, by what another file needs to call them by the
/// name alone. A `use` of the name there is seen without this, and rustc refuses a call of one that a `*` brings in: it is
/// ambiguous beside std's.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StdNames {
    /// Nothing.
    pub open: BTreeSet<String>,
    /// A `#[macro_use]` on a `mod` that loads the macro's file.
    pub by_attribute: BTreeSet<String>,
    /// The file has a `#[macro_export]`, so another crate may call them.
    pub exported: bool,
    /// Another file of a package that has the file has a `macro_rules!`: a name that the file renames may be its.
    pub others: bool,
}

impl StdNames {
    pub(crate) fn is_empty(&self) -> bool {
        self.open.is_empty() && self.by_attribute.is_empty() && !self.others
    }
}

/// [`StdNames`] of `file`, whose text is `text`.
pub(crate) fn std_names(text: &str, file: &SyntaxNode) -> StdNames {
    let names: BTreeSet<String> = Found::of(text, file).rules.into_iter().filter(|n| is_std_name(n)).collect();
    // Something hands every macro here on: an attribute, a file below, another macro that has the definition.
    let mut open = false;
    let mut exported = false;
    let mut defines = false;
    for element in file.descendants_with_tokens() {
        match element {
            NodeOrToken::Node(node) => open |= ast::Module::cast(node).is_some_and(|m| m.item_list().is_none()),
            NodeOrToken::Token(token) if token.kind().is_trivia() => {}
            NodeOrToken::Token(token) => {
                exported |= token.text() == "macro_export";
                open |= matches!(token.text(), "macro_export" | "macro_use" | "include");
                open |= defines && token.parent().is_some_and(|p| p.kind() == SyntaxKind::TOKEN_TREE);
                defines = token.text() == "macro_rules";
            }
        }
    }
    let exported = exported && !names.is_empty();
    let (open, by_attribute) = if open { (names, BTreeSet::new()) } else { (BTreeSet::new(), names) };
    StdNames { open, by_attribute, exported, others: false }
}

/// The names that a file gives to macros of its own or of another crate, by a definition or an import by name. Looked
/// for when a call of one of std's names is found, and only then.
pub(crate) struct OwnMacros<'a> {
    /// The edition that the file is parsed in, a year, which its macros' arguments are parsed in too.
    pub(crate) year: u16,
    text: &'a str,
    file: SyntaxNode,
    /// Those that a `macro_rules!` in a file of the package has: which of the two a call here is of may not be known.
    package: &'a StdNames,
    /// Those of the file, for what one of its macros writes.
    around: Option<&'a OwnMacros<'a>>,
    /// Whether a node there is all of what the call gave.
    given: Option<&'a dyn Fn(&SyntaxNode) -> bool>,
    found: OnceCell<Found>,
    /// [`may_rename_a_lint_s_macro`] of the text, which is asked before the tree.
    renames: OnceCell<bool>,
    /// A `use` of another crate's than std's has a `*`.
    globs: OnceCell<bool>,
    /// See [`OwnMacros::listed`].
    listed: OnceCell<HashSet<String>>,
    /// The names of std's crates that the file gives to something else, each with the module that has it so ([`module_at`]).
    hidden: OnceCell<Vec<(&'static str, Option<TextSize>)>>,
}

#[derive(Debug, Default, PartialEq)]
struct Found {
    /// The names, and how many times the file gives each: a rename of std's macro is an alias only where it is the one.
    names: HashMap<String, usize>,
    /// Those of `names` that a `macro_rules!` has.
    rules: HashSet<String>,
    /// The std macros that `use std::name as alias;` gives another name, by that name.
    aliases: HashMap<String, String>,
    /// The words in the `macro_rules!` of each outermost function, which can name a variable, by where it starts.
    local: HashMap<TextSize, HashSet<String>>,
}

impl<'a> OwnMacros<'a> {
    pub(crate) fn new(text: &'a str, file: &SyntaxNode, package: &'a StdNames, year: u16) -> OwnMacros<'a> {
        OwnMacros {
            year,
            text,
            file: file.clone(),
            package,
            around: None,
            given: None,
            found: OnceCell::new(),
            renames: OnceCell::new(),
            globs: OnceCell::new(),
            listed: OnceCell::new(),
            hidden: OnceCell::new(),
        }
    }

    fn found(&self) -> &Found {
        self.found.get_or_init(|| metered("own_macros", || Found::of(self.text, &self.file)))
    }

    pub(crate) fn has(&self, name: &str) -> bool {
        self.around.is_some_and(|around| around.has(name)) || self.package.open.contains(name) || self.found().names.contains_key(name)
    }

    /// Are `count` definitions of a macro `name` all that the file gives the name to? An import, or a definition in a macro's tokens,
    /// may give it to another one.
    pub(crate) fn are_all(&self, name: &str, count: usize) -> bool {
        self.found().names.get(name) == Some(&count)
    }

    /// Is `node` one that a macro of the file writes and that isn't all from its call?
    pub(crate) fn is_written(&self, node: &SyntaxNode) -> bool {
        self.given.is_some_and(|given| !given(node))
    }

    /// Are these for what a macro of the file writes?
    pub(crate) fn is_within(&self) -> bool {
        self.around.is_some()
    }

    /// The names as the file itself has them.
    pub(crate) fn of_the_file(&self) -> &OwnMacros<'a> {
        self.around.map_or(self, |around| around)
    }

    /// These names, for `text`, which a macro of the file writes.
    pub(crate) fn within(&'a self, text: &'a str, root: &SyntaxNode, given: &'a dyn Fn(&SyntaxNode) -> bool) -> OwnMacros<'a> {
        OwnMacros { around: Some(self), given: Some(given), ..OwnMacros::new(text, root, self.package, self.year) }
    }

    /// Is `call` by a name alone, one that the file gives, or by a path into a module of the crate's own that is named as one of
    /// std's crates is?
    pub(crate) fn defines(&self, call: &ast::MacroCall) -> bool {
        let Some(path) = call.path() else { return false };
        if let Some(of) = path.qualifier() {
            let at = call.syntax().ancestors().last().filter(|root| *root == self.file).map(|_| path.syntax().text_range().start());
            return self.hides(&of.to_string(), at);
        }
        path.segment().and_then(|s| s.name_ref()).is_some_and(|n| self.has(bare(n.text())))
    }

    /// [`OwnMacros::defines`] for a call in a macro's arguments, of the macro `name`, whose path is at `at` in the file.
    pub(crate) fn defines_at(&self, name: &str, at: TextSize) -> bool {
        let path = self.text.get(usize::from(at)..).and_then(|text| text.split('!').next()).unwrap_or_default();
        match path.split_once("::") {
            Some((first, _)) => self.hides(first.trim(), Some(at)),
            None => self.has(name),
        }
    }

    /// Does the module around `call`, in the file, import `name` from a crate that has it like std ([`LIKE_STD`])? [`OwnMacros::defines`] takes it for std's.
    pub(crate) fn is_like_std(&self, name: &str, call: &SyntaxNode) -> bool {
        // Nearly no file names one: that is asked before the tree.
        const CRATE: &str = "pretty_assertions";
        self.text.contains(CRATE)
            && matches!(name, "assert_eq" | "assert_ne")
            && tokens_of(self.text, &self.file, CRATE).any(|token| {
                let import = token.parent_ancestors().find(|n| n.kind() == SyntaxKind::USE);
                import.is_some_and(|import| {
                    module_around(&import) == module_around(call)
                        && import
                            .descendants_with_tokens()
                            .any(|e| e.as_token().is_some_and(|t| t.kind() == SyntaxKind::STAR || t.text() == name))
                })
            })
    }

    /// Is `name`, one of std's crates, something else in the module around `at`, or without a place anywhere in the file?
    fn hides(&self, name: &str, at: Option<TextSize>) -> bool {
        if !STD.contains(&name) {
            return false;
        }
        let hidden = self.hidden.get_or_init(|| STD.iter().flat_map(|name| hidden(self.text, &self.file, name)).collect());
        let mut modules = hidden.iter().filter(|(n, _)| *n == name).map(|(_, module)| *module).peekable();
        modules.peek().is_some() && at.is_none_or(|at| modules.any(|module| module == module_at(&self.file, at)))
    }

    /// The std macro that `call`, by a name alone, is an import of std's under another name (`use std::println as p;`).
    pub(crate) fn alias(&self, call: &ast::MacroCall) -> Option<&str> {
        if !*self.renames.get_or_init(|| may_rename_a_lint_s_macro(self.text)) {
            return None;
        }
        let path = call.path().filter(|p| p.qualifier().is_none())?;
        let name = path.segment()?.name_ref()?;
        let found = self.found();
        if self.package.others {
            return None;
        }
        let name = bare(name.text());
        let alias = found.aliases.get(name).filter(|_| found.names.get(name) == Some(&1))?;
        // A `use` of another crate's with a `*` may give any name to one of its macros. Asked last: it walks the imports.
        let globs = || {
            tokens_of(self.text, &self.file, "use")
                .any(|t| t.parent().and_then(ast::Use::cast).and_then(|u| u.use_tree()).is_some_and(|t| foreign_glob(&t, None)))
        };
        (!*self.globs.get_or_init(globs)).then_some(alias.as_str())
    }

    /// The last names that `names` gives, and each name that a `use .. as` of the file, in any scope, gives to one of those.
    pub(crate) fn listed<'n, I: Iterator<Item = &'n str>>(&self, names: impl FnOnce() -> I) -> &HashSet<String> {
        self.listed.get_or_init(|| {
            let mut out: HashSet<String> = names().map(String::from).collect();
            if crate::reexports::imports(self.text).any(|import| import.contains("as")) {
                let trees = tokens_of(self.text, &self.file, "as").filter_map(|t| ast::UseTree::cast(t.parent()?.parent()?));
                let renamed = |tree: ast::UseTree| {
                    let old = tree.path()?.segment()?.name_ref()?;
                    let listed = out.contains(bare(old.text()));
                    if listed { Some(bare(tree.rename()?.name()?.text()).to_string()) } else { None }
                };
                let renamed: Vec<String> = trees.filter_map(renamed).collect();
                out.extend(renamed);
            }
            out
        })
    }

    /// The text of `tree`, when it is in the file's own tree.
    pub(crate) fn text_of(&self, tree: &SyntaxNode) -> Option<&str> {
        self.text.get(std::ops::Range::<usize>::from(tree.text_range()))
    }

    /// Is one of `names` a word in a `macro_rules!` of the function around `node`?
    pub(crate) fn names_beside(&self, node: &SyntaxNode, names: [&str; 2]) -> bool {
        let words = function(node).and_then(|f| self.found().local.get(&f));
        words.is_some_and(|words| names.iter().any(|n| words.contains(*n)))
    }
}

/// The names of std's crates.
const STD: [&str; 3] = ["std", "core", "alloc"];

/// The modules of `file` where `name`, one of std's crates, is a module of the crate's own or what a `use` brings from elsewhere.
fn hidden(text: &str, file: &SyntaxNode, name: &'static str) -> impl Iterator<Item = (&'static str, Option<TextSize>)> {
    let named = |token: SyntaxToken| {
        let at = token.parent()?;
        let node = at.parent()?;
        let gives = match node.kind() {
            SyntaxKind::MODULE => true,
            SyntaxKind::RENAME => {
                let tree = node.parent().and_then(ast::UseTree::cast)?;
                !tree.path().is_some_and(|p| is_a_crate_of_std(&p)) || is_in_a_path(&tree)
            }
            SyntaxKind::PATH_SEGMENT => {
                let path = node.parent().and_then(ast::Path::cast)?;
                let tree = path.syntax().parent().and_then(ast::UseTree::cast)?;
                let is_last = tree.rename().is_none() && tree.use_tree_list().is_none() && tree.star_token().is_none();
                is_last && (path.qualifier().is_some() || is_in_a_path(&tree))
            }
            _ => false,
        };
        gives.then(|| (name, node.parent().and_then(|around| module_around(&around))))
    };
    tokens_of(text, file, name).filter_map(named).collect::<Vec<_>>().into_iter()
}

fn is_a_crate_of_std(path: &ast::Path) -> bool {
    path.qualifier().is_none() && path.segment().and_then(|s| s.name_ref()).is_some_and(|n| STD.contains(&n.text()))
}

/// Is `tree` in the braces of a `use a::{..}`?
fn is_in_a_path(tree: &ast::UseTree) -> bool {
    tree.syntax().ancestors().skip(1).filter_map(ast::UseTree::cast).any(|around| around.path().is_some())
}

/// Where the innermost inline module around `at` in `file` starts.
fn module_at(file: &SyntaxNode, at: TextSize) -> Option<TextSize> {
    let element = file.covering_element(TextRange::empty(at));
    module_around(&element.as_node().cloned().or_else(|| element.parent())?)
}

/// Where the innermost inline module that `node` is in, or is, starts.
fn module_around(node: &SyntaxNode) -> Option<TextSize> {
    node.ancestors().find(|n| n.kind() == SyntaxKind::MODULE).map(|m| m.text_range().start())
}

/// Where the outermost function around `node` starts.
fn function(node: &SyntaxNode) -> Option<TextSize> {
    node.ancestors().filter(|n| n.kind() == SyntaxKind::FN).last().map(|f| f.text_range().start())
}

/// The tokens in `node`, and for a string, which may be a format string, the words in it.
pub(crate) fn words(node: &SyntaxNode) -> impl Iterator<Item = String> + use<> {
    let tokens = counted(node.descendants_with_tokens().filter_map(NodeOrToken::into_token)).filter(|t| !t.kind().is_trivia());
    tokens.flat_map(|t| match t.kind() {
        SyntaxKind::STRING => t.text().split(|c: char| c != '_' && !c.is_alphanumeric()).map(String::from).collect(),
        _ => vec![t.text().to_string()],
    })
}

/// The tokens of `file`, whose text is `text`, that are `word` and nothing else. Found in the text: a walk over every
/// token takes longer than most lints.
fn tokens_of<'a>(text: &'a str, file: &'a SyntaxNode, word: &'a str) -> impl Iterator<Item = SyntaxToken> + 'a {
    let in_word = |c: char| c == '_' || c.is_alphanumeric();
    text.match_indices(word).filter_map(move |(at, _)| {
        if text[..at].ends_with(in_word) || text[at + word.len()..].starts_with(in_word) {
            return None;
        }
        let range = TextRange::at(TextSize::try_from(at).ok()?, TextSize::of(word));
        file.covering_element(range).into_token().filter(|t| t.text_range() == range)
    })
}

impl Found {
    fn of(text: &str, file: &SyntaxNode) -> Found {
        let mut out = Found::default();
        let parent = |token: &SyntaxToken, kind| token.parent().filter(|p| p.kind() == kind);
        for token in tokens_of(text, file, "macro_rules") {
            if let Some(node) = parent(&token, SyntaxKind::MACRO_RULES)
                && let Some(function) = function(&node)
            {
                out.local.entry(function).or_default().extend(words(&node));
            }
            // `macro_rules! name` can be in another macro's arguments too.
            let mut after = std::iter::successors(token.next_token(), SyntaxToken::next_token).filter(|t| !t.kind().is_trivia());
            if after.next().is_some_and(|t| t.kind() == SyntaxKind::BANG)
                && let Some(name) = after.next()
            {
                out.bind(bare(name.text()));
                out.rules.insert(bare(name.text()).to_string());
            }
        }
        for token in tokens_of(text, file, "macro") {
            let name = parent(&token, SyntaxKind::MACRO_DEF).and_then(ast::MacroDef::cast).and_then(|m| m.name());
            if let Some(n) = name {
                out.bind(bare(n.text()));
            }
        }
        for token in tokens_of(text, file, "use") {
            if let Some(tree) = parent(&token, SyntaxKind::USE).and_then(ast::Use::cast).and_then(|u| u.use_tree()) {
                out.imports(&tree, None);
            }
        }
        out
    }

    /// The file gives `name` to a macro.
    fn bind(&mut self, name: &str) {
        *self.names.entry(name.to_string()).or_default() += 1;
    }

    /// The names that `tree` brings in from other crates than std, or under a new name. `root` is where its path starts,
    /// when that is in a tree around it. The `use m;` that gives a path to a `macro_rules! m` of the file is none.
    fn imports(&mut self, tree: &ast::UseTree, root: Option<&str>) {
        let first = tree.path().and_then(|p| std::iter::successors(Some(p), ast::Path::qualifier).last());
        let first = first.map(|p| p.syntax().text().to_string().trim_start_matches("::").to_string());
        let root = root.or(first.as_deref());
        if let Some(inner) = tree.use_tree_list() {
            inner.use_trees().for_each(|t| self.imports(&t, root));
        } else if let Some(new) = tree.rename() {
            let Some(alias) = new.name() else { return };
            let alias = bare(alias.text());
            if matches!(root, Some("std" | "core"))
                && let Some(own) = tree.path().and_then(|p| p.segment()).and_then(|s| s.name_ref())
            {
                self.aliases.insert(alias.to_string(), bare(own.text()).to_string());
            }
            self.bind(alias);
        } else if root.is_none_or(|r| !LIKE_STD.contains(&r)) {
            let name = tree.path().and_then(|p| p.segment()).and_then(|s| s.name_ref());
            let is_own = |n: &str| root == Some(n) && tree.path().is_some_and(|p| p.qualifier().is_none()) && self.rules.contains(n);
            if let Some(n) = name.filter(|n| !is_own(bare(n.text()))) {
                self.bind(bare(n.text()));
            }
        }
    }
}

/// Whether `tree`, in a `use` whose path starts at `root` when it is in a tree around it, has a `*` of another crate's
/// than std's, as [`Found::imports`] reads the roots.
fn foreign_glob(tree: &ast::UseTree, root: Option<&str>) -> bool {
    let first = tree.path().and_then(|p| std::iter::successors(Some(p), ast::Path::qualifier).last());
    let first = first.map(|p| p.syntax().text().to_string().trim_start_matches("::").to_string());
    let root = root.or(first.as_deref());
    if let Some(inner) = tree.use_tree_list() {
        return inner.use_trees().any(|t| foreign_glob(&t, root));
    }
    tree.rename().is_none() && root.is_none_or(|r| !LIKE_STD.contains(&r)) && tree.star_token().is_some()
}

/// The expressions that a macro of std's evaluates.
pub(crate) struct Values {
    pub(crate) nodes: Vec<SyntaxNode>,
    /// The variables that the format string names and no argument gives.
    pub(crate) captured: Vec<String>,
}

/// What `call` evaluates, when it is of one of std's macros and parses as its arguments: none for a macro that drops
/// its tokens. `None` when what becomes of the tokens isn't known.
pub(crate) fn values(call: &ast::MacroCall, own: &OwnMacros<'_>) -> Option<Values> {
    values_and_shift(call, own).map(|(values, _)| values)
}

/// [`values`], and how far a place in their tree is from its place in the tree of `call`.
pub(super) fn values_and_shift(call: &ast::MacroCall, own: &OwnMacros<'_>) -> Option<(Values, i64)> {
    let (name, tree) = name_and_tree(call.syntax())?;
    if !is_std(call, own) {
        return None;
    }
    let mut out = Values { nodes: Vec::new(), captured: Vec::new() };
    if matches!(bare(name.text()), "concat" | "stringify") {
        return Some((out, 0));
    }
    let takes = takes(bare(name.text()))?;
    let (root, shift) = parse(&tree, takes, own.year)?;
    let moved = i64::from(u32::from(tree.text_range().start())) - i64::from(u32::from(shift));
    let Takes::Values(format) = takes else {
        out.nodes.push(root);
        return Some((out, moved));
    };
    let wrapper = root.descendants().filter(|n| n.text_range().start() == TextSize::from(CALL_AT)).find_map(ast::CallExpr::cast)?;
    let mut named = Vec::new();
    for (i, arg) in wrapper.arg_list()?.args().enumerate() {
        if let (ast::Expr::Literal(literal), true) = (&arg, format == Some(i)) {
            let string = ast::String::cast(literal.token())?;
            out.captured = names_in_format(&string.value().ok()?);
        } else if let (ast::Expr::BinExpr(b), true) = (&arg, format.is_some_and(|f| i > f))
            && b.op_kind() == Some(ast::BinaryOp::Assignment { op: None })
        {
            named.push(b.lhs()?.syntax().text().to_string());
            out.nodes.push(b.rhs()?.syntax().clone());
        } else {
            out.nodes.push(arg.syntax().clone());
        }
    }
    out.captured.retain(|c| !named.contains(c));
    Some((out, moved))
}

/// The names in a format string's `{name}`, `{:width$}` and `{:.precision$}`.
pub(super) fn names_in_format(string: &str) -> Vec<String> {
    let is_name = |s: &str| s.starts_with(|c: char| c == '_' || c.is_alphabetic());
    let mut out = Vec::new();
    let mut rest = string;
    while let Some(open) = rest.find('{') {
        rest = &rest[open + 1..];
        if let Some(after) = rest.strip_prefix('{') {
            rest = after;
            continue;
        }
        let Some(close) = rest.find('}') else { break };
        let (argument, spec) = rest[..close].split_once(':').unwrap_or((&rest[..close], ""));
        let counts = spec.match_indices('$').map(|(end, _)| {
            let from = spec[..end].rfind(|c: char| c != '_' && !c.is_alphanumeric());
            let word = from.map_or(&spec[..end], |at| spec[at..end].trim_start_matches(|c: char| c != '_' && !c.is_alphanumeric()));
            // The `0` flag may be before a width.
            word.trim_start_matches(|c: char| c.is_ascii_digit())
        });
        out.extend(std::iter::once(argument.trim()).chain(counts).filter(|s| is_name(s)).map(String::from));
        rest = &rest[close + 1..];
    }
    out
}

/// Run the lints on what is in the arguments of `call`.
pub(super) fn check(
    call: &SyntaxNode,
    name: &SyntaxToken,
    tree: &SyntaxNode,
    config: &Config,
    own: &OwnMacros<'_>,
    outside: Option<&Place<'_>>,
    sink: &mut Inner<'_>,
) {
    let depth = outside.map_or(0, |p| p.depth + 1);
    metered("useless_concat", || {
        super::idioms::macro_call(call, name, own, &mut |lint, start, message| sink(lint, start, message, Above::default()));
    });
    super::uses::macro_call(call, name, tree, config, own, outside, sink);
    assertions(call, name, tree, config, own, outside, sink);
    let Some(takes) = takes(bare(name.text())) else { return };
    let printing = super::idioms::print::format_index(bare(name.text())).is_some();
    let (points, points_within) =
        if super::pointers::is_on() { super::pointers::may_find(bare(name.text()), tree) } else { (false, false) };
    let walk = points_within
        || may_find(tree, takes, config)
        || has_a_placeholder(tree, takes)
        || super::self_names::may_find(tree, outside)
        || super::rest_patterns::may_find(tree)
        || super::uninhabited::may_find(tree)
        || super::flow::may_find(name.text(), tree, config)
        || super::uses::may_find(tree, config, own, outside.is_none());
    if depth >= DEEPEST || !(walk || printing || points) || !ast::MacroCall::cast(call.clone()).is_some_and(|m| is_std(&m, own)) {
        return;
    }
    let Some((root, shift)) = parse(tree, takes, own.year) else { return };
    let format = if let Takes::Values(format) = takes { format } else { None };
    let place = Place { call, outside, format, depth };
    let opens = tree.text_range().start();
    let in_file = |at: TextSize| Some(opens + at.checked_sub(shift)?);
    let printed_by =
        if printing || points { root.descendants().filter(|n| is_wrapper(n, Some(&place))).find_map(ast::CallExpr::cast) } else { None };
    if printing && let Some(wrapper) = &printed_by {
        let name = bare(name.text());
        metered("print", || {
            super::idioms::print::check(call, name, wrapper, &place, &in_file, &mut |lint, start, message| {
                // The attributes around the call, inside these arguments, are those of the print lints.
                let above = if matches!(lint, Lint::PrintStdout | Lint::PrintStderr) { attrs(call) } else { Vec::new() };
                sink(lint, start, message, above.into());
            });
        });
    }
    if let (Some(format), Some(wrapper)) = (format, &printed_by) {
        formatted(wrapper, &place, format, config, own, [points, printing], &mut |lint, start, message| {
            if let Some(start) = in_file(start) {
                sink(lint, start, message.into(), Above::default());
            }
        });
    }
    if !walk {
        return;
    }
    let unexpected = config.on.has(Lint::UnexpectedCfgs);
    for node in super::walk::nodes(&root, super::wants_in_arguments) {
        super::check(&node, config, own, Some(&place), &mut |lint, at, start, message, build| {
            if let Some(start) = in_file(start) {
                let attrs = attrs(at);
                let in_tests = in_tests_within(lint, at);
                sink(lint, start, message, Above { attrs, build, end: in_file(at.text_range().end()), in_tests });
            }
        });
        if unexpected && matches!(node.kind(), SyntaxKind::ATTR | SyntaxKind::MACRO_CALL) {
            metered("unexpected_cfgs", || {
                super::unexpected_cfgs::check(&node, config, own, &mut |at, start, message, under| {
                    if let Some(start) = in_file(start) {
                        sink(Lint::UnexpectedCfgs, start, message, attrs(at).into_iter().chain(under).collect::<Vec<_>>().into());
                    }
                });
            });
        }
        if node.kind() == SyntaxKind::MACRO_CALL
            && let Some((name, tree)) = name_and_tree(&node)
        {
            if name.text() == "dbg" {
                super::dbg_call(&node, own, &mut |lint, at, start, message| {
                    if let Some(start) = in_file(start) {
                        sink(lint, start, message, attrs(at).into());
                    }
                });
            }
            check(&node, &name, &tree, config, own, Some(&place), &mut |lint, start, message, inner| {
                if let Some(start) = in_file(start) {
                    let mut attrs = attrs(&node);
                    let in_tests = inner.in_tests.map(|is| is || in_tests_within(lint, &node) == Some(true));
                    attrs.extend(inner.attrs);
                    sink(lint, start, message, Above { attrs, build: inner.build, end: inner.end.and_then(in_file), in_tests });
                }
            });
        }
    }
}

/// Run the lints on `assert!` and its kin, on the call as a whole.
fn assertions(
    call: &SyntaxNode,
    name: &SyntaxToken,
    tree: &SyntaxNode,
    config: &Config,
    own: &OwnMacros<'_>,
    outside: Option<&Place<'_>>,
    sink: &mut Inner<'_>,
) {
    metered("missing_assert_message", || {
        if super::constructs::assertion(call, name, tree, config, own, outside) {
            sink(Lint::MissingAssertMessage, head_start(call), super::constructs::NO_MESSAGE.into(), Above::default());
        }
    });
    if config.on.has(Lint::FiletypeIsFile) {
        metered("std_values", || {
            if super::std_values::assertion(call, name, tree, config, own, outside) {
                sink(Lint::FiletypeIsFile, head_start(call), super::std_values::DENIES.into(), Above::default());
            }
        });
    }
    if config.on.has(Lint::DebugAssertWithMutCall) {
        metered("debug_assert_with_mut_call", || {
            for (start, message) in super::assertions::check(call, name, tree, config, own, outside) {
                sink(Lint::DebugAssertWithMutCall, start, message.into(), Above::default());
            }
        });
    }
    if config.on.has(Lint::AssertionsOnResultStates) {
        metered("assertions_on_result_states", || {
            if let Some(message) = super::result_states::check(call, name, tree, config, own, outside) {
                sink(Lint::AssertionsOnResultStates, head_start(call), message.into(), Above::default());
            }
        });
    }
    if config.on.has(Lint::FloatCmpConst) {
        metered("float_consts", || {
            if super::float_consts::assertion(call, name, tree, config, own, outside) {
                sink(Lint::FloatCmpConst, head_start(call), super::float_consts::MESSAGE.into(), Above::default());
            }
        });
    }
}

/// Run the lints on the placeholders in the format string of the call `place`, the argument at `format` of `wrapper`'s: `pointer_format` where it `may_point`, and
/// `use_debug` where it `prints`.
fn formatted(
    wrapper: &ast::CallExpr,
    place: &Place<'_>,
    format: usize,
    config: &Config,
    own: &OwnMacros<'_>,
    [may_point, prints]: [bool; 2],
    out: &mut dyn FnMut(Lint, TextSize, &'static str),
) {
    if may_point {
        metered("pointer_format", || {
            for start in super::pointers::found(place.call, wrapper, place, format, config, own) {
                out(Lint::PointerFormat, start, super::pointers::MESSAGE);
            }
        });
    }
    if prints {
        metered("use_debug", || {
            for start in super::calls::debugs(place.call, wrapper, place, format, config) {
                out(Lint::UseDebug, start, super::calls::DEBUG);
            }
        });
    }
}

/// What the lints on the format string of `print!`, `write!` and their kin find in `text`, a whole call of the one that std has as `name`,
/// and where in it.
#[cfg(feature = "types")]
pub(crate) fn printed(text: &str, name: &str, year: u16) -> Vec<(Lint, TextSize, Cow<'static, str>)> {
    const BEFORE: &str = "fn f(){";
    let mut out = Vec::new();
    let mut read = || {
        super::idioms::print::format_index(name)?;
        let takes = takes(name)?;
        let file = nesting::parse(&format!("{BEFORE}{text};}}"), nesting::edition(year))?.syntax_node();
        let call = file.descendants().find(|n| n.kind() == SyntaxKind::MACRO_CALL)?;
        let (_, tree) = name_and_tree(&call)?;
        let (root, shift) = parse(&tree, takes, year)?;
        let format = if let Takes::Values(format) = takes { format } else { None };
        let place = Place { call: &call, outside: None, format, depth: 0 };
        let wrapper = root.descendants().filter(|n| is_wrapper(n, Some(&place))).find_map(ast::CallExpr::cast)?;
        let opens = tree.text_range().start();
        let in_file = |at: TextSize| Some(opens + at.checked_sub(shift)?);
        super::idioms::print::check(&call, name, &wrapper, &place, &in_file, &mut |lint, start, message| {
            out.extend(start.checked_sub(TextSize::of(BEFORE)).map(|start| (lint, start, message)));
        });
        Some(())
    };
    read();
    out
}

/// The arguments of `call`, of one of std's macros that take a format string, as a call's: its name, and how far a place in them is from its place in the file.
fn printing_call(call: &SyntaxNode, year: u16) -> Option<(SyntaxToken, ast::CallExpr, impl Fn(TextRange) -> Option<TextRange> + use<>)> {
    let (name, tree) = name_and_tree(call)?;
    let takes = takes(bare(name.text())).filter(|t| matches!(t, Takes::Values(Some(_))))?;
    let (root, shift) = parse(&tree, takes, year)?;
    let wrapper = root.descendants().filter(|n| n.text_range().start() == TextSize::from(CALL_AT)).find_map(ast::CallExpr::cast)?;
    let opens = tree.text_range().start();
    Some((name, wrapper, move |range: TextRange| Some(range.checked_sub(shift)? + opens)))
}

/// What clippy edits for `print_literal` and `write_literal` in `call`, and where the finding is.
pub(crate) fn literal_edits(call: &SyntaxNode, year: u16) -> Option<(TextSize, Vec<(TextRange, String)>)> {
    let (name, wrapper, in_file) = printing_call(call, year)?;
    let (first, edits) = super::idioms::print::literal_edits(bare(name.text()), &wrapper)?;
    let edits: Option<Vec<_>> = edits.into_iter().map(|(range, new)| Some((in_file(range)?, new))).collect();
    Some((in_file(TextRange::empty(first))?.start(), edits?))
}

/// The name of `call`, a `write!`, a `writeln!` or a `format_args!`, where it has what `print!` takes, and whether a macro writes its format string.
pub(crate) fn printed_inputs(call: &SyntaxNode, year: u16) -> Option<(SyntaxToken, TextRange, bool)> {
    let (name, wrapper, in_file) = printing_call(call, year)?;
    let format = super::idioms::print::format_index(bare(name.text())).unwrap_or(0);
    let (inputs, by_macro) = super::idioms::print::printed_inputs(&wrapper, format)?;
    Some((name, in_file(inputs)?, by_macro))
}

/// The attributes on `node` and what is around it, outermost first.
fn attrs(node: &SyntaxNode) -> Vec<String> {
    let mut chain: Vec<SyntaxNode> = node.ancestors().collect();
    chain.reverse();
    chain.iter().flat_map(own_attrs).collect()
}

/// The arguments' tree in the edition `year`, and how far a token's place in it is from its place after `tree`'s start. `None` for a `tree`
/// that nothing closes, as in a file that is cut off: what its last byte is isn't known.
fn parse(tree: &SyntaxNode, takes: Takes, year: u16) -> Option<(SyntaxNode, TextSize)> {
    use SyntaxKind as K;
    if !matches!(tree.last_child_or_token()?.kind(), K::R_PAREN | K::R_BRACK | K::R_CURLY) {
        return None;
    }
    let text = tree.text().to_string();
    let inside = text.get(1..text.len().checked_sub(1)?)?;
    // The same column as in the file, which a lint compares with that of a later line: a long line of calls doesn't
    // write itself out before each of them.
    let column = if inside.contains('\n') { column(&tree.first_token()?) } else { 0 };
    step(text.len() + column);
    let column = " ".repeat(column);
    let (before, inside, after) = match takes {
        Takes::Values(_) => (format!("fn f(){{f\n{column}("), Cow::Borrowed(inside), ")}"),
        Takes::Array => (format!("fn f(){{\n{column}["), Cow::Borrowed(inside), "]}"),
        Takes::Pattern => {
            let comma = only_comma(tree)?;
            let at = usize::from(comma.text_range().start() - tree.text_range().start()).checked_sub(1)?;
            let mut inside = inside.to_string();
            inside.replace_range(at..=at, "{");
            // A comma at the end, perhaps.
            let end = inside.trim_end().len();
            if inside[..end].ends_with(',') {
                inside.replace_range(end - 1..end, " ");
            }
            (format!("fn f(){{match\n{column} "), Cow::Owned(inside), "=>{}}}")
        }
    };
    let shift = TextSize::of(before.as_str()) - TextSize::from(1);
    let parse = nesting::parse(&format!("{before}{inside}{after}"), nesting::edition(year))?;
    parse.errors().is_empty().then(|| (parse.syntax_node(), shift))
}

/// The arguments `tree` of a macro that takes values as those of a call, in the edition `year`, and where a place in that is in the file.
pub(super) fn given(tree: &SyntaxNode, year: u16) -> Option<(ast::CallExpr, impl Fn(TextSize) -> Option<TextSize> + use<>)> {
    let (root, shift) = parse(tree, Takes::Values(None), year)?;
    let is_it = |n: &SyntaxNode| n.kind() == SyntaxKind::CALL_EXPR && n.text_range().start() == TextSize::from(CALL_AT);
    let call = counted(root.descendants()).find(is_it).and_then(ast::CallExpr::cast)?;
    let opens = tree.text_range().start();
    Some((call, move |at: TextSize| Some(opens + at.checked_sub(shift)?)))
}

/// The `match` that the macro call `call`, a `matches!`, is, in the edition `year`.
pub(super) fn match_of(call: &SyntaxNode, year: u16) -> Option<ast::MatchExpr> {
    let (_, tree) = name_and_tree(call)?;
    let (root, _) = parse(&tree, Takes::Pattern, year)?;
    counted(root.descendants()).find_map(ast::MatchExpr::cast)
}

/// How many characters are before `token` on its line.
pub(super) fn column(token: &SyntaxToken) -> usize {
    let mut count = 0;
    for t in counted(std::iter::successors(token.prev_token(), SyntaxToken::prev_token)) {
        match t.text().rsplit_once('\n') {
            Some((_, line)) => return count + line.chars().count(),
            None => count += t.text().chars().count(),
        }
    }
    count
}

/// The first comma directly in `tree`, when nothing but space follows any other.
fn only_comma(tree: &SyntaxNode) -> Option<SyntaxToken> {
    let mut commas = tree.children_with_tokens().filter_map(NodeOrToken::into_token).filter(|t| t.kind() == SyntaxKind::COMMA);
    let first = commas.next()?;
    let at_the_end = |t: SyntaxToken| {
        let next = std::iter::successors(t.next_sibling_or_token(), SyntaxElement::next_sibling_or_token);
        next.skip_while(|e| e.kind() == SyntaxKind::WHITESPACE).eq(tree.last_child_or_token())
    };
    commas.all(at_the_end).then_some(first)
}

/// Can there be a finding in `tree`? Most arguments have none, and those aren't parsed. It may say yes for nothing.
fn may_find(tree: &SyntaxNode, takes: Takes, config: &Config) -> bool {
    use SyntaxKind as K;
    let (mut shift, mut arithmetic, mut at_least, mut one, mut rest, mut wild) = (false, false, false, false, false, false);
    // A bitwise operator, and a decimal number that `decimal_bitwise_operands` may take for one.
    let (mut masks, mut wide) = (false, false);
    // `=`s that assign, and `&`s and `|`s between two values: tokens here are one character, so `==` is two of them.
    let (mut binds, mut equals, mut bits, mut counted) = (false, 0, 0, false);
    // The token before, and the one before that is no space.
    let (mut last, mut solid) = (K::EOF, K::EOF);
    let mut new_line = false;
    // A `dbg!` makes a literal of the text of its arguments, comments and names too.
    let mut dbg = false;
    let families = families_on(config);
    let names = super::naming::is_on();
    let sequences = super::groupings::is_on();
    let paths = super::absolute_paths::is_on();
    let crates = super::std_crates::is_on();
    let (mut operations, mut colons) = (0, 0);
    // A name that is too short, and what may bind it.
    let (mut short, mut pattern) = (false, matches!(takes, Takes::Pattern));
    for token in tree.descendants_with_tokens().filter_map(NodeOrToken::into_token).skip(1) {
        let (kind, text) = (token.kind(), token.text());
        // A `&`, `*` or `-` after a value is an operator of two sides.
        let infix = is_value_s_end(solid);
        // `^`, `&=` and the like, and a `&` or a `|` between two values that the token after it doesn't double.
        masks |=
            matches!(kind, K::CARET | K::AMPEQ | K::PIPEEQ | K::CARETEQ) || (counted && matches!(last, K::AMP | K::PIPE) && kind != last);
        let found = match kind {
            K::INT_NUMBER | K::FLOAT_NUMBER => {
                one |= text.trim_start_matches(['0', 'x', '_', 'b', 'o']).starts_with('1');
                wide |= super::bit_masks::is_odd(text);
                super::literals::is_odd(text) || super::idioms::may_matter(&token)
            }
            K::STRING | K::BYTE_STRING | K::C_STRING => {
                super::raw_strings::may_report(text)
                    || (kind == K::STRING && super::unicode::is_odd(text))
                    || text.match_indices("\\0").any(|(at, _)| super::literals::is_octal(text, at + 2))
                    || super::invisible::has_one(text)
            }
            // `'a'..'z'`, and `('a')..('z')`.
            K::CHAR => rest || super::unicode::is_odd(text) || super::invisible::has_one(text) || super::idioms::may_matter(&token),
            K::BYTE => rest || super::invisible::has_one(text) || super::idioms::may_matter(&token),
            K::L_PAREN if solid == K::L_PAREN => token.parent().is_some_and(|t| closes(&t) == Some(K::R_PAREN)),
            // An `else` that is empty or ends its line, and an `if` or a block on the line where another ended.
            K::L_CURLY if solid == K::ELSE_KW => next_solid(&token) == Some(K::R_CURLY),
            K::L_CURLY | K::IF_KW if solid == K::R_CURLY => !new_line,
            K::WHITESPACE if last == K::ELSE_KW => text.contains('\n'),
            K::AT | K::CONST_KW | K::FN_KW | K::POUND | K::STATIC_KW | K::THIN_ARROW | K::USE_KW => true,
            K::IDENT if super::panics::may_matter(text) => true,
            K::IDENT => text == "option_env" || text.bytes().all(|b| b == b'_' || b.is_ascii_digit()) || super::idioms::may_matter(&token),
            // An index, for the lints that look at one.
            K::L_BRACK if infix && super::panics::looks_at_indices() => true,
            // `&&` at the start of a line, and a closure's `->`.
            K::AMP | K::AMP2 if infix && new_line => true,
            K::R_ANGLE if last == K::MINUS => true,
            // `a =- b` and `a &&- b`, and a `-` or a `*` that starts a line.
            K::MINUS | K::STAR | K::BANG if is_operator(last) || (infix && new_line) => true,
            _ => {
                binds |= kind == K::LET_KW;
                wild |= kind == K::UNDERSCORE;
                rest |= kind == K::DOT2 || (kind == K::DOT && last == K::DOT);
                at_least |= matches!(kind, K::LTEQ | K::GTEQ) || (kind == K::EQ && matches!(last, K::L_ANGLE | K::R_ANGLE));
                match kind {
                    K::EQ | K::R_ANGLE if last == K::EQ => equals -= 1,
                    K::EQ if last != K::BANG && !is_operator(last) => equals += 1,
                    K::AMP | K::PIPE if last == kind => bits -= i32::from(counted),
                    K::AMP | K::PIPE => bits += i32::from(infix),
                    _ => {}
                }
                shift |= matches!(kind, K::SHL | K::SHR | K::CARET) || (matches!(kind, K::L_ANGLE | K::R_ANGLE) && last == kind);
                arithmetic |= infix && matches!(kind, K::PLUS | K::SLASH | K::PERCENT | K::MINUS | K::STAR);
                super::idioms::may_matter(&token)
            }
        };
        dbg |= kind == K::IDENT && text == "dbg";
        operations += usize::from(sequences && infix && super::groupings::is_operation(kind));
        if paths {
            colons = super::absolute_paths::colons(colons, kind, last, solid);
        }
        if names {
            short |= kind == K::IDENT && super::naming::is_short(text, config);
            pattern |= super::naming::brings_a_pattern(kind, infix);
        }
        let found = found
            || (dbg && !text.is_ascii())
            || of_a_family(families, &token, last, solid, config)
            || (names && super::naming::may_matter(kind, solid))
            || (sequences && operations >= super::groupings::FEWEST)
            || (paths && super::absolute_paths::may_matter(colons, config))
            || (crates && kind == K::IDENT && super::std_crates::may_matter(text));
        if found
            || (short && pattern)
            || ((shift || bits > 0) && arithmetic)
            || (at_least && one)
            || ((rest || binds) && wild)
            || equals > 1
            || (masks && wide)
        {
            return true;
        }
        counted = infix && last != kind;
        last = kind;
        if kind == K::WHITESPACE {
            new_line |= text.contains('\n');
        } else if kind != K::COMMENT {
            solid = kind;
            new_line = false;
        }
    }
    false
}

/// Has the call with the arguments `tree` a string for the lint on those that look like a format string? Most have one that is it: this call's own, or
/// that of a call in its arguments, `format!("{a}")`.
fn has_a_placeholder(tree: &SyntaxNode, takes: Takes) -> bool {
    let format = if let Takes::Values(format) = takes { format } else { None };
    super::placeholders::is_on() && any_placeholder(tree.green(), tree.text_range().start(), format, tree)
}

/// [`has_a_placeholder`] of the green tree `part` in `tree`, which starts at `start`: it makes a token only of a string that may be one. `format` says which of
/// its arguments is a format string.
fn any_placeholder(part: &<GreenNode as Deref>::Target, start: TextSize, format: Option<usize>, tree: &SyntaxNode) -> bool {
    use SyntaxKind as K;
    let mut at = start;
    // How many arguments are before this one, and what is before it that is no space.
    let (mut before, mut solid) = (0, K::EOF);
    for (i, child) in part.children().enumerate() {
        let (kind, from) = (K::from(child.kind().0), at);
        at += child.text_len();
        let found = match child {
            // The first argument of a macro's call in the arguments.
            NodeOrToken::Node(inner) => any_placeholder(inner, from, (solid == K::BANG).then_some(0), tree),
            NodeOrToken::Token(token) if kind == K::STRING && super::placeholders::may_matter(token.text()) => {
                let after = || part.children().skip(i + 1).map(|c| K::from(c.kind().0)).find(|k| !k.is_trivia());
                let is_the_format = format == Some(before)
                    && matches!(solid, K::COMMA | K::L_PAREN | K::L_BRACK | K::L_CURLY)
                    && matches!(after(), Some(K::COMMA | K::R_PAREN | K::R_BRACK | K::R_CURLY));
                let string = || tree.covering_element(TextRange::at(from, child.text_len())).into_token();
                !is_the_format && string().is_some_and(|t| super::placeholders::has_one(&t))
            }
            NodeOrToken::Token(_) => false,
        };
        if found {
            return true;
        }
        before += usize::from(kind == K::COMMA);
        if !kind.is_trivia() {
            solid = kind;
        }
    }
    false
}

/// Which of the families that [`of_a_family`] asks are on, in its order.
fn families_on(config: &Config) -> [bool; 23] {
    let any_on = |lints: &[Lint]| lints.iter().any(|lint| config.on.has(*lint));
    [
        super::restrictions::is_on(),
        super::usages::is_on(),
        super::constructs::is_on(),
        super::calls::is_on(),
        super::values::is_on(),
        super::pushes::is_on(),
        super::std_values::is_on(),
        super::tails::is_on(),
        super::typed::is_on(),
        super::arithmetic::is_on(),
        super::flops::is_on(),
        super::shortcuts::is_on(),
        super::handling::is_on(),
        super::locals::is_on(),
        super::wild_enums::is_on(),
        super::float_consts::is_on(),
        super::slice_asserts::is_on(),
        super::tuple_arrays::is_on(),
        super::regexes::is_on(),
        any_on(super::cases::LINTS),
        any_on(super::leftovers::LINTS),
        any_on(super::unused::LINTS),
        config.check_cfg.is_some() && config.on.has(Lint::UnexpectedCfgs),
    ]
}

/// May `token` matter to a family that is `on`? `last` is the token before it, and `solid` the one before that is no space.
fn of_a_family(on: [bool; 23], token: &SyntaxToken, last: SyntaxKind, solid: SyntaxKind, config: &Config) -> bool {
    let (kind, text) = (token.kind(), token.text());
    let [
        restricted,
        forbids,
        constructs,
        calls,
        values,
        pushes,
        of_std,
        tails,
        typed,
        numbers,
        floats,
        shortcuts,
        handling,
        locals,
        enums,
        compared,
        slices,
        pairs,
        regexes,
        cases,
        leftovers,
        unused,
        unexpected,
    ] = on;
    (restricted && super::restrictions::may_matter(kind, text, last, solid))
        || (forbids && super::usages::may_matter(kind, text, solid, config))
        || (constructs && super::constructs::may_matter(kind, text, solid))
        || (calls && super::calls::may_matter(kind, text))
        || (values && super::values::may_matter(kind, text))
        || (pushes && super::pushes::may_matter(kind, text, last))
        || (of_std && super::std_values::may_matter(kind, text))
        || (tails && super::tails::may_matter(kind, solid))
        || (typed && super::typed::may_matter(kind, text, last))
        || (numbers && super::arithmetic::may_matter(kind, text))
        || (floats && super::flops::may_matter(kind, text))
        || (shortcuts && super::shortcuts::may_matter(kind, text, solid))
        || (handling && super::handling::may_matter(kind, text))
        || (locals && super::locals::may_matter(kind))
        || (enums && super::wild_enums::may_matter(kind))
        || (compared && super::float_consts::may_matter(token, last))
        || (slices && super::slice_asserts::may_matter(token, solid))
        || (pairs && super::tuple_arrays::may_matter(token, solid))
        || (regexes && super::regexes::may_matter(kind, text))
        || (cases && super::cases::may_matter(kind, text, solid))
        || (leftovers && super::leftovers::may_matter(kind, text, last, solid))
        || (unused && super::unused::may_matter(token, solid))
        || (unexpected && super::unexpected_cfgs::may_matter(text))
}

/// The first token after `token` that is no space.
fn next_solid(token: &SyntaxToken) -> Option<SyntaxKind> {
    std::iter::successors(token.next_token(), SyntaxToken::next_token).map(|t| t.kind()).find(|k| *k != SyntaxKind::WHITESPACE)
}

/// The first token after the node that is no space.
fn closes(node: &SyntaxNode) -> Option<SyntaxKind> {
    next_solid(&node.last_token()?)
}

/// Can a value end with the token?
pub(super) fn is_value_s_end(kind: SyntaxKind) -> bool {
    use SyntaxKind as K;
    kind.is_literal() || matches!(kind, K::AWAIT_KW | K::IDENT | K::QUESTION | K::R_BRACK | K::R_CURLY | K::R_PAREN | K::SELF_KW)
}

/// Can the token end an operator of two sides?
fn is_operator(kind: SyntaxKind) -> bool {
    use SyntaxKind as K;
    matches!(
        kind,
        K::EQ
            | K::EQ2
            | K::NEQ
            | K::LTEQ
            | K::GTEQ
            | K::L_ANGLE
            | K::R_ANGLE
            | K::SHL
            | K::SHR
            | K::AMP
            | K::AMP2
            | K::PIPE
            | K::PIPE2
            | K::CARET
            | K::PLUS
            | K::MINUS
            | K::STAR
            | K::SLASH
            | K::PERCENT
    )
}

#[cfg(test)]
mod tests {
    use super::super::tests::places;
    use super::{Found, bare, function, words};
    use crate::{Config, Level, Lint, lint_source};
    use ra_ap_syntax::ast::{self, AstNode, HasName};
    use ra_ap_syntax::{Edition, NodeOrToken, SourceFile, SyntaxKind, SyntaxNode};

    /// [`Found::of`] by a look at every token.
    fn found_by_a_walk(file: &SyntaxNode) -> Found {
        let mut out = Found::default();
        let mut before = [false; 2];
        for element in file.descendants_with_tokens() {
            match element {
                NodeOrToken::Node(node) => match node.kind() {
                    SyntaxKind::MACRO_RULES => {
                        if let Some(function) = function(&node) {
                            out.local.entry(function).or_default().extend(words(&node));
                        }
                    }
                    SyntaxKind::MACRO_DEF => {
                        let name = ast::MacroDef::cast(node).and_then(|m| m.name());
                        if let Some(n) = name {
                            out.bind(bare(n.text()));
                        }
                    }
                    SyntaxKind::USE => {
                        if let Some(tree) = ast::Use::cast(node).and_then(|u| u.use_tree()) {
                            out.imports(&tree, None);
                        }
                    }
                    _ => {}
                },
                NodeOrToken::Token(token) if token.kind().is_trivia() => {}
                NodeOrToken::Token(token) => {
                    if before[1] {
                        out.bind(bare(token.text()));
                        out.rules.insert(bare(token.text()).to_string());
                    }
                    before = [token.text() == "macro_rules", before[0] && token.kind() == SyntaxKind::BANG];
                }
            }
        }
        out
    }

    #[test]
    fn a_rename_of_a_lint_s_macro_is_found_in_the_text() {
        for text in [
            "use std::println as p;",
            "use std::{dbg as d, todo};",
            "use std::eprint\n    as e;",
            "use std::r#todo /* t */ as t;",
            "use std::println // c\n as p;",
            "use std::println\n // c\n // d\n as p;",
        ] {
            assert!(super::may_rename_a_lint_s_macro(text), "{text}");
        }
        for text in [
            "let x = 1 as u8;",
            "use std::vec as v;",
            "use std::println;",
            "fn has() {} // println has",
            "// a\n// as b",
            "f() // a as b\n",
        ] {
            assert!(!super::may_rename_a_lint_s_macro(text), "{text}");
        }
    }

    #[test]
    fn the_names_found_in_the_text_are_those_of_a_walk() {
        let mut texts: Vec<String> = [
            "use a::b; use a::{c as d, std::e, f::*}; pub(crate) use g; fn f() { use h::vec; }",
            "macro_rules! a { () => {} } macro_rules /* b */ ! r#c { () => {} } macro d() {} pub macro e { () => {} }",
            "m! { macro_rules! a { () => { use b::c; macro d() {} } } } // use x::y; macro_rules! z",
            "fn f() { macro_rules! a { (b) => { \"c {d}\" } } } fn r#use() { let (é_use, useé, macro_rules) = 1; r#macro!(); }",
            "macro_rules! ; use ; macro ; macro_rules",
            "\u{feff}use a::é;\r\nconst S: &str = \"use b; macro_rules! c\"use; #[macro_use(use)] mod d;",
            "use a::b use c::d macro_rules! e",
        ]
        .map(String::from)
        .to_vec();
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        for dir in ["fixtures", "fixtures/seeded", "src", "src/syntax", "src/syntax/idioms", "tests/props", "tests/speed/corpus"] {
            for entry in std::fs::read_dir(root.join(dir)).unwrap() {
                let path = entry.unwrap().path();
                if path.is_file() {
                    texts.push(std::fs::read_to_string(path).unwrap());
                }
            }
        }
        for text in texts {
            let file = SourceFile::parse(&text, Edition::Edition2024).tree();
            assert_eq!(Found::of(&text, file.syntax()), found_by_a_walk(file.syntax()), "{text}");
        }
    }

    /// The one known difference from the walk: `²` is a number to `char::is_alphanumeric` and no part of a name to the lexer, so
    /// the scan takes `²use` for one word and passes over the `use` that the walk finds. rustc refuses such a file.
    #[test]
    fn a_keyword_after_a_superscript_is_passed_over() {
        for text in ["²use a::b;", "²macro_rules! b { () => {} }", "²macro b() {}"] {
            let file = SourceFile::parse(text, Edition::Edition2024).tree();
            assert_eq!(Found::of(text, file.syntax()), Found::default(), "{text}");
            assert!(found_by_a_walk(file.syntax()).names.contains_key("b"), "{text}");
        }
    }

    #[test]
    fn a_place_in_arguments_is_the_file_s() {
        assert_eq!(places(Lint::ZeroPrefixedLiteral, "fn f() {\n  assert_eq!(a,\n   01, \"é\", 02); }"), [(3, 4), (3, 13)]);
        assert_eq!(places(Lint::ZeroPrefixedLiteral, "fn f() { println!(\"é {}\", format!(\"{}\", vec![1, 01])); }"), [(1, 49)]);
        assert_eq!(places(Lint::RedundantPattern, "fn f() { assert!(matches!(v, Some(a @ _),)); }"), [(1, 35)]);
        assert_eq!(places(Lint::ZeroPrefixedLiteral, "fn f() { vec![01; 02]; std::assert!(03 == 1); }"), [(1, 15), (1, 19), (1, 37)]);
    }

    #[test]
    fn a_macro_that_isn_t_std_s_is_left_alone() {
        for text in ["m!(01)", "my::vec![01]", "stringify!(01)", "quote!(01)", "concat!(01)", "matches!(a, 01, 02)", "assert!(01 =>)"] {
            assert_eq!(places(Lint::ZeroPrefixedLiteral, &format!("fn f() {{ {text}; }}")), [], "{text}");
        }
    }

    #[test]
    fn a_format_string_and_a_named_argument_are_the_macro_s() {
        let octal = |text: &str| places(Lint::OctalEscapes, &format!("fn f() {{ {text}; }}")).len();
        assert_eq!(octal(r#"println!("\033[0m")"#), 0);
        assert_eq!(octal(r#"assert_eq!(a, "\033", "\033{}", "\033")"#), 2);
        assert_eq!(octal(r#"write!("\033", "\033")"#), 1);
        let assigned = |text: &str| places(Lint::SuspiciousAssignmentFormatting, &format!("fn f() {{ {text}; }}")).len();
        assert_eq!(assigned(r#"println!("{a}", a =-1)"#), 0);
        assert_eq!(assigned(r#"println!("{a}", a = { b =-1 })"#), 1);
        assert_eq!(assigned("dbg!(a =-1)"), 1);
    }

    #[test]
    fn a_format_string_s_names_are_found() {
        for (text, want) in [
            ("{a} {{b}} {c:?} {0} {}", &["a", "c"][..]),
            ("{:w$} {:>1$} {n:.p$} {:+08.q$}", &["w", "n", "p", "q"]),
            ("{:0w$} {:é<w$} {:a<5}", &["w", "w"]),
            ("{ a } {a", &["a"]),
            ("}{", &[]),
        ] {
            assert_eq!(super::names_in_format(text), want, "{text}");
        }
    }

    #[test]
    fn an_attribute_in_arguments_sets_a_level() {
        let mut config = Config::default();
        config.set(Lint::ZeroPrefixedLiteral, Level::Warn);
        let text = "fn f() { assert!({ #[allow(clippy::complexity)] let a = vec![01]; let b = vec![01]; a == b }); }";
        assert_eq!(lint_source(text, &config).into_iter().filter(|f| f.lint == Lint::ZeroPrefixedLiteral).count(), 1);
    }

    /// #42 (2): a macro's arguments are read in the file's edition, where `gen` is a name before 2024, and `async`, `await`,
    /// `dyn` and `try` are before 2018. Clippy 1.100.1 has each of these at these places (2026-12-21).
    #[test]
    fn arguments_are_read_in_the_edition_of_the_file() {
        let at = |edition: u16, lint: Lint, body: &str| {
            let mut config = Config::default();
            config.edition = edition;
            config.set(lint, Level::Warn);
            let found = lint_source(&format!("fn f() {{\n{body}\n}}\n"), &config);
            found.iter().filter(|f| f.lint == lint).map(|f| (f.line, f.column)).collect::<Vec<_>>()
        };
        for (edition, names) in [
            (2015, &["gen", "async", "await", "dyn", "try", "x"][..]),
            (2018, &["gen", "x"]),
            (2021, &["gen", "x"]),
            (2024, &["r#gen", "x"]),
        ] {
            for name in names {
                for (before, after) in [
                    ("assert!(", " == 1);"),
                    ("assert_eq!(", ", 1);"),
                    ("println!(\"{}\", ", ");"),
                    ("eprintln!(\"{}\", ", ");"),
                    ("let _ = vec![", "];"),
                    ("let _ = dbg!(", ");"),
                    ("let _ = matches!(", ", 1);"),
                ] {
                    let column = u32::try_from(before.len()).unwrap() + 1;
                    for value in [format!("{name}.unwrap()"), format!("{name}::a().unwrap()"), format!("s.{name}.unwrap()")] {
                        let body = format!("{before}{value}{after}");
                        assert_eq!(at(edition, Lint::UnwrapUsed, &body), [(2, column)], "{edition}: {body}");
                    }
                    // A lint of the other reader of arguments.
                    let body = format!("{before}{{ {name}; 01 }}{after}");
                    assert_eq!(at(edition, Lint::ZeroPrefixedLiteral, &body).len(), 1, "{edition}: {body}");
                }
            }
        }
    }

    /// `try!(x)`, a macro in 2015 and `r#try!` after it, has `x` where it is, also where a crate of 2015 writes a `try!` of its own.
    #[test]
    fn what_is_in_a_try_is_linted() {
        for (edition, name) in [(2015, "try"), (2015, "r#try"), (2021, "r#try")] {
            let own = "macro_rules! try { ($e:expr) => { match $e { Ok(v) => v, Err(e) => return Err(e) } } }";
            for rules in ["", own] {
                let mut config = Config::default();
                config.set(Lint::DeadCode, Level::Allow);
                config.edition = edition;
                config.set(Lint::NeedlessRawStrings, Level::Warn);
                let rules = rules.replace("try", name);
                let text = format!("{rules}\nfn f() -> R {{\n{name}!(writeln!(d, r\"x\"));\nOk(())\n}}\n");
                let column = u32::try_from(name.len()).unwrap() + 15;
                let found: Vec<_> = lint_source(&text, &config).iter().map(|f| (f.lint, f.line, f.column)).collect();
                // Later one of the crate's own is any macro, and the file has what it writes.
                assert_eq!(found, [(Lint::NeedlessRawStrings, 3, column)], "{edition} {text}");
            }
        }
    }

    #[test]
    fn no_arguments_make_it_panic() {
        let mut config = Config::default();
        for &lint in Lint::ALL {
            config.set(lint, Level::Warn);
        }
        let tokens = [
            "(", ")", "[", "]", "{", "}", ",", ";", "=>", "((a))", "_", "..", "@", "if", "else", "é", "// é\n", "\"", "'z'", "=-", "01",
            "fn",
        ];
        for name in ["assert", "dbg", "matches", "println", "vec"] {
            for a in tokens {
                for b in tokens {
                    let _ = lint_source(&format!("fn f() {{ {name}!({a} {b} 01, {a}); }}"), &config);
                    let _ = lint_source(&format!("{name}!{a}{b}"), &config);
                }
            }
        }
    }
}
