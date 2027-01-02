//! `large_include_file` of clippy's `restriction` group: an `include_str!` or an `include_bytes!` of a file larger than `max-include-file-size`.
//!
//! Ported from clippy's `large_include_file.rs` (rust-clippy at `rust-1.101.0`): a late pass over the literals that the two macros leave, and an early one
//! over `#[doc = include_str!(..)]`. The size is asked of the files ([`Files::size`]), so nothing of this is in the cache of what a file says by itself.

use crate::files::{Files, normalize};
use crate::gated::levels_of;
use crate::krate::Crate;
use crate::nesting;
use crate::outline::{Attrs, attrs_of, metas};
use crate::source::LineIndex;
use crate::syntax::walk::nodes;
use crate::syntax::{bare, segments};
use crate::texts::Texts;
use crate::{Config, Finding, Lint};
use ra_ap_syntax::ast::{self, AstNode, AstToken};
use ra_ap_syntax::{NodeOrToken, SyntaxKind, SyntaxNode, SyntaxToken, TextSize};
use std::path::PathBuf;

const LINT: Lint = Lint::LargeIncludeFile;

/// What this gets wrong, for [`Lint::gap`].
pub(crate) const GAP: &str = "a path that a macro other than `concat!` and `env!(\"CARGO_MANIFEST_DIR\")` gives, such as one in `OUT_DIR`; one of the two macros by another name (`use std::include_str as a`), or in the \
     arguments of a macro that isn't one of std's usual ones; one in what an `include!` or a macro's `mod` loads; and with `--base`, a change to nothing but a file outside of the package that includes it";

/// What stands for the package's directory at the start of a path: no path has it.
const PACKAGE: char = '\0';

/// A group or a token of a macro's arguments.
type Part = NodeOrToken<SyntaxNode, SyntaxToken>;

/// Every finding in a crate, with its file.
pub(crate) fn check(krate: &Crate<'_>, config: &Config, texts: &Texts<'_>, files: &dyn Files, out: &mut Vec<(PathBuf, Finding)>) {
    let Some(root) = krate.modules.first().filter(|_| config.on.has(LINT)) else { return };
    let most = config.items.max_include_file_size;
    let loaded = krate.loads.iter().map(|load| (load.module, load.file.as_path()));
    for (module, file) in std::iter::once((0, root.file)).chain(loaded) {
        let module = &krate.modules[module];
        let Some(text) = texts.read(file).filter(|text| may_include(text)) else { continue };
        // Where the lint is allowed only an attribute in the file turns it on, and that names it or its group.
        if levels_of(krate, config, LINT, module, &Attrs::default()).is_empty()
            && !["large_include_file", "restriction"].iter().any(|name| text.contains(name))
        {
            continue;
        }
        let Some(tree) = nesting::tree_in(&text, config.edition) else { continue };
        let is_large = |path: &str| {
            let path = match path.strip_prefix(PACKAGE) {
                // The package's directory has no name in a tree that starts there.
                Some(rest) => file.ancestors().skip(1).find(|dir| files.has(&dir.join("Cargo.toml"))).zip(rest.strip_prefix('/')),
                None => file.parent().zip(Some(path)),
            };
            path.and_then(|(dir, path)| files.size(&normalize(&dir.join(path), files))).is_some_and(|size| size > most)
        };
        let lines = LineIndex::new(&text);
        for (place, at) in included(tree.syntax(), &is_large) {
            let Some(own) = around(&place) else { continue };
            let (line, column) = lines.position(&text, at);
            for level in levels_of(krate, config, LINT, module, &own) {
                crate::work::found(LINT);
                let message = "attempted to include a large file".to_string();
                out.push((file.to_path_buf(), Finding { lint: LINT, level, line, column, message, suggestion: None }));
            }
        }
    }
}

/// Does `text` name one of the two macros?
pub(crate) fn may_include(text: &str) -> bool {
    text.contains("include_str") || text.contains("include_bytes")
}

/// The attributes from the file to `node`; `None` where one leaves it out of every build. The file's own are its module's.
fn around(node: &SyntaxNode) -> Option<Attrs> {
    let mut outer: Vec<SyntaxNode> = node.ancestors().filter(|n| n.kind() != SyntaxKind::SOURCE_FILE).collect();
    outer.reverse();
    outer.iter().try_fold(Attrs::default(), |attrs, node| Some(attrs.then(&attrs_of(metas(node))?)))
}

/// The places in `file` that include what `is_large`: a node there, and where the finding is.
fn included(file: &SyntaxNode, is_large: &dyn Fn(&str) -> bool) -> Vec<(SyntaxNode, TextSize)> {
    let own: Vec<String> = nodes(file, |kind| kind == SyntaxKind::MACRO_RULES)
        .filter_map(|m| ast::HasName::name(&ast::MacroRules::cast(m)?).map(|n| bare(n.text()).to_string()))
        .collect();
    let is_own = |name: &str| own.iter().any(|n| n == name);
    let mut out = Vec::new();
    for node in nodes(file, |kind| kind == SyntaxKind::MACRO_CALL) {
        let Some(call) = ast::MacroCall::cast(node.clone()) else { continue };
        let (Some(names), Some(tree)) = (call.path().and_then(|p| segments(&p)), call.token_tree()) else { continue };
        let Some(name) = of_std(&names).filter(|name| !is_own(name)) else { continue };
        if !includes(name) {
            in_arguments(name, tree.syntax(), &is_own, &mut |tree, at| {
                if path_of(tree).is_some_and(|path| is_large(&path)) {
                    out.push((node.clone(), at));
                }
            });
            continue;
        }
        let Some(at) = place_of(&node) else { continue };
        if path_of(tree.syntax()).is_some_and(|path| is_large(&path)) {
            out.push((node, at));
        }
    }
    out
}

/// The name of the macro of std's that `names` may be.
fn of_std(names: &[String]) -> Option<&str> {
    match names {
        [name] => Some(name),
        [root, name] if matches!(root.as_str(), "core" | "std") => Some(name),
        _ => None,
    }
}

fn includes(name: &str) -> bool {
    matches!(name, "include_bytes" | "include_str")
}

/// Where a finding of `call` is, a call of one of the two: an expression's own place, or that of the attribute whose docs it gives. clippy has no other.
fn place_of(call: &SyntaxNode) -> Option<TextSize> {
    // In a pattern it is no expression.
    let expression = call.parent().filter(|p| p.kind() == SyntaxKind::MACRO_EXPR)?;
    let Some(attr) = expression.ancestors().find(|n| n.kind() == SyntaxKind::ATTR) else { return Some(call.text_range().start()) };
    // clippy reads the text of the attribute, which has to be `doc = include_str!`.
    let text = attr.text().to_string();
    let inside = text.find('[').zip(text.rfind(']')).and_then(|(from, to)| text.get(from + 1..to))?;
    let value = inside.trim().strip_prefix("doc")?.trim().strip_prefix('=')?.trim();
    (value.starts_with("include_str!") || value.starts_with("include_bytes!")).then(|| attr.text_range().start())
}

/// Of the macros of std's whose arguments are expressions, whether `name` writes a literal into a text that it formats; `None` for any other.
fn formats(name: &str) -> Option<bool> {
    Some(match name {
        "eprint" | "eprintln" | "format" | "format_args" | "panic" | "print" | "println" | "todo" | "unimplemented" | "unreachable"
        | "write" | "writeln" => true,
        "assert" | "assert_eq" | "assert_ne" | "dbg" | "debug_assert" | "debug_assert_eq" | "debug_assert_ne" | "thread_local" | "vec" => {
            false
        }
        _ => return None,
    })
}

/// Call `found` with the arguments and the place of each call of the two macros in `tree`, the arguments of the macro `name`. One that is all of an
/// argument is none of clippy's: it is then the outer macro's.
fn in_arguments(name: &str, tree: &SyntaxNode, is_own: &dyn Fn(&str) -> bool, found: &mut dyn FnMut(&SyntaxNode, TextSize)) {
    use SyntaxKind as K;
    let Some(formats) = formats(name) else { return };
    let solid = |t: &SyntaxToken| !t.kind().is_trivia();
    let before = |t: &SyntaxToken| std::iter::successors(t.prev_token(), SyntaxToken::prev_token).find(solid);
    let after = |t: &SyntaxToken| std::iter::successors(t.next_token(), SyntaxToken::next_token).find(solid);
    for inner in nodes(tree, |kind| kind == K::TOKEN_TREE).filter(|inner| inner != tree) {
        let called = inner.first_token().and_then(|t| before(&t)).filter(|t| t.kind() == K::BANG).and_then(|t| before(&t));
        let Some(called) = called.filter(|t| t.kind() == K::IDENT && includes(bare(t.text())) && !is_own(bare(t.text()))) else { continue };
        // Every group around it has to be one of an expression: another macro there may do anything with what it is given.
        let around = inner.ancestors().skip(1).take_while(|n| n != tree);
        let is_called =
            |group: SyntaxNode| group.first_token().and_then(|t| before(&t)).is_some_and(|t| t.kind() == K::BANG && is_a_call(&t));
        if around.into_iter().any(is_called) {
            continue;
        }
        let first = start_of_path(called, &before);
        let (Some(last), Some(mut left)) = (inner.last_token(), before(&first)) else { continue };
        let Some(mut right) = after(&last) else { continue };
        // Parentheses alone around it change nothing.
        while left.kind() == K::L_PAREN && right.kind() == K::R_PAREN && left.parent().as_ref() != Some(tree) {
            let (Some(l), Some(r)) = (before(&left), after(&right)) else { break };
            if matches!(l.kind(), K::IDENT | K::R_PAREN | K::R_BRACK | K::BANG | K::R_ANGLE) {
                break;
            }
            (left, right) = (l, r);
        }
        // `a = include_str!("b")`, a format's named argument, or the whole value of a `thread_local!`.
        let is_named = |t: &SyntaxToken| {
            if name == "thread_local" {
                return t.kind() == K::EQ;
            }
            let name = before(t).filter(|n| formats && t.kind() == K::EQ && n.kind() == K::IDENT);
            name.and_then(|n| before(&n)).is_some_and(|t| t.kind() == K::COMMA)
        };
        let of_the_call = left.parent().as_ref() == Some(tree);
        let starts = matches!(left.kind(), K::COMMA | K::L_BRACK | K::L_CURLY | K::L_PAREN | K::SEMICOLON) || is_named(&left);
        let ends = matches!(right.kind(), K::COMMA | K::R_BRACK | K::R_CURLY | K::R_PAREN | K::SEMICOLON);
        if !(of_the_call && starts && ends) {
            found(&inner, first.text_range().start());
        }
    }
}

/// Is `bang` that of a macro's call, and no `!` that negates?
fn is_a_call(bang: &SyntaxToken) -> bool {
    bang.prev_token().is_some_and(|t| t.kind() == SyntaxKind::IDENT)
}

/// The first token of the path that `name` ends.
fn start_of_path(name: SyntaxToken, before: &dyn Fn(&SyntaxToken) -> Option<SyntaxToken>) -> SyntaxToken {
    let mut first = name;
    // A `::` is two tokens in a macro's arguments.
    while let Some(colon) = before(&first).filter(|t| t.kind() == SyntaxKind::COLON || t.kind() == SyntaxKind::COLON2) {
        let colon = if colon.kind() == SyntaxKind::COLON { before(&colon).filter(|t| t.kind() == SyntaxKind::COLON) } else { Some(colon) };
        let Some(segment) = colon.and_then(|c| before(&c)).filter(|t| t.kind() == SyntaxKind::IDENT) else { break };
        first = segment;
    }
    first
}

/// The path that the arguments `tree` give: a literal, or a `concat!` of some, with the package's directory for `env!("CARGO_MANIFEST_DIR")`.
fn path_of(tree: &SyntaxNode) -> Option<String> {
    let tokens: Vec<Part> = tree.children_with_tokens().filter(|t| !t.kind().is_trivia()).collect();
    let inside = tokens.get(1..tokens.len().checked_sub(1)?)?;
    let (value, rest) = piece(inside)?;
    matches!(rest, [] | [NodeOrToken::Token(_)]).then_some(value).filter(|_| rest.iter().all(|t| t.kind() == SyntaxKind::COMMA))
}

/// The text that `tokens` start with, and those after it.
fn piece(tokens: &[Part]) -> Option<(String, &[Part])> {
    match tokens {
        [NodeOrToken::Token(text), rest @ ..] if text.kind() == SyntaxKind::STRING => {
            let value = ast::String::cast(text.clone())?.value().ok()?.into_owned();
            Some((value, rest))
        }
        [NodeOrToken::Token(name), NodeOrToken::Token(bang), NodeOrToken::Node(given), rest @ ..]
            if name.kind() == SyntaxKind::IDENT && bang.kind() == SyntaxKind::BANG =>
        {
            let given: Vec<_> = given.children_with_tokens().filter(|t| !t.kind().is_trivia()).collect();
            let mut left = given.get(1..given.len().checked_sub(1)?)?;
            match name.text() {
                "env" => {
                    let (value, _) = piece(left)?;
                    (value == "CARGO_MANIFEST_DIR").then(|| (PACKAGE.to_string(), rest))
                }
                "concat" => {
                    let mut out = String::new();
                    while !left.is_empty() {
                        let (value, more) = piece(left)?;
                        out.push_str(&value);
                        left = match more {
                            [] => more,
                            [comma, more @ ..] if comma.kind() == SyntaxKind::COMMA => more,
                            _ => return None,
                        };
                    }
                    Some((out, rest))
                }
                _ => None,
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use crate::Lint;
    use crate::crate_lints::tests::found_here;

    // The answers in these tests are clippy 1.101.0's (2027-01-02).

    /// The fixture's marks, which need the files of its crate.
    #[test]
    fn the_fixture_is_what_nagz_finds() {
        let text = include_str!("../fixtures/seeded/large_include_file.rs.txt");
        let toml = include_str!("../fixtures/seeded/large_include_file.clippy.toml");
        let manifest = format!("[package]\nname = \"a\"\nedition = \"2024\"\n# {}\n", "long ".repeat(20));
        let files = [("src/lib.rs", text), ("Cargo.toml", manifest.as_str()), ("clippy.toml", toml)];
        let marked = text.lines().enumerate().filter(|(_, line)| line.ends_with("//~ clippy::large_include_file"));
        let mut marked: Vec<String> = marked.map(|(i, _)| format!("src/lib.rs:{}", i + 1)).collect();
        let mut found = found_here(&files, Lint::LargeIncludeFile);
        marked.sort();
        found.sort();
        assert_eq!(found, marked);
    }

    #[test]
    fn a_path_starts_from_the_file_s_directory() {
        let of = |path: &str| {
            let a = format!("const A: &str = include_str!({path});\n");
            let files = [
                ("src/lib.rs", "#![warn(clippy::large_include_file)]\nmod a;\n"),
                ("src/a/mod.rs", &a),
                ("src/a/big", "123"),
                ("big", "1234"),
                ("clippy.toml", "max-include-file-size = 2"),
            ];
            found_here(&files, Lint::LargeIncludeFile).len()
        };
        for path in ["\"big\"", "\"../../big\"", "concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/big\")", "concat!(\"b\", \"ig\",)"] {
            assert_eq!(of(path), 1, "{path}");
        }
        // No such file, and what nagz doesn't know.
        for path in ["\"../big\"", "concat!(env!(\"OUT_DIR\"), \"/big\")", "a!()", "", "\"big\", 1"] {
            assert_eq!(of(path), 0, "{path}");
        }
    }

    #[test]
    fn a_macro_of_the_file_by_the_name_is_another() {
        let files = [
            (
                "src/lib.rs",
                "#![warn(clippy::large_include_file)]\nmacro_rules! include_str { ($a:tt) => { $a } }\nconst A: &str = include_str!(\"big\");\n",
            ),
            ("src/big", "123"),
            ("clippy.toml", "max-include-file-size = 2"),
        ];
        assert_eq!(found_here(&files, Lint::LargeIncludeFile), [""; 0]);
    }
}
