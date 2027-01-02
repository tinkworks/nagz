//! Which item of the file a path names, through the modules that the file writes out and the `use`s in them. Another crate's item, one of another file, and a
//! name that two items have or that a glob brings in are none.

use super::bare;
use super::scan::is_the_root;
use super::scope::{Own, import_of, items_of, own, segments};
use ra_ap_syntax::ast::{self, AstNode, HasName};
use ra_ap_syntax::{SyntaxKind, SyntaxNode};

/// How many names and imports one path is followed through.
const DEEPEST: u32 = 16;

/// Is `node` what holds the items of a module: the file, or the braces of a `mod`?
pub(super) fn is_module(node: &SyntaxNode) -> bool {
    node.kind() == SyntaxKind::SOURCE_FILE
        || (node.kind() == SyntaxKind::ITEM_LIST && node.parent().is_some_and(|p| p.kind() == SyntaxKind::MODULE))
}

/// The module that `names`, a path at `at` that begins with `crate`, `self` or `super`, begins at, and the names after those.
pub(super) fn from_its_module<'a>(names: &'a [String], at: &SyntaxNode) -> Option<(SyntaxNode, &'a [String])> {
    let ups = names.iter().take_while(|name| matches!(name.as_str(), "crate" | "self" | "super")).count();
    // `crate` is this file only where it is a crate's root.
    let module = if names[..ups].first()? == "crate" {
        at.ancestors().last().filter(|_| is_the_root())?
    } else {
        let supers = names[..ups].iter().filter(|name| *name == "super").count();
        at.ancestors().filter(is_module).nth(supers)?
    };
    Some((module, &names[ups..]))
}

/// The type or the module that `names`, a path at `at`, names.
fn follow(names: &[String], at: &SyntaxNode, fuel: u32) -> Option<SyntaxNode> {
    let fuel = fuel.checked_sub(1)?;
    let (from, names) =
        if matches!(names.first()?.as_str(), "crate" | "self" | "super") { from_its_module(names, at)? } else { (at.clone(), names) };
    let (first, rest) = names.split_first()?;
    let mut found = named(first, &from, fuel)?;
    for name in rest {
        let items = ast::Module::cast(found)?.item_list()?;
        found = named(name, items.syntax(), fuel)?;
    }
    Some(found)
}

/// The item that the name `name` is at `at`.
fn named(name: &str, at: &SyntaxNode, fuel: u32) -> Option<SyntaxNode> {
    match own(name, at) {
        Own::Item(item) => Some(item),
        Own::Unclear => {
            let (scope, path) = import_of(name, at)?;
            // `use a::A;` of the module `a`, and not of itself.
            (path.len() > 1).then(|| follow(&path, &scope, fuel)).flatten()
        }
        // `assert!(matches!(a, A { .. }))` has the name too, and hardly any macro writes another item with it.
        Own::InAMacro => <[SyntaxNode; 1]>::try_from(items_of(name, at)).ok().map(|[item]| item),
        Own::Nothing { .. } | Own::Parameter => None,
    }
}

/// The struct, the enum or the union that `names`, a path at `at`, names, by an alias too.
pub(super) fn type_at(names: &[String], at: &SyntaxNode) -> Option<SyntaxNode> {
    let mut found = follow(names, at, DEEPEST)?;
    for _ in 0..DEEPEST {
        match found.kind() {
            SyntaxKind::ENUM | SyntaxKind::STRUCT | SyntaxKind::UNION => return Some(found),
            SyntaxKind::TYPE_ALIAS => {}
            _ => return None,
        }
        let ast::Type::PathType(ty) = ast::TypeAlias::cast(found.clone())?.ty()? else { return None };
        found = follow(&segments(&ty.path()?)?, &found, DEEPEST)?;
    }
    None
}

/// The variant `name` of the enum `definition`.
pub(super) fn variant(definition: &SyntaxNode, name: &str) -> Option<SyntaxNode> {
    let all = ast::Enum::cast(definition.clone())?.variant_list()?;
    all.variants().find(|v| v.name().is_some_and(|n| bare(n.text()) == name)).map(|v| v.syntax().clone())
}

#[cfg(test)]
mod tests {
    use super::type_at;
    use ra_ap_syntax::{AstNode, Edition, SourceFile, SyntaxKind};

    /// The line of the type that `path` names at the end of the last function of `text`.
    fn line(path: &str, text: &str) -> Option<usize> {
        let root = SourceFile::parse(text, Edition::Edition2024).tree().syntax().clone();
        let at = root.descendants().filter(|n| n.kind() == SyntaxKind::STMT_LIST).last().expect("a body");
        let names: Vec<String> = path.split("::").map(String::from).collect();
        type_at(&names, &at).map(|n| text[..usize::from(n.text_range().start())].matches('\n').count() + 1)
    }

    #[test]
    fn a_path_is_followed_through_modules_and_imports() {
        let text = "struct A;\nmod m {\n    pub struct A;\n    pub use self::n::B;\n    pub mod n {\n        pub enum B {}\n    }\n}\nuse m::{A as C, B, n as o};\nfn f() {}\n";
        for (path, at) in [("A", 1), ("m::A", 3), ("C", 3), ("B", 6), ("m::B", 6), ("m::n::B", 6), ("o::B", 6), ("self::m::A", 3)] {
            assert_eq!(line(path, text), Some(at), "{path}");
        }
        for none in ["D", "m", "m::C", "A::B", "super::A", "std::A"] {
            assert_eq!(line(none, text), None, "{none}");
        }
    }

    #[test]
    fn an_alias_is_the_type_that_it_is_for() {
        assert_eq!(line("C", "struct A;\ntype B = A;\ntype C = self::B;\nfn f() {}\n"), Some(1));
        for text in [
            "type C = C;\nfn f() {}\n",
            "type C = D;\ntype D = C;\nfn f() {}\n",
            "type C<T> = T;\nfn f() {}\n",
            "type C = (u8,);\nfn f() {}\n",
        ] {
            assert_eq!(line("C", text), None, "{text}");
        }
    }

    #[test]
    fn what_is_not_the_one_item_is_none() {
        for text in [
            "struct A;\nstruct A;\nfn f() {}\n",
            "use a::A;\nfn f() {}\n",
            "use A;\nfn f() {}\n",
            "use self::A;\nfn f() {}\n",
            "use a::*;\nfn f() {}\n",
            "fn f<A>() {}\n",
            "a! { struct A; }\nfn f() {}\n",
            "mod a { pub use super::b::A; }\nmod b { pub use super::a::A; }\nuse a::A;\nfn f() {}\n",
        ] {
            assert_eq!(line("A", text), None, "{text}");
        }
    }
}
