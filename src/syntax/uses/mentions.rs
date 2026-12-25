//! Where a text may name a function as a value, by its tokens alone: as a word that no call follows, in a string of an
//! attribute (`#[command(check = "a::f")]`), or in a name that `paste!` puts together (`[<handle_ $name>]`).

use super::super::bare;
use super::macros::{Rule, Token, may_give_include, may_glue, read, tokens};
use super::under::Attributes;
use crate::outline::{after_lines, is_comment};
use ra_ap_rustc_lexer::TokenKind;
use serde::{Deserialize, Serialize};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashSet};

/// The keys of an attribute whose string is a text or a name of something else.
const TEXTS: &[&str] = &["about", "alias", "doc", "feature", "help", "long", "name", "path", "reason", "rename", "target_os"];

/// What may name a function.
enum Mention<'a> {
    Word(&'a str),
    /// The last name of the path that an attribute's string may be.
    Text(&'a str),
    /// The parts of a name that are written out: `["handle_"]` of `[<handle_ $name>]`.
    Pasted(Vec<&'a str>),
}

/// Give `found` what `text` mentions other than to call it. A word is a call when `(` follows it, and a method or a function's
/// own name when `.` or `fn` is before it; a turbofish is a mention. `found` gets where each one's last token starts too.
fn mentions<'a>(tokens: &[Token<'a>], found: &mut dyn FnMut(Mention<'a>, usize)) {
    // A mention, unless a `(` is next.
    let mut waiting = None;
    // The three tokens before, the last one last.
    let mut last = [""; 3];
    // How many brackets are open since an attribute's, with its own.
    let mut attribute = 0usize;
    // The written parts of a `[<`, and whether a `.` or a `fn` is before it.
    let mut paste: Option<(Vec<&str>, bool)> = None;
    for token in tokens {
        let word = token.text;
        if let Some((mention, at)) = waiting.take()
            && token.kind != TokenKind::OpenParen
        {
            found(mention, at);
        }
        let is_named = |before: &str| matches!(before, "." | "fn");
        match token.kind {
            TokenKind::OpenBracket if attribute > 0 || last[2] == "#" || (last[1] == "#" && last[2] == "!") => attribute += 1,
            TokenKind::CloseBracket => {
                attribute = attribute.saturating_sub(1);
                if let Some((parts, false)) = paste.take()
                    && last[2] == ">"
                {
                    waiting = Some((Mention::Pasted(parts), token.at));
                }
            }
            TokenKind::Lt if last[2] == "[" => paste = Some((Vec::new(), is_named(last[1]))),
            TokenKind::Ident | TokenKind::RawIdent => {
                if let Some((parts, _)) = &mut paste
                    && !matches!(last[2], "$" | ":")
                {
                    parts.push(bare(word));
                }
                // `..f` is a range, whose two dots are two tokens.
                if !is_named(last[2]) || (last[1] == "." && last[2] == ".") {
                    waiting = Some((Mention::Word(bare(word)), token.at));
                }
            }
            TokenKind::Literal { .. } => {
                let inside = word.split('"').nth(1);
                if let Some((parts, _)) = &mut paste {
                    parts.push(inside.unwrap_or(word));
                }
                if attribute > 0
                    && !(last[2] == "=" && TEXTS.contains(&last[1]))
                    && let Some(path) = inside
                {
                    found(Mention::Text(bare(path.rsplit("::").next().unwrap_or(path).trim())), token.at);
                }
            }
            _ => {}
        }
        last = [last[1], last[2], word];
    }
    if let Some((mention, at)) = waiting {
        found(mention, at);
    }
}

/// `name` without what `paste!`'s modifiers change: `Handle:snake` is `handle`.
fn plain(name: &str) -> String {
    name.chars().filter(|c| *c != '_').flat_map(char::to_lowercase).collect()
}

/// How many times the pasted names of a file are compared with a name: after that, each name may be one of them.
const MOST_COMPARED: usize = 1 << 18;

/// The names that a file's `paste!`s put together, by the parts that are written.
#[derive(Default)]
struct Pasted {
    names: HashSet<Vec<String>>,
    compared: Cell<usize>,
}

impl Pasted {
    fn add(&mut self, parts: Vec<&str>) {
        self.names.insert(parts.into_iter().map(plain).collect());
    }

    /// May one of them, with what a macro puts between its parts, be `name`?
    fn may_be(&self, name: &str) -> bool {
        self.compared.set(self.compared.get().saturating_add(self.names.len()));
        let name = plain(name);
        let is_it = |parts: &Vec<String>| parts.iter().all(|part| name.contains(part.as_str()));
        self.compared.get() > MOST_COMPARED || self.names.iter().any(is_it)
    }
}

/// What a file names other than by a word of its own.
#[derive(Default)]
pub(super) struct Indirect {
    texts: HashSet<String>,
    pasted: Pasted,
}

impl Indirect {
    pub(super) fn of(text: &str) -> Indirect {
        let mut out = Indirect::default();
        let tokens = tokens(text);
        mentions(&tokens, &mut |mention, _| match mention {
            Mention::Word(_) => {}
            Mention::Text(name) => drop(out.texts.insert(name.to_string())),
            Mention::Pasted(parts) => out.pasted.add(parts),
        });
        let macros = read(&tokens, &|_| true);
        let apart: HashSet<&str> = macros.rules.iter().filter(|r| r.apart).map(|r| r.name.as_str()).collect();
        out.texts.extend(macros.given.into_iter().filter(|(to, _)| apart.contains(to.as_str())).map(|(_, name)| name));
        out.texts.extend(macros.glued);
        out
    }

    pub(super) fn has(&self, name: &str) -> bool {
        self.texts.contains(name) || self.pasted.may_be(name)
    }
}

/// What a file says of the names that are looked for ([`scan`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Scan {
    /// Those that it may use as a value, whatever the build.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) named: Vec<String>,
    /// Those that it may use so only under attributes that may leave the use out of a build ([`super::under`]): each with those of one use.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) under: Vec<(String, Vec<String>)>,
    /// It has an `include!`, whose file may name anything.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) includes: bool,
    /// Its `macro_rules!`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) rules: Vec<Rule>,
    /// The macros that it calls with a call of one of the names, and that name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) given: Vec<(String, String)>,
    /// The macros that it calls with the word `include`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) given_include: Vec<String>,
}

/// How many names a text is searched for before it is lexed: with more it is lexed at once, or the work would grow with the
/// names times the size of the crate.
const MOST_SEARCHES: usize = 16;

/// Which names of `wanted` `text` may use as a value.
pub(crate) fn scan(text: &str, wanted: &BTreeSet<String>) -> Scan {
    let mut named: BTreeSet<&String> = BTreeSet::new();
    let mut out = Scan { includes: includes(text), ..Scan::default() };
    let by_name = wanted.len() > MOST_SEARCHES || text.contains("[<") || wanted.iter().any(|name| text.contains(name.as_str()));
    let by_macro = || text.contains("macro_rules") || may_give_include(text) || (wanted.iter().any(|n| n.contains('_')) && may_glue(text));
    if by_name || by_macro() {
        let mut pasted = Pasted::default();
        let tokens = tokens(text);
        let mut places: BTreeMap<&String, Vec<usize>> = BTreeMap::new();
        mentions(&tokens, &mut |mention, at| match mention {
            Mention::Word(name) | Mention::Text(name) => {
                if let Some(name) = wanted.get(name) {
                    places.entry(name).or_default().push(at);
                }
            }
            Mention::Pasted(parts) => pasted.add(parts),
        });
        named.extend(wanted.iter().filter(|name| pasted.may_be(name)));
        let macros = read(&tokens, &|name| wanted.contains(name));
        named.extend(macros.glued.iter().filter_map(|name| wanted.get(name)));
        (out.rules, out.given, out.given_include) = (macros.rules, macros.given, macros.given_include);
        places.retain(|name, _| !named.contains(name));
        let attributes = if places.is_empty() { None } else { Attributes::of(text) };
        for (name, places) in places {
            let under: BTreeSet<Vec<String>> = places.iter().map(|at| attributes.as_ref().map_or_default(|a| a.around(*at))).collect();
            // The first is the one with the fewest: none.
            if under.first().is_none_or(Vec::is_empty) {
                named.insert(name);
            } else {
                out.under.extend(under.into_iter().map(|attributes| (name.clone(), attributes)));
            }
        }
    }
    out.named = named.into_iter().cloned().collect();
    out
}

/// Does `text` have an `include!`, or a `use` that gives it another name? A scan that may say yes for nothing.
pub(crate) fn includes(text: &str) -> bool {
    text.match_indices("include").any(|(at, word)| {
        let after = after_lines(&text[at + word.len()..]);
        let before = text[..at].trim_end();
        let before = before.strip_suffix("r#").unwrap_or(before);
        let renames = after.strip_prefix("as").is_some_and(|a| a.starts_with(char::is_whitespace) || is_comment(a));
        after.starts_with('!') || is_comment(after) || (renames && (before.ends_with([':', '{', ',']) || before.ends_with("*/")))
    })
}

#[cfg(test)]
mod tests {
    use super::{Indirect, scan};
    use std::collections::BTreeSet;

    fn named(text: &str) -> Vec<String> {
        scan(text, &["f", "make_it", "r_e"].map(String::from).into()).named
    }

    #[test]
    fn a_word_is_a_mention_unless_it_is_called_or_declared() {
        for text in ["g(f)", "k(..f)", "k(..=f)", "k(1..f)", "k(.. f)", "let x = f;", "use a::f;", "f::<u8>()", "m!(f)", "r#f", "a::f"] {
            assert_eq!(named(text), ["f"], "{text}");
        }
        for text in ["f()", "f ()", "x.f", "fn f() {}", "// f\n", "\"f\"", "/* f */", "ff"] {
            assert_eq!(named(text), [""; 0], "{text}");
        }
    }

    #[test]
    fn a_string_of_an_attribute_is_a_mention() {
        for text in ["#[a(b = \"f\")]", "#![a = \"x::f\"]", "#[a(\"f\")]", "#[a([1], b = r#\"f\"#)]", "m! { #[a(b = \"f\")] x }"] {
            assert_eq!(named(text), ["f"], "{text}");
            assert!(Indirect::of(text).has("f"), "{text}");
        }
        for text in ["#[a(name = \"f\")]", "#[doc = \"f\"]", "#[a] const X: &str = \"f\";", "let x = \"f\";", "#[a = \"f g\"]"] {
            assert_eq!(named(text), [""; 0], "{text}");
            assert!(!Indirect::of(text).has("f"), "{text}");
        }
    }

    #[test]
    fn a_pasted_name_may_be_each_that_has_its_written_parts() {
        for text in ["[<make_ $x>]", "[<$x _it>]", "[<Make $x:camel>]", "[<make_ $x:lower _it>]", "[<\"make\" $x>]"] {
            assert_eq!(named(text), ["make_it"], "{text}");
            assert!(Indirect::of(text).has("make_it"), "{text}");
        }
        // Nothing of it is written.
        assert_eq!(named("x([<$a $b>])"), ["f", "make_it", "r_e"]);
        // A call, a function's own name, and types and comparisons that begin alike.
        for text in ["[<make_ $x>]()", "fn [<make_ $x>]() {}", "[<u8 as A>::B; 3]", "[<[u8]>::len(x)]", "a[0] < b[1] > c"] {
            assert_eq!(named(text), [""; 0], "{text}");
        }
    }

    #[test]
    fn many_names_are_looked_for_in_one_pass() {
        let wanted: BTreeSet<String> = (0..40).map(|i| format!("f{i}")).collect();
        assert_eq!(scan("g(f7); f8();", &wanted).named, ["f7"]);
        assert!(scan("include!(\"x\");", &wanted).includes);
    }

    #[test]
    fn an_include_is_seen_with_a_space_and_under_another_name() {
        for text in [
            "include!(\"x\")",
            "std::include ! (\"x\")",
            "include /* c */ !(\"x\")",
            "use std::include as inc;",
            "use std::{include as inc};",
            "use std::r#include as inc;",
            "use std::include /* c */ as inc;",
            "use std::include as/* c */inc;",
            "include // c\n!(\"x\")",
            "include // c\n// d\n  !(\"x\")",
        ] {
            assert!(super::includes(text), "{text}");
        }
        for text in [
            "include_str!(\"x\")",
            "let include = 1;",
            "// what to include as an argument\n",
            "// (don't include\n// the text)",
            "use a::include;",
            "include as u8",
            "// what to include // or\nlet x = !y;",
        ] {
            assert!(!super::includes(text), "{text}");
        }
    }

    /// 8,000 pasted names and as many functions took 3 s when each was compared with each.
    #[test]
    fn with_too_many_pasted_names_to_compare_each_function_counts_as_named() {
        let of = |n: usize| {
            let text: String = (0..n).map(|i| format!("[<g{i}_ $x>];")).collect();
            let wanted: BTreeSet<String> = (0..n).map(|i| format!("f{i}")).collect();
            (scan(&text, &wanted).named.len(), Indirect::of(&text).has("f"))
        };
        assert_eq!(of(100), (0, false));
        assert!(of(600).0 > 100);
    }
}
