//! What the macros of a file do that its words alone don't say, by its tokens: which names the body of a `macro_rules!` uses, which
//! files it may load, and what a call gives to be taken apart (`m!(f ())`, `m!(include)`) or put together (`m!(load_ a)`).
//! [`crate::macros`] is what these say of a whole crate.

use super::super::bare;
use super::unused_async::PLAIN;
use crate::outline::after_lines;
use ra_ap_rustc_lexer::{FrontmatterAllowed, TokenKind, tokenize};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// A token that is neither space nor a comment.
#[derive(Clone, Copy)]
pub(crate) struct Token<'a> {
    pub(super) kind: TokenKind,
    pub(super) text: &'a str,
    /// Where it starts.
    pub(super) at: usize,
}

pub(crate) fn tokens(text: &str) -> Vec<Token<'_>> {
    let mut at = 0usize;
    let all = tokenize(text, FrontmatterAllowed::No).map(|token| {
        let start = at;
        at = at.saturating_add(token.len as usize);
        Token { kind: token.kind, text: text.get(start..at).unwrap_or_default(), at: start }
    });
    all.filter(|t| !matches!(t.kind, TokenKind::Whitespace | TokenKind::LineComment { .. } | TokenKind::BlockComment { .. })).collect()
}

/// Which files a macro may load where it is called.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(crate) enum Loads {
    #[default]
    Nothing,
    /// By a `mod name;`: one beside those of the crate.
    Beside,
    /// By an `include!` or a `#[path]`.
    Anywhere,
}

/// A macro, by what is written in it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Rule {
    pub(crate) name: String,
    /// The names, of those looked for, that it uses as a value.
    pub(crate) named: BTreeSet<String>,
    /// The macros that it calls.
    pub(crate) calls: BTreeSet<String>,
    pub(crate) loads: Loads,
    /// It may take the name of a call (`f ()`) and use it as a value.
    pub(crate) apart: bool,
    /// The macros that it gives something of its own call to (`n!($($t)*)`).
    pub(crate) gives: BTreeSet<String>,
    /// It calls a macro whose name its own call gives (`$i!(..)`).
    pub(crate) calls_given: bool,
    /// It writes a `break` or a `continue`, or what the compiler makes one of: a `for`, a `while` or an `.await`.
    pub(crate) jumps: bool,
    /// A proc macro: its call may be an attribute or a derive.
    pub(crate) is_proc: bool,
}

/// What a file's macros say.
#[derive(Default)]
pub(super) struct Macros {
    pub(super) rules: Vec<Rule>,
    /// The macros that are called with a call of a name among their tokens, and the name.
    pub(super) given: Vec<(String, String)>,
    /// The macros that are called with the word `include`.
    pub(super) given_include: Vec<String>,
    /// The names that words beside each other in a call make: `load_a` of `cat!(load_ a)`.
    pub(super) glued: Vec<String>,
}

/// The words that a `!` and a bracket may follow without a macro's call: `if !(a)`.
const NO_MACRO: &[&str] = &["as", "break", "else", "if", "in", "match", "return", "while", "yield"];

/// How many brackets that hold each other are looked at for a macro's call or its rules. A text may nest as deep as it is long.
const MOST_AROUND: usize = 8;

fn is_ident(token: &Token<'_>) -> bool {
    matches!(token.kind, TokenKind::Ident | TokenKind::RawIdent)
}

fn opens(token: &Token<'_>) -> bool {
    matches!(token.kind, TokenKind::OpenParen | TokenKind::OpenBrace | TokenKind::OpenBracket)
}

fn closes(token: &Token<'_>) -> bool {
    matches!(token.kind, TokenKind::CloseParen | TokenKind::CloseBrace | TokenKind::CloseBracket)
}

/// The tokens around the one at `at`: the text of the one `n` after it, or before it.
#[derive(Clone, Copy)]
struct Around<'t, 'a> {
    tokens: &'t [Token<'a>],
    at: usize,
}

impl<'a> Around<'_, 'a> {
    fn next(self, n: usize) -> &'a str {
        self.tokens.get(self.at + n).map_or("", |t| t.text)
    }

    fn before(self, n: usize) -> &'a str {
        self.at.checked_sub(n).map_or("", |i| self.tokens[i].text)
    }

    /// The word here is neither a method's or a field's name, a function's own, nor a variable of a macro.
    fn is_free(self) -> bool {
        !matches!(self.before(1), "fn" | "$" | "#") && (self.before(1) != "." || self.before(2) == ".")
    }

    /// The word here is a field's name in a value (`S { f: 1 }`) or a module's or a type's in a path (`f::g`), and no `f::<T>`.
    fn is_field_or_path(self) -> bool {
        self.next(1) == ":" && if self.next(2) == ":" { self.next(3) != "<" } else { matches!(self.before(1), "{" | ",") }
    }

    /// The macro that the bracket here gives its tokens to; `$` when a call of the macro around it names that.
    fn called(self) -> Option<&'a str> {
        let named = self.at >= 2 && is_ident(&self.tokens[self.at - 2]) && !NO_MACRO.contains(&self.before(2));
        (self.before(1) == "!" && named).then(|| if self.before(3) == "$" { "$" } else { bare(self.before(2)) })
    }
}

/// How many tokens are in the brackets that `tokens` begins with, the first one included.
fn length(tokens: &[Token<'_>]) -> usize {
    let mut depth = 0usize;
    for (i, token) in tokens.iter().enumerate() {
        if opens(token) {
            depth += 1;
        } else if closes(token) {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return i + 1;
            }
        }
    }
    tokens.len()
}

/// Read a file's macros. `keep` says which names are looked for.
pub(super) fn read(tokens: &[Token<'_>], keep: &dyn Fn(&str) -> bool) -> Macros {
    let mut out = Macros::default();
    // For each open bracket, the macro that is called with it, if one is; and how many are rules.
    let mut open: Vec<Option<&str>> = Vec::new();
    let mut rules_end: Vec<usize> = Vec::new();
    for (at, token) in tokens.iter().enumerate() {
        let here = Around { tokens, at };
        rules_end.retain(|end| *end > at);
        if opens(token) {
            open.push(here.called().filter(|name| !PLAIN.contains(name)));
            if here.before(2) == "!" && here.before(3) == "macro_rules" && rules_end.len() < MOST_AROUND {
                let body = &tokens[at..at + length(&tokens[at..])];
                rules_end.push(at + body.len());
                let mut rule = Rule { name: bare(here.before(1)).to_string(), apart: takes_apart(body), ..Rule::default() };
                write(body, keep, &mut rule);
                if rule != (Rule { name: rule.name.clone(), ..Rule::default() }) {
                    out.rules.push(rule);
                }
            }
        } else if closes(token) {
            open.pop();
        } else if is_ident(token) {
            let word = bare(token.text);
            let called = here.next(1) == "(" && here.is_free() && keep(word);
            let include = word == "include" && here.next(1) != "!";
            if called || include {
                for to in open.iter().rev().take(MOST_AROUND).flatten().filter(|to| **to != "$") {
                    if called {
                        out.given.push(((*to).to_string(), word.to_string()));
                    } else {
                        out.given_include.push((*to).to_string());
                    }
                }
            }
            if open.last().is_some_and(Option::is_some) {
                glue(here, keep, &mut out.glued);
            }
        }
    }
    out.given.sort_unstable();
    out.given.dedup();
    out.given_include.sort_unstable();
    out.given_include.dedup();
    out
}

/// How many words a name is put together of.
const MOST_PARTS: usize = 3;

/// The names that the word here makes with those after it. Where two meet there is a `_`, as other words beside each other are too
/// common; after one there may be a `,`.
fn glue(here: Around<'_, '_>, keep: &dyn Fn(&str) -> bool, out: &mut Vec<String>) {
    let mut name = String::new();
    let mut at = here.at;
    for part in 0..MOST_PARTS {
        let Some(token) = here.tokens.get(at) else { return };
        let is_word = token.text != "_" && token.text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
        if !is_word || (part > 0 && !name.ends_with('_') && !token.text.starts_with('_')) {
            return;
        }
        name.push_str(token.text);
        if part > 0 && keep(&name) {
            out.push(name.clone());
        }
        // `|a, _b|` is common, and no name.
        at += if name.ends_with('_') && here.tokens.get(at + 1).is_some_and(|t| t.text == ",") { 2 } else { 1 };
    }
}

/// Can `text` have words that [`glue`] makes a name of? A scan that may say yes for nothing.
pub(super) fn may_glue(text: &str) -> bool {
    let bytes = text.as_bytes();
    let is_word = |b: Option<&u8>| b.is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_');
    text.match_indices('_').any(|(at, _)| {
        let before = at.checked_sub(1).and_then(|i| bytes.get(i));
        if is_word(before) {
            let rest = &text[at + 1..];
            let next = rest.trim_start_matches([' ', '\n', '\t', '\r', ',']);
            return next.len() < rest.len() && is_word(next.as_bytes().first());
        }
        let above = text[..at].trim_end();
        let word = above.rsplit(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).next().unwrap_or_default();
        above.len() < at
            && !matches!(
                word,
                "" | "as" | "const" | "enum" | "fn" | "for" | "in" | "let" | "mod" | "mut" | "ref" | "static" | "struct" | "type" | "use"
            )
    })
}

/// Can `text` give the word `include` to a macro? A scan that may say yes for nothing.
pub(super) fn may_give_include(text: &str) -> bool {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    text.match_indices("include").any(|(at, word)| {
        let after = &text[at + word.len()..];
        !after.starts_with(is_word) && !text[..at].ends_with(is_word) && after_lines(after).starts_with([')', ']', '}', ',', ';', '(', '"'])
    })
}

/// Put in `rule` what the tokens of its body write.
fn write(body: &[Token<'_>], keep: &dyn Fn(&str) -> bool, rule: &mut Rule) {
    // Whether an attribute's key is given (`#[$k = ..]`), and whether there is a `mod` for it.
    let (mut key, mut module) = (false, false);
    for (at, token) in body.iter().enumerate().filter(|(_, t)| is_ident(t)) {
        let here = Around { tokens: body, at };
        let word = bare(token.text);
        rule.jumps |= match token.text {
            "break" | "continue" | "while" => true,
            "await" => here.before(1) == ".",
            // Not the one of `impl A for B` or `for<'a> fn(&'a u8)`: only a loop's has an `in` after it and before the next `for`.
            "for" => body[at + 1..].iter().find(|t| matches!(t.text, "for" | "in")).is_some_and(|t| t.text == "in"),
            _ => false,
        };
        let is_call = here.next(1) == "!" && body.get(at + 2).is_some_and(opens);
        if is_call && here.before(1) == "$" {
            rule.calls_given = true;
        } else if is_call && word == "include" {
            rule.loads = Loads::Anywhere;
        } else if is_call && !PLAIN.contains(&word) {
            rule.calls.insert(word.to_string());
            if body[at + 2..at + 2 + length(&body[at + 2..])].iter().any(|t| t.text == "$") {
                rule.gives.insert(word.to_string());
            }
        }
        if here.next(1) != "(" && here.is_free() && !here.is_field_or_path() && keep(word) {
            rule.named.insert(word.to_string());
        }
        if here.next(1) == "=" && word == "path" && matches!(here.before(1), "[" | ",") {
            rule.loads = Loads::Anywhere;
        }
        key |= here.next(1) == "=" && here.before(1) == "$" && here.before(2) == "[";
        if word == "mod" {
            // `mod name;`, `mod $name;`, a proc macro's `mod #name;`, and the `;` may be given too.
            let given = usize::from(matches!(here.next(1), "$" | "#"));
            module |= true;
            if !matches!(here.next(2 + given), "{" | "") {
                rule.loads = rule.loads.max(Loads::Beside);
            }
        }
    }
    if key && module {
        rule.loads = Loads::Anywhere;
    }
}

/// May the rules in `body` take the name of a call for itself: is there a `$n:ident` before a `(` or before something that takes the
/// arguments, and a `$n` that is neither called nor a function's name?
fn takes_apart(body: &[Token<'_>]) -> bool {
    let vars = body.iter().enumerate().filter(|(_, t)| t.text == "$").map(|(at, _)| Around { tokens: body, at });
    let mut taken = BTreeSet::new();
    let mut used = Vec::new();
    // What follows the repetition that ends `n` tokens after `var`: `$($p:ident)::+ (`.
    let after = |var: Around<'_, '_>, n: usize| {
        let end = (n + 1..=n + 3).find(|n| matches!(var.next(*n), "*" | "+")).filter(|_| var.next(n) == ")");
        end.is_some_and(|end| var.next(end + 1) == "(")
    };
    for var in vars {
        if var.next(2) == ":" {
            if matches!(var.next(3), "ident" | "tt") && (matches!(var.next(4), "(" | "$") || after(var, 4)) {
                taken.insert(var.next(1));
            }
        } else if !matches!(var.next(2), "(" | "$" | "!") && !after(var, 2) && !matches!(var.before(1), "fn" | ".") {
            used.push(var.next(1));
        }
    }
    used.iter().any(|name| taken.contains(name))
}

/// All that the macros of a file say, of every name, for a change to compare: its rules, the proc macros and what those write.
pub(crate) fn all_said(text: &str) -> (Vec<Rule>, (Vec<String>, Rule)) {
    let rules = if text.contains("macro_rules") { read(&tokens(text), &|_| true).rules } else { Vec::new() };
    (rules, of_proc_macros(text, &|_| true))
}

/// How many tokens may be between `#[proc_macro]` and its `fn`.
const MOST_BETWEEN: usize = 256;

/// What a file of a proc macro's crate says: the macros that it exports, and in a rule without a name what the code that it writes
/// does. That code is in the tokens of a macro (`quote!`) or in a string that is parsed.
pub(crate) fn of_proc_macros(text: &str, keep: &dyn Fn(&str) -> bool) -> (Vec<String>, Rule) {
    let tokens = tokens(text);
    let (mut names, mut rule) = (Vec::new(), Rule { is_proc: true, ..Rule::default() });
    let mut read_to = 0;
    for (at, token) in tokens.iter().enumerate() {
        let here = Around { tokens: &tokens, at };
        if is_ident(token) && here.before(1) == "[" && token.text.starts_with("proc_macro") {
            // `#[proc_macro_derive(Name, ..)]`, else the name of the function.
            if token.text == "proc_macro_derive" {
                names.push(bare(here.next(2)).to_string());
            } else {
                let function = tokens[at..].windows(2).take(MOST_BETWEEN).find(|w| w[0].text == "fn");
                names.extend(function.map(|w| bare(w[1].text).to_string()));
            }
        }
        if at >= read_to && opens(token) && here.called().is_some_and(|name| !PLAIN.contains(&name)) {
            let body = &tokens[at..at + length(&tokens[at..])];
            write(body, keep, &mut rule);
            read_to = at + body.len();
        }
        if matches!(token.kind, TokenKind::Literal { .. })
            && let Some((_, inside)) = token.text.split_once('"')
        {
            let inside = inside.trim_end_matches('#');
            // A message has words like `for` and `continue` too, so those of a string say nothing of a jump.
            let jumps = rule.jumps;
            write(&self::tokens(inside.strip_suffix('"').unwrap_or(inside)), keep, &mut rule);
            rule.jumps = jumps;
        }
    }
    (names, rule)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn macros(text: &str) -> Macros {
        read(&tokens(text), &|name| matches!(name, "f" | "load_a" | "a_b_c"))
    }

    fn rule(text: &str) -> Rule {
        macros(&format!("macro_rules! m {{ {text} }}")).rules.pop().unwrap_or_default()
    }

    #[test]
    fn a_body_says_what_it_names_and_loads() {
        let named = |text| !rule(text).named.is_empty();
        assert!(named("() => { let _ = f; }") && named("() => { g($crate::f) }") && named("() => { 0..f }"));
        assert!(named("() => { f::<u8> }") && !named("() => { S { a: 1, f: 1 } }") && !named("() => { $crate::f::g() }"));
        assert!(!named("() => { f() }") && !named("($f:ident) => { $f }") && !named("() => { x.f; fn f() {} }"));
        let loads = |text| rule(text).loads;
        for text in ["() => { mod a; }", "($n:ident) => { pub mod $n; }", "($n:ident $s:tt) => { mod $n $s }"] {
            assert_eq!(loads(text), Loads::Beside, "{text}");
        }
        for text in [
            "() => { include!(\"a\") }",
            "() => { std::include ! { \"a\" } }",
            "($p:literal) => { #[path = $p] mod a; }",
            "($k:ident) => { #[$k = \"a\"] mod a; }",
            "() => { #[cfg_attr(unix, path = \"a\")] mod a; }",
        ] {
            assert_eq!(loads(text), Loads::Anywhere, "{text}");
        }
        for text in ["() => { mod a {} }", "() => { #[$k = \"a\"] fn a() {} }", "() => { let path = 1; include_str!(\"a\") }"] {
            assert_eq!(loads(text), Loads::Nothing, "{text}");
        }
        assert_eq!(rule("() => { n!(); println!(); std::o![] }").calls, ["n", "o"].map(String::from).into());
        assert_eq!(rule("($($t:tt)*) => { n!($($t)*); o!(1); println!($($t)*) }").gives, ["n"].map(String::from).into());
        assert!(rule("($i:ident) => { $i!() }").calls_given && !rule("($i:ident) => { $i != (1) }").calls_given);
    }

    #[test]
    fn a_macro_takes_a_call_apart_when_it_uses_the_name_alone() {
        for text in [
            "($n:ident ()) => { g($n) }",
            "($n:ident ($($a:expr),*)) => { $n; }",
            "($n:ident $a:tt) => { $n }",
            "($n:tt $($a:tt)*) => { [$n] }",
            "($($p:ident)::+ ()) => { let _ = $($p)::+; }",
        ] {
            assert!(rule(text).apart, "{text}");
        }
        for text in [
            "($n:ident ()) => { $n() }",
            "($n:ident $a:tt) => { $n $a }",
            "($n:ident ()) => { fn $n() {} }",
            "($n:expr) => { g($n) }",
            "($($t:tt)*) => { $($t)* }",
            "($n:ident) => { g($n) }",
            "($($p:ident)::+ ()) => { $($p)::+() }",
            "($($n:ident),* $(,)?) => { g($($n),*) }",
        ] {
            assert!(!rule(text).apart, "{text}");
        }
    }

    #[test]
    fn a_call_says_what_it_gives() {
        let given = |text| macros(text).given.into_iter().map(|(to, name)| format!("{to} {name}")).collect::<Vec<_>>();
        assert_eq!(given("m!(f ())"), ["m f"]);
        assert_eq!(given("m! { a, n![f(1)] }"), ["m f", "n f"]);
        for text in ["m!(f)", "f()", "m!(x.f())", "println!(\"{}\", f())", "if !(f()) {}", "m!(); f()"] {
            assert_eq!(given(text), [""; 0], "{text}");
        }
        assert_eq!(macros("m!(include); n!(include!(\"a\"));").given_include, ["m"]);
        assert!(may_give_include("m!(include)") && may_give_include("m!(include // c\n, a)"));
        assert!(!may_give_include("include!(\"a\")") && !may_give_include("// include it\ninclude_str!(a) xinclude)"));
    }

    #[test]
    fn words_beside_each_other_make_a_name() {
        for (text, name) in
            [("m!(load_ a)", "load_a"), ("m!(load _a)", "load_a"), ("m!(x, a_, b_ c)", "a_b_c"), ("m!(b::load_, a)", "load_a")]
        {
            assert_eq!(macros(text).glued, [name], "{text}");
            assert!(may_glue(text), "{text}");
        }
        for text in ["m!(load a)", "m!(load, _a)", "m!(load_; a)", "g(load_, a)", "vec![load_, a]", "m!(load_, [a])"] {
            assert_eq!(macros(text).glued, [""; 0], "{text}");
        }
        for text in ["let _a = b_c;", "|_| x", "fn f(_a: u8, _b: u8) {}", "a_b(c)", "for _x in y {}", "(a, _b)"] {
            assert!(!may_glue(text), "{text}");
        }
    }

    #[test]
    fn a_proc_macro_s_code_is_in_quotes_and_strings() {
        let of = |body: &str| {
            let text = format!(
                "#[proc_macro_derive(Load, attributes(a))]\npub fn d(_: T) -> T {{ {body} }}\n#[proc_macro] pub fn m(i: T) -> T {{ i }}"
            );
            let (names, rule) = of_proc_macros(&text, &|name| name == "f");
            assert_eq!(names, ["Load", "m"]);
            (rule.loads, rule.named.len())
        };
        assert_eq!(of("\"mod rt;\".parse()"), (Loads::Beside, 0));
        assert_eq!(of("quote! { mod #name; g(f); }"), (Loads::Beside, 1));
        assert_eq!(of("quote! { #[path = #p] mod a; #f }"), (Loads::Anywhere, 0));
        assert_eq!(of("r#\"include!(\"a\")\"#.parse()"), (Loads::Anywhere, 0));
        assert_eq!(of("let f = 1; g(f); format!(\"{}\", f)"), (Loads::Nothing, 0));
    }

    /// Work grows with the text: each rule of a nest is read, and not each time that one around it is.
    #[test]
    fn a_deep_nest_of_rules_is_read_in_its_length() {
        let n = 3_000;
        let text = format!("{}{}", "macro_rules! m { () => { m!(f(".repeat(n), "))}}".repeat(n));
        assert!(macros(&text).rules.len() <= MOST_AROUND);
    }
}
