//! Where a text may name a function as a value, by its tokens alone: as a word that no call follows, in a string of an
//! attribute (`#[command(check = "a::f")]`), or in a name that `paste!` puts together (`[<handle_ $name>]`).

use super::super::bare;
use ra_ap_rustc_lexer::{FrontmatterAllowed, TokenKind, tokenize};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashSet};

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
/// own name when `.` or `fn` is before it; a turbofish is a mention. The lexer keeps comments out.
fn mentions<'a>(text: &'a str, found: &mut dyn FnMut(Mention<'a>)) {
    let mut at = 0usize;
    // A mention, unless a `(` is next.
    let mut waiting = None;
    // The three tokens before, the last one last.
    let mut last = [""; 3];
    // How many brackets are open since an attribute's, with its own.
    let mut attribute = 0usize;
    // The written parts of a `[<`, and whether a `.` or a `fn` is before it.
    let mut paste: Option<(Vec<&str>, bool)> = None;
    for token in tokenize(text, FrontmatterAllowed::No) {
        let start = at;
        at = at.saturating_add(token.len as usize);
        if matches!(token.kind, TokenKind::Whitespace | TokenKind::LineComment { .. } | TokenKind::BlockComment { .. }) {
            continue;
        }
        let word = text.get(start..at).unwrap_or_default();
        if let Some(mention) = waiting.take()
            && token.kind != TokenKind::OpenParen
        {
            found(mention);
        }
        let is_named = |before: &str| matches!(before, "." | "fn");
        match token.kind {
            TokenKind::OpenBracket if attribute > 0 || last[2] == "#" || (last[1] == "#" && last[2] == "!") => attribute += 1,
            TokenKind::CloseBracket => {
                attribute = attribute.saturating_sub(1);
                if let Some((parts, false)) = paste.take()
                    && last[2] == ">"
                {
                    waiting = Some(Mention::Pasted(parts));
                }
            }
            TokenKind::Lt if last[2] == "[" => paste = Some((Vec::new(), is_named(last[1]))),
            TokenKind::Ident | TokenKind::RawIdent => {
                if let Some((parts, _)) = &mut paste
                    && !matches!(last[2], "$" | ":")
                {
                    parts.push(bare(word));
                }
                if !is_named(last[2]) {
                    waiting = Some(Mention::Word(bare(word)));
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
                    found(Mention::Text(bare(path.rsplit("::").next().unwrap_or(path).trim())));
                }
            }
            _ => {}
        }
        last = [last[1], last[2], word];
    }
    if let Some(mention) = waiting {
        found(mention);
    }
}

/// `name` without what `paste!`'s modifiers change: `Handle:snake` is `handle`.
fn plain(name: &str) -> String {
    name.chars().filter(|c| *c != '_').flat_map(char::to_lowercase).collect()
}

/// May `parts` and what a macro puts between them be `name`?
fn may_be_pasted(parts: &[String], name: &str) -> bool {
    let name = plain(name);
    parts.iter().all(|part| name.contains(part.as_str()))
}

/// What a file names other than by a word of its own.
#[derive(Default)]
pub(super) struct Indirect {
    texts: HashSet<String>,
    pasted: HashSet<Vec<String>>,
}

impl Indirect {
    pub(super) fn of(text: &str) -> Indirect {
        let mut out = Indirect::default();
        mentions(text, &mut |mention| match mention {
            Mention::Word(_) => {}
            Mention::Text(name) => drop(out.texts.insert(name.to_string())),
            Mention::Pasted(parts) => drop(out.pasted.insert(parts.into_iter().map(plain).collect())),
        });
        out
    }

    pub(super) fn has(&self, name: &str) -> bool {
        self.texts.contains(name) || self.pasted.iter().any(|parts| may_be_pasted(parts, name))
    }
}

/// What a file says of the names that are looked for ([`scan`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Scan {
    /// Those that it may use as a value.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) named: Vec<String>,
    /// It has an `include!`, whose file may name anything.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) includes: bool,
}

/// How many names a text is searched for before it is lexed: with more it is lexed at once, or the work would grow with the
/// names times the size of the crate.
const MOST_SEARCHES: usize = 16;

/// Which names of `wanted` `text` may use as a value.
pub(crate) fn scan(text: &str, wanted: &BTreeSet<&str>) -> Scan {
    let mut named: BTreeSet<&str> = BTreeSet::new();
    if wanted.len() > MOST_SEARCHES || text.contains("[<") || wanted.iter().any(|name| text.contains(name)) {
        let mut pasted = HashSet::new();
        mentions(text, &mut |mention| match mention {
            Mention::Word(name) | Mention::Text(name) => named.extend(wanted.get(name)),
            Mention::Pasted(parts) => drop(pasted.insert(parts.into_iter().map(plain).collect::<Vec<_>>())),
        });
        for parts in pasted {
            named.extend(wanted.iter().filter(|name| may_be_pasted(&parts, name)));
        }
    }
    Scan { named: named.into_iter().map(String::from).collect(), includes: text.contains("include!") }
}

#[cfg(test)]
mod tests {
    use super::{Indirect, scan};
    use std::collections::BTreeSet;

    fn named(text: &str) -> Vec<String> {
        scan(text, &BTreeSet::from(["f", "make_it", "r_e"])).named
    }

    #[test]
    fn a_word_is_a_mention_unless_it_is_called_or_declared() {
        for text in ["g(f)", "let x = f;", "use a::f;", "f::<u8>()", "m!(f)", "r#f", "a::f"] {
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
        let names: Vec<String> = (0..40).map(|i| format!("f{i}")).collect();
        let wanted = names.iter().map(String::as_str).collect();
        assert_eq!(scan("g(f7); f8();", &wanted).named, ["f7"]);
        assert!(scan("include!(\"x\");", &wanted).includes);
    }
}
