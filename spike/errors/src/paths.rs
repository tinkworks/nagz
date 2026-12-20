//! Names in paths. rust-analyzer reports an unknown import, method, field or local value, but not an unknown type or
//! module (`fn f(x: Missing)`, `missing::f()`), nor a function its module doesn't have (`fs::missing()`): the type is
//! then just unknown. A private item is unknown to it too.

use std::collections::HashSet;

use ra_ap_hir::{EditionedFileId, Module, ModuleDef, PathResolution, Semantics};
use ra_ap_ide_db::RootDatabase;
use ra_ap_syntax::{AstNode, SyntaxNode, TextRange, ast};

pub struct Unresolved {
    pub range: TextRange,
    pub code: &'static str,
    pub message: String,
}

/// The bad names of a file's paths, outside `skip` (code that `cfg` turns off) and outside macro calls.
pub fn unresolved(sema: &Semantics<'_, RootDatabase>, file: EditionedFileId, skip: &[TextRange]) -> Vec<Unresolved> {
    let tree = sema.parse(file);
    let mut found = Vec::new();
    // A name whose import failed is that import's error, as in rustc.
    let mut imported = HashSet::new();
    for leaf in tree.syntax().descendants().filter_map(ast::UseTree::cast) {
        if let Some(path) = leaf.path().filter(|_| leaf.use_tree_list().is_none() && leaf.star_token().is_none())
            && sema.resolve_path(&path).is_none()
        {
            let name = leaf.rename().and_then(|r| ast::HasName::name(&r)).map(|n| n.text().to_string());
            imported.extend(name.or_else(|| path.segment()?.name_ref().map(|n| n.text().to_string())));
        }
    }
    for path in tree.syntax().descendants().filter_map(ast::Path::cast) {
        if path.parent_path().is_some() || elsewhere(path.syntax()) {
            continue;
        }
        let range = path.syntax().text_range();
        if skip.iter().any(|s| s.contains_range(range)) {
            continue;
        }
        let first = path.first_segment().and_then(|s| s.name_ref()).map(|n| n.text().to_string());
        if first.is_none_or(|f| !imported.contains(&f)) {
            found.extend(check(sema, &path));
        }
    }
    found
}

/// Macro names, attributes and visibilities.
fn elsewhere(path: &SyntaxNode) -> bool {
    path.parent().is_none_or(|p| ast::MacroCall::can_cast(p.kind()) || ast::VisibilityInner::can_cast(p.kind()))
        || path.ancestors().any(|n| ast::Attr::can_cast(n.kind()) || ast::Meta::can_cast(n.kind()))
}

fn check(sema: &Semantics<'_, RootDatabase>, path: &ast::Path) -> Option<Unresolved> {
    let is_import = path.syntax().parent().is_some_and(|p| ast::UseTree::can_cast(p.kind()));
    let mut inside: Option<Module> = None;
    let mut chain: Vec<ast::Path> = std::iter::successors(Some(path.clone()), ast::Path::qualifier).collect();
    chain.reverse();
    let last = chain.len() - 1;
    for (n, prefix) in chain.iter().enumerate() {
        // `<T as Trait>::X`: inference resolves it.
        let name = prefix.segment()?.name_ref()?;
        let bad = |code, message| Some(Unresolved { range: name.syntax().text_range(), code, message });
        match sema.resolve_path(prefix) {
            // The next segment is looked up in a module; after a type it is an associated item, left to inference.
            Some(PathResolution::Def(ModuleDef::Module(module))) => inside = Some(module),
            Some(_) => return None,
            None if is_import => return None,                             // rust-analyzer's E0432
            None if n == last && n == 0 && !is_type(path) => return None, // rust-analyzer's E0425
            None => {
                let there = |m: Module| m.scope(sema.db, None).iter().any(|(it, _)| it.as_str() == name.text());
                let code = if inside.is_some_and(there) {
                    "E0603"
                } else if n < last {
                    "E0433"
                } else if is_trait(path) {
                    "E0405"
                } else {
                    "E0425"
                };
                return bad(code, format!("cannot find `{name}`, or it is private"));
            }
        }
    }
    None
}

fn is_type(path: &ast::Path) -> bool {
    path.syntax().parent().is_some_and(|p| ast::PathType::can_cast(p.kind()))
}

/// The trait of an impl, or a bound.
fn is_trait(path: &ast::Path) -> bool {
    let Some(ty) = path.syntax().parent().filter(|p| ast::PathType::can_cast(p.kind())) else { return false };
    ty.parent().is_some_and(|p| {
        ast::TypeBound::can_cast(p.kind()) || ast::Impl::cast(p).and_then(|i| i.trait_()).is_some_and(|t| *t.syntax() == ty)
    })
}
