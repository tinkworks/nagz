//! `similar_names` and `many_single_char_names`.
//!
//! Ported from `non_expressive_names.rs` of clippy's source, which looks at the bindings of each function with a body: its
//! parameters, each `let` and each `match` arm, in the order they come. Not those of a closure, an `if let`, a `while let`
//! or a `for`, whose patterns it doesn't visit, and not those in the items a function holds. The level is the function's: an
//! attribute on the scope or the name doesn't set it.

use super::{Place, Sink, bare};
use crate::source::own_attrs;
use crate::work::counted;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, HasName};
use ra_ap_syntax::{SyntaxKind, SyntaxNode, TextSize};
use std::cmp::Ordering;

/// The kinds of node that [`check`] is for.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    matches!(kind, SyntaxKind::FN)
}

/// Run the lints of this file on `node`.
pub(super) fn check(node: &SyntaxNode, config: &Config, _outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    if node.kind() != SyntaxKind::FN {
        return;
    }
    let Some(function) = ast::Fn::cast(node.clone()) else { return };
    let Some(body) = function.body() else { return };
    // clippy has no look at what a trait declares: only at its impls' items and at the items it holds.
    if node.parent().and_then(|list| list.parent()).is_some_and(|t| t.kind() == SyntaxKind::TRAIT) {
        return;
    }
    let mut visitor = Visitor { threshold: config.names.single_char_threshold, ..Visitor::default() };
    visitor.scopes.push(Vec::new());
    if let Some(params) = function.param_list() {
        if params.self_param().is_some() {
            visitor.ident("self", None);
        }
        for pat in params.params().filter_map(|p| p.pat()) {
            visitor.pat(&pat);
        }
    }
    // The body's own statements are in the function's scope: it is no block of its own.
    visitor.walk(body.syntax());
    visitor.many_single_char_names();
    if visitor.found.is_empty() || under_a_cfg_that_a_target_decides(node, config) {
        return;
    }
    for (lint, at, message) in visitor.found {
        sink(lint, node, at, message.into());
    }
}

/// Is `node`, or what holds it (a file's `#![cfg]` too), under a `cfg` that the target decides, and that isn't known to be on
/// for the one that clippy builds for here? The code may be one that clippy doesn't see: the lints of this family are
/// silent there, and the item lints of [`super::item_lints`] with them.
pub(super) fn under_a_cfg_that_a_target_decides(node: &SyntaxNode, config: &Config) -> bool {
    node.ancestors().any(|n| {
        let mut predicates = own_attrs(&n).filter_map(|a| crate::source::predicate(&a).map(str::to_string));
        predicates.any(|cfg| crate::cfg::a_target_decides(&cfg, &config.features) && !config.surely_built(std::iter::once(&cfg)))
    })
}

/// A name that has been seen, and what it may be similar to.
struct Name {
    text: String,
    len: usize,
    exemptions: &'static [&'static str],
}

#[derive(Default)]
struct Visitor {
    threshold: u64,
    names: Vec<Name>,
    /// The single-character bindings of each scope, from the function's outward.
    scopes: Vec<Vec<(String, TextSize)>>,
    found: Vec<(Lint, TextSize, String)>,
}

/// Names that are allowed to be similar, by what they start or end with: no name is in two lists.
const ALLOWED_TO_BE_SIMILAR: &[&[&str]] = &[
    &["parsed", "parser"],
    &["lhs", "rhs"],
    &["tx", "rx"],
    &["set", "get"],
    &["args", "arms"],
    &["qpath", "path"],
    &["lit", "lint"],
    &["wparam", "lparam"],
    &["iter", "item"],
];

/// Characters that look alike.
const SIMILAR_CHARS: &[(char, char)] = &[('l', 'i'), ('l', '1'), ('i', '1'), ('u', 'v')];

fn chars_are_similar(a: char, b: char) -> bool {
    a == b || SIMILAR_CHARS.contains(&(a, b)) || SIMILAR_CHARS.contains(&(b, a))
}

fn allowed_to_be_similar(name: &str, list: &[&str]) -> bool {
    list.iter().any(|&n| name.starts_with(n) || name.ends_with(n))
}

fn exemptions(name: &str) -> &'static [&'static str] {
    ALLOWED_TO_BE_SIMILAR.iter().find(|&&list| allowed_to_be_similar(name, list)).copied().unwrap_or(&[])
}

impl Visitor {
    /// What clippy walks into: every node but the items, the patterns and the types, which it doesn't visit here, a macro's
    /// tokens and what a `cfg` may leave out.
    fn visit(&mut self, node: &SyntaxNode) {
        let kind = node.kind();
        if ast::Item::can_cast(kind) || ast::Pat::can_cast(kind) || ast::Type::can_cast(kind) {
            return;
        }
        match kind {
            SyntaxKind::ATTR | SyntaxKind::MATCH_GUARD | SyntaxKind::PARAM_LIST | SyntaxKind::RET_TYPE | SyntaxKind::MACRO_EXPR => {}
            _ if own_attrs(node).any(|a| a.starts_with("cfg(")) => {}
            SyntaxKind::BLOCK_EXPR => self.block(node),
            SyntaxKind::LET_STMT => self.local(node),
            SyntaxKind::MATCH_ARM => self.arm(node),
            _ => self.walk(node),
        }
    }

    fn walk(&mut self, node: &SyntaxNode) {
        for child in counted(node.children()) {
            self.visit(&child);
        }
    }

    /// Run `f`, and forget the names and the scopes it adds.
    fn apply(&mut self, f: impl FnOnce(&mut Self)) {
        let (names, scopes) = (self.names.len(), self.scopes.len());
        f(self);
        self.names.truncate(names);
        self.scopes.truncate(scopes);
    }

    fn block(&mut self, node: &SyntaxNode) {
        self.scopes.push(Vec::new());
        self.apply(|this| this.walk(node));
        self.many_single_char_names();
        self.scopes.pop();
    }

    /// A `let`: what it is set to and what it does otherwise first, as its names aren't there yet.
    fn local(&mut self, node: &SyntaxNode) {
        let Some(stmt) = ast::LetStmt::cast(node.clone()) else { return };
        if let Some(init) = stmt.initializer() {
            self.apply(|this| this.visit(init.syntax()));
        }
        if let Some(block) = stmt.let_else().and_then(|e| e.block_expr()) {
            // Its statements are walked, with no scope of their own.
            self.apply(|this| this.walk(block.syntax()));
        }
        if let Some(pat) = stmt.pat() {
            self.pat(&pat);
        }
    }

    /// An arm: its pattern and its body, but not its guard.
    fn arm(&mut self, node: &SyntaxNode) {
        let Some(arm) = ast::MatchArm::cast(node.clone()) else { return };
        self.scopes.push(Vec::new());
        self.apply(|this| {
            if let Some(pat) = arm.pat() {
                this.pat(&pat);
            }
            if let Some(body) = arm.expr() {
                this.apply(|this| this.visit(body.syntax()));
            }
        });
        self.many_single_char_names();
        self.scopes.pop();
    }

    fn pat(&mut self, pat: &ast::Pat) {
        match pat {
            // What is bound after an `@` isn't looked at.
            ast::Pat::IdentPat(p) => {
                if let Some(name) = p.name() {
                    self.ident(bare(name.text()), Some(name.syntax().text_range().start()));
                }
            }
            // `S { x }` has its name from the struct.
            ast::Pat::RecordPat(p) => {
                let fields = p.record_pat_field_list().into_iter().flat_map(|l| l.fields());
                for pat in fields.filter(|f| f.colon_token().is_some()).filter_map(|f| f.pat()) {
                    self.pat(&pat);
                }
            }
            // Each of them binds the same.
            ast::Pat::OrPat(p) => {
                if let Some(first) = p.pats().next() {
                    self.pat(&first);
                }
            }
            ast::Pat::MacroPat(_) => {}
            _ => {
                for inner in counted(pat.syntax().children()).filter_map(ast::Pat::cast) {
                    self.pat(&inner);
                }
            }
        }
    }

    fn many_single_char_names(&mut self) {
        if self.scopes.last().is_none_or(Vec::is_empty) {
            return;
        }
        let count = self.scopes.iter().map(Vec::len).sum::<usize>();
        if u64::try_from(count).is_ok_and(|c| c > self.threshold)
            && let Some(first) = self.scopes.iter().flatten().map(|(_, at)| *at).min()
        {
            self.found.push((Lint::ManySingleCharNames, first, format!("{count} bindings with single-character names in scope")));
        }
    }

    fn short_ident(&mut self, name: &str, at: Option<TextSize>) {
        // Shadowing isn't another name.
        if self.scopes.iter().flatten().any(|(n, _)| n == name) {
            return;
        }
        if let (Some(scope), Some(at)) = (self.scopes.last_mut(), at) {
            scope.push((name.to_string(), at));
        }
    }

    /// A binding `name`, and where it is (not for `self`, which is no place that a finding would point to).
    fn ident(&mut self, name: &str, at: Option<TextSize>) {
        if name.chars().any(char::is_uppercase) || name.is_empty() {
            return;
        }
        // `just_underscores_and_digits` says what this is.
        if name.chars().all(|c| c.is_ascii_digit() || c == '_') {
            return;
        }
        // Typically unused, or an ignored part of what is taken apart.
        if name.starts_with('_') {
            return;
        }
        let count = name.chars().count();
        if count < 3 {
            if count == 1 {
                self.short_ident(name, at);
            }
            return;
        }
        for existing in counted(self.names.iter()) {
            if allowed_to_be_similar(name, existing.exemptions) {
                continue;
            }
            // The first character being different is usually enough, as long as they aren't too alike.
            let (Some(first), Some(existing_first)) = (name.chars().next(), existing.text.chars().next()) else { continue };
            if !chars_are_similar(first, existing_first) {
                continue;
            }
            if count == 3 && existing.len == 3 {
                continue;
            }
            let dissimilar = match existing.len.cmp(&count) {
                Ordering::Greater => existing.len - count != 1 || levenstein_not_1(name, &existing.text),
                Ordering::Less => count - existing.len != 1 || levenstein_not_1(&existing.text, name),
                Ordering::Equal => equal_length_strs_not_similar(name, &existing.text),
            };
            if dissimilar {
                continue;
            }
            if let Some(at) = at {
                self.found.push((Lint::SimilarNames, at, "binding's name is too similar to existing binding".to_string()));
            }
            return;
        }
        self.names.push(Name { text: name.to_string(), len: count, exemptions: exemptions(name) });
    }
}

fn equal_length_strs_not_similar(name: &str, existing: &str) -> bool {
    let mut name_chars = name.chars();
    let mut existing_chars = existing.chars();
    let (Some(first_i), Some(first_e)) = (name_chars.next(), existing_chars.next()) else { return true };
    let eq_or_numeric = |(a, b): (char, char)| a == b || a.is_numeric() && b.is_numeric();

    if eq_or_numeric((first_i, first_e)) {
        let (Some(last_i), Some(last_e)) = (name_chars.next_back(), existing_chars.next_back()) else { return true };
        if eq_or_numeric((last_i, last_e)) {
            if name_chars.zip(existing_chars).filter(|&ie| !eq_or_numeric(ie)).count() != 1 {
                return true;
            }
        } else {
            let (Some(second_last_i), Some(second_last_e)) = (name_chars.next_back(), existing_chars.next_back()) else { return true };
            if !eq_or_numeric((second_last_i, second_last_e)) || second_last_i == '_' || !name_chars.zip(existing_chars).all(eq_or_numeric)
            {
                // Allowed: `foo_x` and `foo_y`; or too many differ: `foo_x` and `boo_y`, `foox` and `booy`.
                return true;
            }
        }
    } else {
        let (Some(second_i), Some(second_e)) = (name_chars.next(), existing_chars.next()) else { return true };
        if !eq_or_numeric((second_i, second_e)) || second_i == '_' || !name_chars.zip(existing_chars).all(eq_or_numeric) {
            // Allowed: `x_foo` and `y_foo`; or too many differ: `x_foo` and `y_boo`, `xfoo` and `yboo`.
            return true;
        }
    }
    false
}

/// Is `a` (which is the shorter) not `b` with one character put in? `a` has fewer characters than `b`.
fn levenstein_not_1(a_name: &str, b_name: &str) -> bool {
    let mut a_chars = a_name.chars();
    let mut b_chars = b_name.chars();
    while let (Some(a), Some(b)) = (a_chars.next(), b_chars.next()) {
        if a == b {
            continue;
        }
        if let Some(b2) = b_chars.next() {
            // Whether it is just one character put in.
            return a != b2 || a_chars.ne(b_chars);
        }
        return true;
    }
    true
}

/// What these lints get wrong, which [`Lint::gap`] says.
pub(crate) fn gap(_lint: Lint) -> &'static str {
    "a binding that a macro brings: in a macro call's arguments (`matches!`, `vec![..]`, a macro of the code's own) or in what a \
     `macro_rules!` expands to; a statement or an arm under its own `cfg` is left out, and so is a function under a `cfg` that a \
     target decides (`target_*`, `unix`, `windows`) and that isn't known to be on here"
}

/// The `clippy.toml` options of these lints.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Options {
    /// `single-char-binding-names-threshold`: how many single-character bindings may be in scope.
    single_char_threshold: u64,
}

impl Default for Options {
    fn default() -> Self {
        Options { single_char_threshold: 4 }
    }
}

impl Options {
    /// Read the options of this file from a parsed `clippy.toml`, with an error naming a key of the wrong type.
    pub(crate) fn apply(&mut self, doc: &toml::Table) -> Result<(), String> {
        let key = "single-char-binding-names-threshold";
        if let Some(value) = doc.get(key) {
            self.single_char_threshold =
                value.as_integer().and_then(|i| u64::try_from(i).ok()).ok_or_else(|| format!("clippy.toml: {key} is not a count"))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{found, places};
    use crate::{Config, Level, Lint, lint_source};

    fn many(text: &str) -> Vec<(u32, u32)> {
        places(Lint::ManySingleCharNames, text)
    }

    fn similar(text: &str) -> Vec<(u32, u32)> {
        places(Lint::SimilarNames, text)
    }

    #[test]
    fn more_than_the_threshold_bindings_of_one_character_are_many() {
        assert_eq!(many("fn f(a: u8, b: u8, c: u8) {\n    let d = 1;\n    let e = 2;\n}"), [(1, 6)]);
        assert_eq!(many("fn f(a: u8, b: u8, c: u8) {\n    let d = 1;\n}"), []);
        let message = found(Lint::ManySingleCharNames, "fn f(a: u8, b: u8, c: u8, d: u8, e: u8) {}");
        assert_eq!(message, [(1, 6, "5 bindings with single-character names in scope".to_string())]);
    }

    #[test]
    fn a_block_is_a_scope_that_adds_to_the_ones_around_it() {
        assert_eq!(many("fn f(a: u8, b: u8, c: u8) {\n    let d = 1;\n    {\n        let e = 2;\n    }\n}"), [(1, 6)]);
        // Each of two blocks has its own count.
        let two = "fn f(a: u8, b: u8, c: u8) {\n    let d = 1;\n    if d == 1 { let e = 2; }\n    if d == 2 { let g = 2; }\n}";
        assert_eq!(many(two), [(1, 6), (1, 6)]);
        // What is bound in an arm is its own scope.
        assert_eq!(many("fn f(a: u8, b: u8, c: u8, d: u8) { match a { e => {} _ => {} } }"), [(1, 6)]);
    }

    #[test]
    fn what_clippy_doesn_t_visit_isn_t_counted() {
        let tail = "fn f(a: u8, b: u8, c: u8, d: u8) {";
        assert_eq!(many(&format!("{tail} if let Some(e) = x {{}} }}")), []);
        assert_eq!(many(&format!("{tail} for e in 0..1 {{}} }}")), []);
        assert_eq!(many(&format!("{tail} let ff = |e: u8| e; }}")), []);
        assert_eq!(many(&format!("{tail} match a {{ _ if {{ let e = 1; e == 1 }} => {{}} _ => {{}} }} }}")), []);
        // The init isn't in the scope of the names of its `let`.
        assert_eq!(many("fn f(a: u8, b: u8, c: u8) { let d = |x: u8| { let e = 1; let g = 2; }; }"), [(1, 6)]);
        assert_eq!(many("fn f(a: u8, b: u8, c: u8) { let d = 1; fn g(e: u8, f: u8) {} }"), []);
        assert_eq!(many("trait T { fn f(a: u8, b: u8, c: u8, d: u8, e: u8) {} }"), []);
        // clippy asks of a `#[test]` function that is there: in a build for tests it isn't one with that attribute.
        assert_eq!(many("#[test]\nfn f(a: u8, b: u8, c: u8, d: u8, e: u8) {}"), [(2, 6)]);
        assert_eq!(many("#[tokio::test]\nfn f(a: u8, b: u8, c: u8, d: u8, e: u8) {}"), [(2, 6)]);
        assert_eq!(many("impl T { fn f(a: u8, b: u8, c: u8, d: u8, e: u8) {} }"), [(1, 15)]);
        assert_eq!(many("fn f(a: u8, b: u8, c: u8, d: u8, e: u8);"), []);
    }

    #[test]
    fn a_name_of_a_shorthand_field_or_after_an_at_isn_t_a_binding_here() {
        assert_eq!(many("fn f(S { a, b }: S, c: u8, d: u8, e: u8) {}"), []);
        assert_eq!(many("fn f(S { x: a, y: b }: S, c: u8, d: u8, e: u8) {}"), [(1, 13)]);
        assert_eq!(many("fn f(a: u8, b: u8, c: u8, d @ e: u8) {}"), []);
        assert_eq!(many("fn f(a: u8, b: u8, c: u8, (d, E): (u8, u8)) {}"), []);
        assert_eq!(many("fn f(a: u8, b: u8, c: u8, (d, _e, e): (u8, u8, u8)) {}"), [(1, 6)]);
    }

    #[test]
    fn a_name_that_is_seen_again_isn_t_counted_again() {
        assert_eq!(many("fn f(a: u8, b: u8, c: u8, d: u8) { let a = 1; let b = 2; }"), []);
        assert_eq!(many("fn f(a: u8, b: u8, c: u8, d: u8) { let (e, f) = (1, 2); }"), [(1, 6)]);
    }

    #[test]
    fn the_threshold_is_an_option() {
        let text = "fn f(a: u8, b: u8, c: u8) {}";
        let mut config = Config::default();
        for &other in Lint::ALL {
            config.set(other, Level::Allow);
        }
        config.set(Lint::ManySingleCharNames, Level::Warn);
        assert_eq!(lint_source(text, &config).len(), 0);
        config.apply_clippy_toml("single-char-binding-names-threshold = 2").expect("valid");
        assert_eq!(lint_source(text, &config).len(), 1);
        assert!(Config::default().apply_clippy_toml("single-char-binding-names-threshold = \"2\"").is_err());
    }

    #[test]
    fn the_level_is_the_function_s() {
        let lets = "let a = 1; let b = 1; let c = 1; let d = 1; let e = 1;";
        assert_eq!(many(&format!("#[allow(clippy::many_single_char_names)] fn f() {{ {lets} }}")), []);
        assert_eq!(many(&format!("fn f() {{ #[allow(clippy::many_single_char_names)] {{ {lets} }} }}")), [(1, 57)]);
        assert_eq!(many(&format!("fn f() {{ {lets} #[cfg(x)] let g = 1; }}")), [(1, 14)]);
    }

    #[test]
    fn names_that_differ_in_one_character_are_similar() {
        assert_eq!(similar("fn f() {\n let hello = 1;\n let hallo = 2;\n}"), [(3, 6)]);
        // A swap of two characters is two that differ.
        assert_eq!(similar("fn f() { let orange = 1; let ornage = 2; let apple = 1; let appel = 2; }"), []);
        // One more character in the middle, and not at either end.
        assert_eq!(similar("fn f() { let abcd = 1; let abd = 2; }"), [(1, 28)]);
        assert_eq!(similar("fn f() { let abc = 1; let abcd = 2; }"), []);
        assert_eq!(similar("fn f() { let abc = 1; let xabc = 2; }"), []);
        let message = found(Lint::SimilarNames, "fn f(checked_exp: u8, checked_eap: u8) {}");
        assert_eq!(message, [(1, 23, "binding's name is too similar to existing binding".to_string())]);
    }

    #[test]
    fn names_with_one_character_apart_in_a_place_that_is_usual_are_not() {
        // The parts that are allowed to be alike.
        assert_eq!(similar("fn f() { let parsed = 1; let parser = 2; let lhs = 1; let rhs = 2; let iter = 1; let item = 2; }"), []);
        assert_eq!(similar("fn f() { let foo_x = 1; let foo_y = 2; let xfoo = 1; let yfoo = 2; }"), []);
        // Two of three characters aren't looked at.
        assert_eq!(similar("fn f() { let abc = 1; let abd = 2; }"), []);
        // Digits are the same.
        assert_eq!(similar("fn f() { let a1b = 1; let a2b = 2; }"), []);
        assert_eq!(similar("fn f() { let ab1x = 1; let ab2x = 2; }"), []);
        // A name that starts with an `_` or is in capitals isn't looked at.
        assert_eq!(similar("fn f() { let _secon = 1; let second = 2; let Secons = 3; }"), []);
        // But `l` and `i` look the same.
        assert_eq!(similar("fn f() { let lemon = 1; let iemon = 2; }"), [(1, 29)]);
        assert_eq!(similar("fn f() { let lemon = 1; let remon = 2; }"), []);
    }

    #[test]
    fn what_is_in_a_scope_goes_with_it() {
        assert_eq!(similar("fn f() { { let first = 1; } let firsd = 2; }"), []);
        assert_eq!(similar("fn f() { let first = 1; { let firsd = 2; } }"), [(1, 31)]);
        // A parameter is first.
        assert_eq!(similar("fn f(first: u8) { let firsd = 2; }"), [(1, 23)]);
        // `self` is a name too.
        assert_eq!(similar("impl T { fn f(&self) { let sell = 1; } }"), [(1, 28)]);
    }

    #[test]
    fn a_target_s_cfg_counts_where_it_is_known_to_be_on() {
        let body = "fn f() { let first = 1; let firsd = 2; }";
        assert_eq!(similar(&format!("#[cfg(target_feature = \"neon\")]\n{body}")), []);
        assert_eq!(similar(&format!("#![cfg(target_os = \"none\")]\n{body}")), []);
        assert_eq!(similar(&format!("#[cfg(target_os = \"none\")] mod m {{ {body} }}")), []);
        assert_eq!(similar(&format!("#[cfg(any(unix, windows))]\n{body}")), [(2, 29)]);
        assert_eq!(similar(&format!("#[cfg(any(test, target_os = \"none\"))]\n{body}")), [(2, 29)]);
        // What no target decides is the engine's: a test build, or a feature.
        assert_eq!(similar(&format!("#[cfg(test)]\n{body}")), [(2, 29)]);
        assert_eq!(similar(&format!("#[cfg(not(test))]\n{body}")), [(2, 29)]);
    }
}
