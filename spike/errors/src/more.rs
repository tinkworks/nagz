//! Two errors rust-analyzer doesn't report and simee's failed runs have: a name defined twice (E0428, and E0761, two
//! files for one module), and an operator its operands don't have (E0369, E0277).

use std::collections::HashMap;
use std::path::Path;

use ra_ap_hir::{self as hir, AsAssocItem, Semantics};
use ra_ap_ide_db::RootDatabase;
use ra_ap_syntax::ast::{self, HasModuleItem, HasName};
use ra_ap_syntax::{AstNode, Edition, NodeOrToken, SyntaxNode, TextRange};

use crate::paths::Unresolved;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Space {
    Type,
    Value,
}

/// Items of one module (a file or `mod x { .. }`) with the same name in the same namespace.
pub fn duplicates(root: &SyntaxNode, skip: &[TextRange]) -> Vec<Unresolved> {
    let mut found = Vec::new();
    let file = ast::SourceFile::cast(root.clone()).map(|f| f.items().collect::<Vec<_>>());
    let modules = root.descendants().filter_map(ast::ItemList::cast).map(|l| l.items().collect());
    for items in file.into_iter().chain(modules) {
        let mut seen: HashMap<(Space, String), ()> = HashMap::new();
        for item in items {
            let (name, spaces): (_, &[Space]) = match &item {
                ast::Item::Struct(s) => match s.field_list() {
                    Some(ast::FieldList::RecordFieldList(_)) => (s.name(), &[Space::Type]),
                    _ => (s.name(), &[Space::Type, Space::Value]),
                },
                ast::Item::Enum(i) => (i.name(), &[Space::Type]),
                ast::Item::Union(i) => (i.name(), &[Space::Type]),
                ast::Item::Trait(i) => (i.name(), &[Space::Type]),
                ast::Item::TypeAlias(i) => (i.name(), &[Space::Type]),
                ast::Item::Module(i) => (i.name(), &[Space::Type]),
                ast::Item::Fn(i) => (i.name(), &[Space::Value]),
                ast::Item::Const(i) => (i.name(), &[Space::Value]),
                ast::Item::Static(i) => (i.name(), &[Space::Value]),
                _ => continue,
            };
            let Some(name) = name else { continue };
            let range = item.syntax().text_range();
            if skip.iter().any(|s| s.contains_range(name.syntax().text_range())) {
                continue;
            }
            let name = name.text().to_string();
            let twice = spaces.iter().filter(|&&s| seen.insert((s, name.clone()), ()).is_some()).count() > 0;
            if twice {
                found.push(Unresolved { range: keyword(&item, range), code: "E0428", message: format!("`{name}` is defined twice") });
            }
        }
    }
    found
}

/// Where rustc points: after the docs and attributes.
fn keyword(item: &ast::Item, range: TextRange) -> TextRange {
    let first = item.syntax().children_with_tokens().find(|e| match e {
        NodeOrToken::Node(node) => ast::Visibility::can_cast(node.kind()),
        NodeOrToken::Token(token) => token.kind().is_keyword(Edition::CURRENT),
    });
    first.map_or(range, |f| TextRange::new(f.text_range().start(), range.end()))
}

/// `mod x;` with both `x.rs` and `x/mod.rs` beside it. `dir` is where the file's child modules are.
pub fn two_files(root: &SyntaxNode, dir: &Path, exists: &dyn Fn(&Path) -> bool, skip: &[TextRange]) -> Vec<Unresolved> {
    let Some(file) = ast::SourceFile::cast(root.clone()) else { return Vec::new() };
    let mut found = Vec::new();
    for item in file.items() {
        let ast::Item::Module(module) = item else { continue };
        let Some(name) = module.name().filter(|_| module.item_list().is_none()) else { continue };
        let range = module.syntax().text_range();
        let has_path = ast::HasAttrs::attrs(&module).any(|a| a.syntax().text().to_string().contains("path"));
        if has_path || skip.iter().any(|s| s.contains_range(name.syntax().text_range())) {
            continue;
        }
        let name = name.text().to_string();
        if exists(&dir.join(format!("{name}.rs"))) && exists(&dir.join(&name).join("mod.rs")) {
            let at = keyword(&ast::Item::Module(module), range);
            found.push(Unresolved { range: at, code: "E0761", message: format!("two files for module `{name}`") });
        }
    }
    found
}

/// Whether an operator's trait is missing: the left operand's type doesn't implement it for the right one's.
/// rust-analyzer gives a comparison the type `bool` whatever its operands are, so nothing else would notice.
pub fn operator(sema: &Semantics<'_, RootDatabase>, expr: &ast::BinExpr) -> Option<String> {
    let db = sema.db;
    let compares = match expr.op_kind()? {
        ast::BinaryOp::ArithOp(_) | ast::BinaryOp::Assignment { op: Some(_) } => false,
        ast::BinaryOp::CmpOp(_) => true,
        _ => return None,
    };
    let (left, right) = (sema.type_of_expr(&expr.lhs()?)?, sema.type_of_expr(&expr.rhs()?)?);
    // The right side of arithmetic coerces (`string += &other` adds a `&str`); a comparison borrows both sides.
    let (left, right) = (left.original, if compares { right.original } else { right.adjusted() });
    if left.contains_unknown() || right.contains_unknown() || left.is_never() || right.is_never() {
        return None; // an unknown type is counted as not checked
    }
    let hir::AssocItemContainer::Trait(op) = sema.resolve_bin_expr(expr)?.as_assoc_item(db)?.container(db) else {
        return None;
    };
    // Only a type of the workspace or of a library: what primitives and references do is rustc's own table.
    let bad = left.strip_references().as_adt().is_some() && !left.impls_trait(db, op, &[right]);
    bad.then(|| format!("no `{}` for these types", op.name(db).as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ra_ap_syntax::SourceFile;

    fn lines(text: &str, skip: &[TextRange]) -> Vec<usize> {
        let tree = SourceFile::parse(text, Edition::Edition2024).tree();
        let line = |u: Unresolved| text[..usize::from(u.range.start())].matches('\n').count() + 1;
        duplicates(tree.syntax(), skip).into_iter().map(line).collect()
    }

    #[test]
    fn a_name_twice_in_one_namespace() {
        assert_eq!(lines("struct A;\n/// docs\nstruct A;\n", &[]), [3]);
        assert_eq!(lines("fn a() {}\nmod a {}\n", &[]), Vec::<usize>::new());
        assert_eq!(lines("mod m {\n fn a() {}\n const a: u8 = 1;\n}\nfn a() {}", &[]), [3]);
    }

    #[test]
    fn the_one_that_cfg_turns_off_does_not_count() {
        let text = "#[cfg(unix)]\nfn a() {}\n#[cfg(windows)]\nfn a() {}\n";
        assert_eq!(lines(text, &[]), [4]);
        assert!(lines(text, &[TextRange::new(23.into(), 51.into())]).is_empty());
    }

    #[test]
    fn two_files_for_one_module() {
        let tree = SourceFile::parse("mod a;\nmod b;\n#[path = \"c.rs\"] mod c;", Edition::Edition2024).tree();
        let both = |p: &Path| !p.starts_with("/x/b/mod.rs");
        let found = two_files(tree.syntax(), Path::new("/x"), &both, &[]);
        assert_eq!(found.iter().map(|f| f.code).collect::<Vec<_>>(), ["E0761"]);
    }
}
