//! `wildcard_enum_match_arm` of clippy's `restriction` group: a `match` on an enum with a `_` for more than one of its variants.
//!
//! Ported from `matches/match_wild_enum.rs` in clippy (rust-clippy at `rust-1.100.0`), a late pass. Where the `_` is for one variant alone the finding is
//! `match_wildcard_for_single_variants`, which isn't ported. The enum is one of the file, or one of a few of std's.

use super::arguments::{OwnMacros, is_the_match_of_a_macro};
use super::constructs::is_checked;
use super::idioms::resolve::{Ns, std_path};
use super::options::ty::{Cx, Ty, path_names};
use super::scan::wanted;
use super::shadowing::is_binding;
use super::{Place, Sink, bare, is_rewritten};
use crate::source::own_attrs;
use crate::work::{counted, step};
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, HasName};
use ra_ap_syntax::{GreenNode, NodeOrToken, SyntaxKind, SyntaxNode};
use std::ops::Deref;

/// The lints of this module.
pub(super) const LINTS: &[Lint] = &[Lint::WildcardEnumMatchArm];

const LINT: Lint = Lint::WildcardEnumMatchArm;

/// The kinds of node that [`check`] is for.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    kind == SyntaxKind::MATCH_EXPR
}

/// Can the token have the lint find something in the arguments of a macro of std's?
pub(super) fn may_matter(kind: SyntaxKind) -> bool {
    kind == SyntaxKind::MATCH_KW
}

/// Is the lint on?
pub(super) fn is_on() -> bool {
    wanted(LINT)
}

/// Run the lint on `node`.
pub(super) fn check(node: &SyntaxNode, config: &Config, own: &OwnMacros<'_>, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    if !wants(node.kind()) || !wanted(LINT) || own.is_within() || is_the_match_of_a_macro(node, outside) {
        return;
    }
    if !may_have_a_wildcard(node.green()) {
        return;
    }
    let Some(this) = ast::MatchExpr::cast(node.clone()) else { return };
    let arms: Vec<ast::MatchArm> = this.match_arm_list().into_iter().flat_map(|l| counted(l.arms())).collect();
    let mut wildcard = None;
    let mut others = Vec::new();
    for arm in &arms {
        // Clippy leaves a `match` with a `cfg` in it alone.
        if own_attrs(arm.syntax()).any(|a| a.starts_with("cfg")) {
            return;
        }
        let Some(pattern) = arm.pat().and_then(without_parentheses) else { return };
        let is_one = match peeled(pattern.clone()) {
            Some(ast::Pat::WildcardPat(_)) => arm.guard().is_none(),
            Some(ast::Pat::IdentPat(p)) => p.pat().is_none() && is_binding(&p, outside.map(Place::outermost)),
            Some(_) => false,
            None => return,
        };
        if is_one {
            wildcard = Some(pattern);
        } else {
            others.push((pattern, arm.guard().is_some()));
        }
    }
    let Some(wildcard) = wildcard.filter(|_| !others.is_empty()) else { return };
    let look = Look { cx: Cx::new(node, outside).exact(own), node, outside };
    let Some(of) = others.iter().find_map(|(pattern, _)| look.enum_of(pattern)).or_else(|| look.enum_of_value(&this)) else { return };
    // The variants that no arm has for sure, and those of them that one may have.
    let mut missing = of.variants.clone();
    let mut maybe = Vec::new();
    for (pattern, has_guard) in &others {
        for pattern in alternatives(pattern) {
            let Some((name, covers)) = look.covered(&pattern, &of) else { return };
            match (covers, has_guard) {
                (_, true) | (Some(false), _) => {}
                (Some(true), _) => missing.retain(|v| *v != name),
                (None, _) => maybe.push(name),
            }
        }
    }
    let surely = missing.iter().filter(|v| !maybe.contains(v)).count();
    // One of another crate may have more variants than are known here.
    let fewest = if of.may_grow { 1 } else { 2 };
    if surely < fewest || !is_checked(node, config, outside) {
        return;
    }
    let message = if of.may_grow {
        "wildcard matches known variants and will also match future added variants"
    } else {
        "wildcard match will also match any future added variants"
    };
    sink(LINT, node, wildcard.syntax().text_range().start(), message.into());
}

/// May an arm of the `match` `node` be for anything: is its pattern a `_` or a name? The green tree says so without a node made.
fn may_have_a_wildcard(node: &Green) -> bool {
    let is_one = |arm: &Green| {
        let mut parts = arm.children().filter_map(NodeOrToken::into_node).map(|n| SyntaxKind::from(n.kind().0));
        let pattern = parts.find(|kind| *kind != SyntaxKind::ATTR);
        matches!(pattern, Some(SyntaxKind::IDENT_PAT | SyntaxKind::PAREN_PAT | SyntaxKind::REF_PAT | SyntaxKind::WILDCARD_PAT))
    };
    node.children()
        .filter_map(NodeOrToken::into_node)
        .filter(|n| n.kind().0 == SyntaxKind::MATCH_ARM_LIST as u16)
        .any(|list| list.children().filter_map(NodeOrToken::into_node).any(is_one))
}

type Green = <GreenNode as Deref>::Target;

/// An enum.
struct Enum {
    /// Its name, for one of the file.
    name: Option<String>,
    variants: Vec<String>,
    /// It is `#[non_exhaustive]`.
    may_grow: bool,
}

/// The enums of std's that are known, but for those with two variants: the path, the variants, and whether it is `#[non_exhaustive]`. Of `ErrorKind`, which has 40, no `match` names
/// all: the last one here stands for the rest.
const OF_STD: &[(&[&str], &[&str], bool)] = &[
    (&["std", "cmp", "Ordering"], &["Less", "Equal", "Greater"], false),
    (&["std", "sync", "atomic", "Ordering"], &["Relaxed", "Release", "Acquire", "AcqRel", "SeqCst"], true),
    (&["std", "io", "ErrorKind"], &[" "], true),
    (&["std", "num", "FpCategory"], &["Nan", "Infinite", "Zero", "Subnormal", "Normal"], false),
    (&["std", "ops", "Bound"], &["Included", "Excluded", "Unbounded"], false),
    (&["std", "path", "Component"], &["Prefix", "RootDir", "CurDir", "ParentDir", "Normal"], false),
];

struct Look<'a> {
    cx: Cx<'a>,
    node: &'a SyntaxNode,
    outside: Option<&'a Place<'a>>,
}

impl Look<'_> {
    /// The enum that `path`, with the name of a variant after it, names.
    fn named(&self, path: &ast::Path) -> Option<Enum> {
        let names = path_names(path)?;
        let name = names.last()?;
        let facts = &self.cx.facts;
        if names.len() > 1 && facts.adt_at(&names, self.outside.map_or(self.node, Place::outermost)).is_some() {
            return self.of_the_file(name);
        }
        if let Some(Ty::Adt(name)) = self.cx.named(path) {
            return self.of_the_file(&name);
        }
        if facts.defs.contains_key(name) {
            return None;
        }
        let of_std = |full: &[String]| OF_STD.iter().find(|(path, ..)| full.iter().eq(path.iter()));
        let full = std_path(path, Ns::Type, self.node, self.outside, &|p| of_std(p).is_some())?;
        let (_, variants, may_grow) = of_std(&full)?;
        Some(Enum { name: None, variants: variants.iter().map(|v| (*v).to_string()).collect(), may_grow: *may_grow })
    }

    /// The enum `name` of the file, if all of its variants are written there for every build.
    fn of_the_file(&self, name: &str) -> Option<Enum> {
        let item = self.cx.facts.adt(name)?;
        let list = ast::Enum::cast(item.clone())?.variant_list()?;
        let mut variants = Vec::new();
        for variant in counted(list.variants()) {
            if own_attrs(variant.syntax()).any(|a| a.starts_with("cfg")) {
                return None;
            }
            variants.push(bare(variant.name()?.text()).to_string());
        }
        let has = |wanted: &str| own_attrs(item).any(|a| a.starts_with(wanted));
        if is_rewritten(item) || (has("cfg_attr") && own_attrs(item).any(|a| a.contains("non_exhaustive") && a != "non_exhaustive")) {
            return None;
        }
        Some(Enum { name: Some(name.to_string()), variants, may_grow: has("non_exhaustive") })
    }

    /// The enum whose variant `pattern` names by a path, `E::A`.
    fn enum_of(&self, pattern: &ast::Pat) -> Option<Enum> {
        alternatives(pattern).into_iter().find_map(|p| {
            let path = path_of(&p)?;
            let of = self.named(&path.qualifier()?)?;
            let name = path.segment()?.name_ref()?;
            let is_a_variant = of.name.is_none() || of.variants.iter().any(|v| v == bare(name.text()));
            is_a_variant.then_some(of)
        })
    }

    /// The enum of the file that the value of `this` is one of.
    fn enum_of_value(&self, this: &ast::MatchExpr) -> Option<Enum> {
        match self.cx.expr(&this.expr()?).peeled() {
            Ty::Adt(name) => self.of_the_file(&name),
            _ => None,
        }
    }

    /// The variant of `of` that `pattern` names, or what else it does, and whether it takes every value of that. `None` where that can't be told.
    fn covered(&self, pattern: &ast::Pat, of: &Enum) -> Option<(String, Option<bool>)> {
        let none = Some((String::new(), Some(false)));
        let inner = match pattern {
            ast::Pat::WildcardPat(_) | ast::Pat::LiteralPat(_) | ast::Pat::RangePat(_) => return none,
            ast::Pat::IdentPat(p) => {
                let name = p.name()?;
                let name = bare(name.text()).to_string();
                if p.pat().is_some() || is_binding(p, self.outside.map(Place::outermost)) {
                    return none;
                }
                // `use E::*` gives the names of its variants, and a constant is no variant.
                if self.cx.facts.defs.contains_key(&name) {
                    return none;
                }
                return of.variants.contains(&name).then_some((name, Some(true)));
            }
            ast::Pat::PathPat(_) => Some(true),
            ast::Pat::TupleStructPat(p) => all(p.fields().map(|p| self.takes_all(&p))),
            ast::Pat::RecordPat(p) => {
                let fields = p.record_pat_field_list().into_iter().flat_map(|l| l.fields());
                all(fields.map(|f| f.pat().map_or(Some(true), |p| self.takes_all(&p))))
            }
            _ => return None,
        };
        let path = path_of(pattern)?;
        let name = bare(path.segment()?.name_ref()?.text()).to_string();
        // Another path may be of a constant.
        if of.name.is_some() && !of.variants.contains(&name) {
            return if matches!(pattern, ast::Pat::PathPat(_)) { none } else { None };
        }
        Some((name, inner))
    }

    /// Does `pattern` take every value, as far as clippy says it? `None` where that isn't known.
    fn takes_all(&self, pattern: &ast::Pat) -> Option<bool> {
        step(1);
        match pattern {
            ast::Pat::WildcardPat(_) | ast::Pat::RestPat(_) => Some(true),
            ast::Pat::IdentPat(p) => match p.pat() {
                Some(inner) => self.takes_all(&inner),
                None if is_binding(p, self.outside.map(Place::outermost)) => Some(true),
                None => None,
            },
            ast::Pat::ParenPat(p) => self.takes_all(&p.pat()?),
            ast::Pat::RefPat(p) => self.takes_all(&p.pat()?),
            ast::Pat::TuplePat(p) => all(p.fields().map(|p| self.takes_all(&p))),
            ast::Pat::OrPat(p) => all(p.pats().map(|p| self.takes_all(&p))),
            ast::Pat::LiteralPat(_) | ast::Pat::RangePat(_) => Some(false),
            ast::Pat::TupleStructPat(_) | ast::Pat::RecordPat(_) | ast::Pat::PathPat(_) => {
                let path = path_of(pattern)?;
                if let Some(Ty::Adt(name)) = self.cx.named(&path) {
                    if self.cx.facts.adt(&name)?.kind() != SyntaxKind::STRUCT {
                        return None;
                    }
                    return match pattern {
                        ast::Pat::TupleStructPat(p) => all(p.fields().map(|p| self.takes_all(&p))),
                        ast::Pat::RecordPat(p) => {
                            let fields = p.record_pat_field_list().into_iter().flat_map(|l| l.fields());
                            all(fields.map(|f| f.pat().map_or(Some(true), |p| self.takes_all(&p))))
                        }
                        _ => Some(true),
                    };
                }
                // The variant of an enum.
                path.qualifier().and_then(|q| self.named(&q)).map(|_| false)
            }
            _ => None,
        }
    }
}

/// Are all of `parts` true? `None` where one isn't known and none is false.
fn all(parts: impl Iterator<Item = Option<bool>>) -> Option<bool> {
    let mut out = Some(true);
    for part in parts {
        match part {
            Some(true) => {}
            Some(false) => return Some(false),
            None => out = None,
        }
    }
    out
}

fn without_parentheses(mut pattern: ast::Pat) -> Option<ast::Pat> {
    while let ast::Pat::ParenPat(inner) = pattern {
        pattern = inner.pat()?;
    }
    Some(pattern)
}

/// `pattern` without the `&`s and the parentheses around it.
fn peeled(mut pattern: ast::Pat) -> Option<ast::Pat> {
    loop {
        pattern = match pattern {
            ast::Pat::ParenPat(inner) => inner.pat()?,
            ast::Pat::RefPat(inner) => inner.pat()?,
            other => return Some(other),
        };
    }
}

/// The patterns that `pattern` is one of, without the `&`s around each.
fn alternatives(pattern: &ast::Pat) -> Vec<ast::Pat> {
    match pattern {
        ast::Pat::OrPat(any) => any.pats().filter_map(peeled).collect(),
        one => peeled(one.clone()).into_iter().collect(),
    }
}

fn path_of(pattern: &ast::Pat) -> Option<ast::Path> {
    match pattern {
        ast::Pat::PathPat(p) => p.path(),
        ast::Pat::RecordPat(p) => p.path(),
        ast::Pat::TupleStructPat(p) => p.path(),
        _ => None,
    }
}

/// What the lint gets wrong ([`Lint::gap`]).
pub(crate) const GAP: &str = "the enum is one of the file, or std's `Ordering`s, `ErrorKind`, `FpCategory`, `Bound` or `Component`: any other is missed, and so is one by a path that this file doesn't have all the modules of (`crate::E` outside of the root), one with a variant under a `cfg` or an attribute that may be a macro, a `match` whose patterns name variants that a `use` \
     of another file gives, one where a pattern in a variant is of a type of another file and decides it, one that a macro writes or that is in the arguments of one that isn't std's, and code under a `cfg` that nagz can't tell to be on here";

#[cfg(test)]
mod tests {
    use super::super::tests::{found, places};
    use crate::Lint;

    const LINT: Lint = Lint::WildcardEnumMatchArm;

    // The answers in these tests are clippy 1.100.1's (2026-12-31).

    const ITEMS: &str = "enum E { A, B, C(u8, u8), D { d: u8 } }\nenum Two { A, B }\n#[non_exhaustive] enum Open { A, B }\nstruct P(u8);\nenum H { P(P), Q(E), R, S }\nconst K: E = E::A;\n";

    /// How often the lint is found in a `match` on `value` with the arms `arms`.
    fn count(value: &str, arms: &str) -> usize {
        let text = format!("{ITEMS}fn f(e: E, r: &E, t: Two, o: Open, h: H, c: bool) {{ match {value} {{ {arms} }} }}");
        places(LINT, &text).len()
    }

    #[test]
    fn a_wildcard_for_more_than_one_variant_is_found() {
        for (value, arms) in [
            ("e", "E::A => {} _ => {}"),
            ("e", "E::A => {} other => {}"),
            ("e", "E::A => {} ref other => {}"),
            ("r", "&E::A => {} &_ => {}"),
            ("*r", "E::A => {} _ => {}"),
            ("e", "E::A | E::B => {} _ => {}"),
            ("e", "E::A | E::B | E::C(1, ..) => {} _ => {}"),
            ("e", "E::A | E::B | E::C(..) if c => {} _ => {}"),
            ("e", "E::A | E::B => {} E::D { d: 1 } => {} _ => {}"),
            ("e", "_ if c => {} _ => {}"),
            ("e", "K => {} _ => {}"),
            ("t", "Two::A if c => {} _ => {}"),
            ("o", "Open::A => {} _ => {}"),
            ("e", "E::A => {} _ if c => {} E::B => {} _ => {}"),
            ("(e)", "(E::A) => {} (_) => {}"),
            ("h", "H::P(P(..)) | H::R => {} _ => {}"),
            ("h", "H::Q(E::A) | H::R | H::P(_) => {} _ => {}"),
            ("g()", "E::A => {} _ => {}"),
            ("a.cmp(&b)", "std::cmp::Ordering::Less => {} _ => {}"),
            ("g()", "std::io::ErrorKind::NotFound => {} _ => {}"),
        ] {
            assert_eq!(count(value, arms), 1, "{value} {arms}");
        }
    }

    #[test]
    fn a_wildcard_for_one_variant_or_none_is_not() {
        for (value, arms) in [
            ("e", "E::A => {} other @ _ => {}"),
            ("e", "_ => {}"),
            ("e", "E::A | E::B | E::C(..) => {} _ => {}"),
            ("e", "E::A | E::B => {} E::C(a, _) => {} _ => {}"),
            ("e", "E::A | E::B | E::C(..) | E::D { .. } => {} _ => {}"),
            ("t", "Two::A => {} _ => {}"),
            ("o", "Open::A | Open::B => {} _ => {}"),
            ("Some(e)", "Some(E::A) => {} _ => {}"),
            ("(e, c)", "(E::A, _) => {} _ => {}"),
            ("e", "E::A => {} #[cfg(all())] E::B => {} _ => {}"),
            ("e", "E::A => {} x if c => {} E::B | E::C(..) | E::D { .. } => {}"),
            ("h", "H::Q(_) | H::R | H::P(P(..)) => {} _ => {}"),
            ("a.cmp(&b)", "std::cmp::Ordering::Less | std::cmp::Ordering::Equal => {} _ => {}"),
            ("g()", "Ok(_) => {} _ => {}"),
            ("g()", "Other::A => {} _ => {}"),
        ] {
            assert_eq!(count(value, arms), 0, "{value} {arms}");
        }
        assert_eq!(count("e", "E::A => {} _ => {}"), 1);
        assert_eq!(places(LINT, &format!("{ITEMS}fn f(e: E) -> bool {{ matches!(e, E::A) }}")), []);
    }

    #[test]
    fn a_path_is_followed_to_the_enum() {
        let of = |around: &str, path: &str| {
            let text = format!("mod m {{ pub enum E {{ A, B, C }} pub mod n {{ {around} }} }}\n").replace("PATH", path);
            places(LINT, &text).len()
        };
        for around in
            ["fn f(e: PATH) { match e { PATH::A => {} _ => {} } }", "fn f(e: PATH) { println!(\"{}\", match e { PATH::A => 1, _ => 2 }); }"]
        {
            assert_eq!(of(around, "super::E"), 1);
            assert_eq!(of(around, "super::super::m::E"), 1);
            assert_eq!(of(around, "crate::m::E"), 1);
            // Another enum of the name, which this file doesn't have.
            for path in ["super::super::E", "self::E", "crate::E", "other::E"] {
                assert_eq!(of(around, path), 0, "{path}");
            }
        }
    }

    #[test]
    fn a_path_from_the_crate_is_followed_in_its_root_alone() {
        use crate::{Cache, Config, Memory, lint_files};
        use std::path::PathBuf;
        let text = "pub enum E { A, B, C }\npub fn f(e: crate::E) {\n    match e {\n        crate::E::A => {}\n        _ => {}\n    }\n}\n";
        let files = Memory::new([
            (PathBuf::from("Cargo.toml"), b"[package]\nname = \"x\"\nedition = \"2024\"\n".to_vec()),
            (PathBuf::from("src/lib.rs"), format!("#![warn(clippy::wildcard_enum_match_arm)]\n{text}mod other;\n").into_bytes()),
            (PathBuf::from("src/other.rs"), text.into()),
        ]);
        let run = lint_files(&files, &Config::with_every_preview(), &mut Cache::default(), 1);
        let found = run.findings.iter().filter(|(_, f)| f.lint == LINT).map(|(path, f)| (path.as_str(), f.line));
        assert_eq!(found.collect::<Vec<_>>(), [("src/lib.rs", 6)]);
    }

    #[test]
    fn the_names_of_the_variants_may_be_imported() {
        let of = |arms: &str| places(LINT, &format!("{ITEMS}fn f(e: E) {{ use E::*; match e {{ {arms} }} }}")).len();
        assert_eq!(of("A => {} _ => {}"), 1);
        assert_eq!(of("A | C(..) => {} _ => {}"), 1);
        assert_eq!(of("A | B | C(..) => {} _ => {}"), 0);
    }

    #[test]
    fn it_is_found_at_the_wildcard_with_the_levels_of_the_match() {
        let text = format!("{ITEMS}impl E {{ fn f(&self) {{\nmatch self {{\n    Self::A => {{}}\n    _ => {{}}\n}} }} }}");
        assert_eq!(found(LINT, &text), [(10, 5, "wildcard match will also match any future added variants".to_string())]);
        let on = |attribute: &str| {
            let text = format!(
                "{ITEMS}fn f(e: E) {{ {attribute} match e {{ E::A => {{}} #[allow(clippy::wildcard_enum_match_arm)] _ => {{}} }} }}"
            );
            places(LINT, &text).len()
        };
        assert_eq!((on(""), on("#[allow(clippy::wildcard_enum_match_arm)]")), (1, 0));
        let text = format!("{ITEMS}fn f(e: E) {{ println!(\"{{}}\", match e {{ E::A => 1, _ => 2 }}); }}");
        assert_eq!(places(LINT, &text).len(), 1);
    }
}
