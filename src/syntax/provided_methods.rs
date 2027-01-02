//! `missing_trait_methods` of clippy's `restriction` group: an `impl` that takes a method from its trait.
//!
//! Ported from the file of its name in clippy (rust-clippy at `rust-1.100.0`), a late pass. It needs the trait: one of the file, or one of std's by
//! `provided-by-std.txt`, the stable methods that each has a body for in the source of Rust 1.100.1, with the version that made it stable.

use super::constructs::is_checked;
use super::idioms::msrv_allows;
use super::restrictions::is_built;
use super::scan::Demand;
use super::trait_names::{Provider, provider_of};
use super::{Place, Sink, bare, leading};
use crate::source::head_start;
use crate::work::counted;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, HasName};
use ra_ap_syntax::{SyntaxKind, SyntaxNode};

/// The lints of this module.
pub(super) const LINTS: &[Lint] = &[Lint::MissingTraitMethods];

const ON: Demand = Demand::of(LINTS);

/// The methods that std's traits have a body for, each trait on a line.
const PROVIDED: &str = include_str!("provided-by-std.txt");

/// The kinds of node that [`check`] is for.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    kind == SyntaxKind::IMPL
}

/// Run the lint on `node`.
pub(super) fn check(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    if !wants(node.kind()) || !ON.is_there() || outside.is_some() {
        return;
    }
    let Some(this) = ast::Impl::cast(node.clone()).filter(|i| i.for_token().is_some()) else { return };
    let items: Vec<SyntaxNode> = this.assoc_item_list().into_iter().flat_map(|l| counted(l.syntax().children())).collect();
    // What a macro writes there isn't known.
    if items.iter().any(|i| i.kind() == SyntaxKind::MACRO_CALL) {
        return;
    }
    let Some(provider) = provider_of(&this) else { return };
    let provided: Vec<String> = match &provider {
        Provider::OfStd(path) => methods_of(path)
            .filter(|(_, since)| *since == 0 || msrv_allows(node, None, config, *since))
            .map(|(m, _)| m.to_string())
            .collect(),
        Provider::OfTheFile(of) => {
            let items = of.assoc_item_list().into_iter().flat_map(|l| counted(l.syntax().children()));
            let has_a_body =
                |f: &ast::Fn| f.body().is_some() && (leading(f.syntax()).next().is_none() || is_built(f.syntax(), config, None));
            items.filter_map(ast::Fn::cast).filter(has_a_body).filter_map(|f| Some(bare(f.name()?.text()).to_string())).collect()
        }
    };
    if provided.is_empty() {
        return;
    }
    // One under a `cfg` may be there or not: it counts for one that is.
    let written: Vec<String> =
        items.into_iter().filter_map(ast::Fn::cast).filter_map(|f| Some(bare(f.name()?.text()).to_string())).collect();
    let missing: Vec<String> = provided.into_iter().filter(|m| !written.contains(m)).collect();
    if missing.is_empty() || !is_checked(node, config, None) {
        return;
    }
    for method in missing {
        sink(Lint::MissingTraitMethods, node, head_start(node), format!("missing trait method provided by default: `{method}`").into());
    }
}

/// May the trait of the `impl` `node` be another one than what it is taken for, by what is around one of `calls`, each in what the one before it writes: does
/// the file give its name to something, as `declares` says, or may a glob there bring it in, where no function of the `impl` tells? `has_a_glob` says whether
/// the file has one.
pub(crate) fn may_be_of_another_trait(
    node: &SyntaxNode,
    calls: &[SyntaxNode],
    declares: &dyn Fn(&str) -> bool,
    has_a_glob: &dyn Fn() -> bool,
) -> bool {
    let Some(this) = ast::Impl::cast(node.clone()) else { return true };
    // One that the call writes beside it.
    if matches!(provider_of(&this), Some(Provider::OfTheFile(_))) {
        return false;
    }
    let Some(ast::Type::PathType(of)) = this.trait_() else { return true };
    let Some(path) = of.path().and_then(|path| crate::outline::segments(&path)) else { return true };
    let (Some(first), Some(last)) = (path.first(), path.last()) else { return true };
    let has_functions = this.assoc_item_list().is_some_and(|l| counted(l.syntax().children()).any(|n| n.kind() == SyntaxKind::FN));
    let may_come_by_a_glob = !has_functions && path.len() == 1;
    // The first call is the file's, and what the others are in is written by a macro too.
    let written = calls.iter().skip(1).filter_map(|call| call.ancestors().last());
    declares(first)
        || declares(last)
        || may_come_by_a_glob && has_a_glob()
        || written.into_iter().any(|root| {
            let facts = super::options::facts::facts(&root, None);
            facts.declares(first) || facts.declares(last) || may_come_by_a_glob && has_a_glob_import(&root)
        })
}

/// Does a `use` in `root` end in a `*`?
pub(crate) fn has_a_glob_import(root: &SyntaxNode) -> bool {
    crate::syntax::walk::nodes(root, |kind| kind == SyntaxKind::USE_TREE)
        .any(|n| ast::UseTree::cast(n).is_some_and(|t| t.star_token().is_some()))
}

/// The methods that the trait of std's `path`, which is as `cmp::Ord`, has a body for, and the minor version of the Rust that made each stable.
pub(super) fn methods_of(path: &str) -> impl Iterator<Item = (&'static str, u32)> {
    let line = PROVIDED.lines().find(|line| line.strip_prefix(path).is_some_and(|rest| rest.starts_with(' ')));
    line.into_iter()
        .flat_map(|l| l.split(' ').skip(1))
        .filter_map(|m| m.split_once(':'))
        .filter_map(|(m, since)| Some((m, since.parse().ok()?)))
}

/// What the lint gets wrong ([`Lint::gap`]).
pub(crate) const GAP: &str = "a trait of another file or crate is missed, but for std's public stable ones; so is an `impl` in what a macro writes whose trait is one of the file around the call, or that has a macro's call in it, a method that the `impl` has \
     under a `cfg`, and code under a `cfg` that nagz can't tell to be on here";

#[cfg(test)]
mod tests {
    use super::super::tests::places;
    use super::PROVIDED;
    use crate::Lint;

    // The answers in these tests are clippy 1.100.1's (2026-12-31).

    fn count(text: &str) -> usize {
        places(Lint::MissingTraitMethods, &format!("struct S;\ntrait T {{ fn a(); fn b() {{}} fn c() {{}} }}\n{text}")).len()
    }

    #[test]
    fn each_method_that_the_trait_gives_is_found() {
        assert_eq!(count("impl T for S { fn a() {} }"), 2);
        assert_eq!(count("impl T for S { fn a() {} fn c() {} }"), 1);
        assert_eq!(count("impl T for S { fn a() {} fn b() {} fn c() {} }"), 0);
        assert_eq!(count("impl S { fn a() {} }"), 0);
        assert_eq!(count("impl T for S { fn a() {} all!(); }"), 0);
        assert_eq!(count("impl Other for S {}"), 0);
    }

    #[test]
    fn a_method_that_a_cfg_leaves_out_is_none() {
        assert_eq!(count("trait U { #[cfg(any())] fn d() {} #[cfg(all())] fn e() {} } impl U for S {}"), 1);
    }

    #[test]
    fn the_traits_of_std_are_known() {
        assert_eq!(count("impl PartialEq for S { fn eq(&self, _: &S) -> bool { true } }"), 1);
        assert_eq!(count("impl Eq for S {}"), 1);
        assert_eq!(count("trait Eq { } impl Eq for S {}"), 0);
        assert_eq!(count("use other::Eq; impl Eq for S {}"), 0);
        assert_eq!(count("impl std::task::Wake for S { fn wake(self: std::sync::Arc<S>) {} }"), 1);
        assert_eq!(count("impl Default for S { fn default() -> S { S } }"), 0);
    }

    #[test]
    fn a_trait_with_the_name_of_std_s_is_told_by_its_functions() {
        // typenum has an `Ord` of its own.
        let of = |function: &str| count(&format!("mod m {{ use super::other::*; impl Ord for S {{ {function} }} }}"));
        assert_eq!(of("fn to_ordering() -> Ordering { todo!() }"), 0);
        assert_eq!(of("fn cmp(&self, _: &S) -> Ordering { todo!() }"), 3);
        assert_eq!(count("use other::*; impl Eq for S {}"), 0);
        assert_eq!(count("use other::*; impl Error for S {}"), 0);
        assert_eq!(
            count(
                "use other::*; impl Iterator for S { type Item = u8; fn next(&mut self) -> Option<u8> { None } fn count(self) -> usize { 0 } }"
            ),
            59
        );
    }

    #[test]
    fn one_that_the_msrv_doesn_t_have_is_none() {
        let of = |msrv: &str| {
            count(&format!("#[clippy::msrv = \"{msrv}\"]\nimpl Ord for S {{ fn cmp(&self, _: &S) -> std::cmp::Ordering {{ todo!() }} }}"))
        };
        assert_eq!([of("1.20.0"), of("1.21.0"), of("1.50.0")], [0, 2, 3]);
    }

    #[test]
    fn each_method_of_the_list_has_its_version() {
        for line in PROVIDED.lines() {
            let (path, methods) = line.split_once(' ').expect("a trait and its methods");
            assert!(path.contains("::"), "{path}");
            assert!(methods.split(' ').all(|m| m.split_once(':').is_some_and(|(_, since)| since.parse::<u32>().is_ok())), "{line}");
        }
    }
}
