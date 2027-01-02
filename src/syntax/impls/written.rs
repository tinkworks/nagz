//! Which `impl`s of `Display` and `From` some code may have, wherever they are in it: rustc takes one in a function's body or
//! in a `const _: () = { .. }` for a type outside it too.

use super::{conversions, may_be_rewritten, trait_name, written_by};
use crate::outline::type_path;
use crate::syntax::bare;
use ra_ap_syntax::ast::{self, HasName};
use ra_ap_syntax::{AstNode, NodeOrToken, SyntaxKind, SyntaxNode, SyntaxToken};
use std::collections::{BTreeSet, HashMap};

/// The other names that aliases and `use .. as ..` give, by the last name of what they are for.
pub(crate) type Renamed = HashMap<String, Vec<String>>;

/// `name` and each name that may be another one for it, by `renamed`.
pub(crate) fn names_of(name: &str, renamed: &[&Renamed]) -> BTreeSet<String> {
    let (mut out, mut todo) = (BTreeSet::new(), vec![name]);
    while let Some(name) = todo.pop() {
        if out.insert(name.to_string()) {
            todo.extend(renamed.iter().filter_map(|r| r.get(name)).flatten().map(String::as_str));
        }
    }
    out
}

/// The macros of std that write no `impl`, unless a macro in their arguments does.
const PLAIN: &[&str] = &[
    "assert",
    "assert_eq",
    "assert_ne",
    "dbg",
    "debug_assert",
    "debug_assert_eq",
    "debug_assert_ne",
    "eprint",
    "eprintln",
    "format",
    "format_args",
    "matches",
    "panic",
    "print",
    "println",
    "todo",
    "unimplemented",
    "unreachable",
    "vec",
    "write",
    "writeln",
];

/// What code says of the `impl`s it has.
#[derive(Default)]
pub(crate) struct Written {
    /// The last names of the trait and the type of each `impl`, and the predicates that it is under in the file. One of `From` is an
    /// `impl<T> From<T>`.
    impls: BTreeSet<(String, String, Vec<String>)>,
    renamed: Renamed,
    /// The words in each call of a macro, each of which may be a type that the macro implements a trait for, and the predicates that the call is
    /// under in the file.
    words: Vec<(BTreeSet<String>, Vec<String>)>,
    /// The predicates that each `include!` is under, whose file isn't read.
    includes: BTreeSet<Vec<String>>,
}

impl Written {
    /// What the code under `node` has, at any depth.
    pub(crate) fn of(node: &SyntaxNode) -> Written {
        let mut out = Written::default();
        for node in crate::work::counted(node.descendants()) {
            match node.kind() {
                SyntaxKind::IMPL => out.extend_by_impl(ast::Impl::cast(node)),
                SyntaxKind::MACRO_RULES => {
                    let by_macro = ast::MacroRules::cast(node).map_or_default(|r| written_by(&r));
                    out.impls.extend(by_macro.into_iter().map(|i| (i.of, i.ty, Vec::new())));
                }
                SyntaxKind::MACRO_CALL => out.extend_by_call(ast::MacroCall::cast(node)),
                SyntaxKind::TYPE_ALIAS => {
                    let alias = ast::TypeAlias::cast(node);
                    let name = alias.as_ref().and_then(HasName::name);
                    out.rename(name, alias.and_then(|a| type_path(a.ty()).pop()));
                }
                SyntaxKind::USE_TREE => {
                    let tree = ast::UseTree::cast(node);
                    let of = tree.as_ref().and_then(|t| t.path()?.segment()?.name_ref()).map(|n| bare(n.text()).to_string());
                    out.rename(tree.and_then(|t| t.rename()?.name()), of);
                }
                _ => {}
            }
        }
        out
    }

    fn extend_by_impl(&mut self, imp: Option<ast::Impl>) {
        let Some((imp, ast::Type::PathType(of))) = imp.and_then(|i| i.trait_().map(|t| (i, t))) else { return };
        let (Some(path), Some(ty)) = (of.path(), type_path(imp.self_ty()).pop()) else { return };
        // A `use` in a body isn't looked at for the trait's name, so that is kept as it is written.
        let of = trait_name(&imp).map(ToString::to_string).or_else(|| type_path(imp.trait_()).pop());
        if let Some(of) = of.filter(|of| of == "Display" || conversions::is_from_anything(&imp, &path) || trait_name(&imp).is_none()) {
            self.impls.insert((of, ty, super::builds_around(imp.syntax())));
        }
    }

    fn extend_by_call(&mut self, call: Option<ast::MacroCall>) {
        let Some(call) = call else { return };
        let name = call.path().and_then(|p| p.segment()).and_then(|s| s.name_ref());
        // A macro among the attributes may keep the call, whatever the `cfg` beside it says.
        let cfgs = || if may_be_rewritten(call.syntax()) { Vec::new() } else { super::builds_around(call.syntax()) };
        if name.is_some_and(|n| bare(n.text()) == "include") {
            self.includes.insert(cfgs());
        }
        let tokens = || call.syntax().descendants_with_tokens().filter_map(NodeOrToken::into_token);
        let next = |t: &SyntaxToken| std::iter::successors(t.next_token(), SyntaxToken::next_token).find(|t| !t.kind().is_trivia());
        // The call itself is among them.
        let writes_code = |t: SyntaxToken| {
            let before_a_call = || next(&t).filter(|t| t.kind() == SyntaxKind::BANG).and_then(|t| next(&t));
            t.kind() == SyntaxKind::IMPL_KW
                || (t.kind() == SyntaxKind::IDENT
                    && !PLAIN.contains(&bare(t.text()))
                    && before_a_call().is_some_and(|t| matches!(t.kind(), SyntaxKind::L_PAREN | SyntaxKind::L_CURLY | SyntaxKind::L_BRACK)))
        };
        if tokens().any(writes_code) {
            let words = tokens().filter(|t| t.kind() == SyntaxKind::IDENT).map(|t| bare(t.text()).to_string());
            self.words.push((words.collect(), cfgs()));
        }
    }

    fn rename(&mut self, name: Option<ast::Name>, of: Option<String>) {
        if let (Some(name), Some(of)) = (name, of) {
            self.renamed.entry(of).or_default().push(bare(name.text()).to_string());
        }
    }

    /// The predicates that each `impl` which may be of the trait `of` for the type `ty` is under, in the file: none for one that every build
    /// may have. `around` has the names that code around it gives.
    pub(crate) fn under(&self, of: &str, ty: &str, around: &Renamed) -> Vec<&[String]> {
        let [traits, types] = [of, ty].map(|name| names_of(name, &[&self.renamed, around]));
        let impls = self.impls.iter().filter(|(of, ty, _)| traits.contains(of) && types.contains(ty));
        let by_macros = self.words.iter().filter(|(words, _)| !words.is_disjoint(&types)).map(|(_, cfgs)| cfgs).chain(&self.includes);
        impls.map(|(.., cfgs)| cfgs).chain(by_macros).map(Vec::as_slice).collect()
    }
}
