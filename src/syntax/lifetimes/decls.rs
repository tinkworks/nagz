//! Whether a type's path hides lifetime parameters (`Ref<u8>` is `Ref<'_, u8>`), as far as the file and std's well-known names
//! say. For a name from another crate or file this has no answer.

use super::refs::Scope;
use ra_ap_syntax::ast::{self, AstNode, HasGenericArgs, HasName};
use ra_ap_syntax::{NodeOrToken, SyntaxKind, SyntaxNode};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// What a file declares and imports, by name.
#[derive(Default)]
pub(super) struct Decls {
    /// A struct, enum, union, alias or trait of this name, and whether it has lifetime parameters.
    items: HashMap<String, Vec<bool>>,
    /// A `use` of this name: the first segment of its path and the last, before any `as`.
    imports: HashMap<String, Vec<(String, String)>>,
    /// The modules this file has.
    modules: Vec<String>,
    /// The `macro_rules!` of this file, and the lifetimes that what they write has.
    macros: HashMap<String, Vec<String>>,
}

thread_local! {
    /// The declarations of the file last asked about, so that each function of it doesn't read the file again.
    static LAST: RefCell<Option<(SyntaxNode, Rc<Decls>)>> = const { RefCell::new(None) };
}

/// The declarations of the file that `node` is in.
pub(super) fn of(node: &SyntaxNode) -> Rc<Decls> {
    let root = node.ancestors().last().unwrap_or_else(|| node.clone());
    LAST.with(|last| {
        let mut last = last.borrow_mut();
        if let Some((tree, decls)) = last.as_ref()
            && *tree == root
        {
            return decls.clone();
        }
        let decls = Rc::new(Decls::scan(&root));
        *last = Some((root, decls.clone()));
        decls
    })
}

impl Decls {
    fn scan(root: &SyntaxNode) -> Decls {
        let mut out = Decls::default();
        for node in root.descendants() {
            match node.kind() {
                SyntaxKind::STRUCT | SyntaxKind::ENUM | SyntaxKind::UNION | SyntaxKind::TYPE_ALIAS | SyntaxKind::TRAIT => {
                    let Some(name) = node.children().find_map(ast::Name::cast) else { continue };
                    let lifetimes = node
                        .children()
                        .find_map(ast::GenericParamList::cast)
                        .is_some_and(|l| l.lifetime_params().next().is_some());
                    out.items.entry(name.text().to_string()).or_default().push(lifetimes);
                }
                SyntaxKind::MACRO_RULES => {
                    let Some(name) = node.children().find_map(ast::Name::cast) else { continue };
                    let written = node.descendants_with_tokens().filter_map(NodeOrToken::into_token);
                    let written = written.filter(|t| t.kind() == SyntaxKind::LIFETIME_IDENT).map(|t| t.text().to_string());
                    let known = out.macros.entry(name.text().to_string()).or_default();
                    for lifetime in written {
                        if !known.contains(&lifetime) {
                            known.push(lifetime);
                        }
                    }
                }
                SyntaxKind::MODULE => {
                    out.modules.extend(node.children().find_map(ast::Name::cast).map(|n| n.text().to_string()));
                }
                SyntaxKind::USE_TREE => {
                    if let Some(tree) = ast::UseTree::cast(node) {
                        out.import(&tree);
                    }
                }
                _ => {}
            }
        }
        out
    }

    fn import(&mut self, tree: &ast::UseTree) {
        if tree.use_tree_list().is_some() || tree.star_token().is_some() {
            return;
        }
        let mut chain: Vec<ast::UseTree> = tree.syntax().ancestors().filter_map(ast::UseTree::cast).collect();
        chain.reverse();
        let mut names: Vec<String> = Vec::new();
        for tree in &chain {
            let mut segments: Vec<String> = Vec::new();
            let mut path = tree.path();
            while let Some(p) = path {
                segments.extend(p.segment().and_then(|s| s.name_ref()).map(|n| n.text().to_string()));
                path = p.qualifier();
            }
            segments.reverse();
            names.extend(segments);
        }
        // `use a::b::{self}` names `b`.
        if names.last().is_some_and(|n| n == "self") {
            names.pop();
        }
        let (Some(first), Some(last)) = (names.first(), names.last()) else { return };
        let imported = match tree.rename() {
            Some(rename) => rename.name().map(|n| n.text().to_string()),
            None => Some(last.clone()),
        };
        if let Some(imported) = imported {
            self.imports.entry(imported).or_default().push((first.clone(), last.clone()));
        }
    }

    /// The lifetimes that the macro `name` writes, if it is one of this file's.
    pub(super) fn lifetimes_written(&self, name: &str) -> Option<&[String]> {
        self.macros.get(name).map(Vec::as_slice)
    }

    /// A type or a trait of this file, by name.
    fn declared(&self, name: &str) -> Option<bool> {
        let found = self.items.get(name)?;
        let first = *found.first()?;
        found.iter().all(|&l| l == first).then_some(first)
    }

    /// The first segment of a path of a `use` names something of this file.
    fn is_local(&self, root: &str) -> bool {
        matches!(root, "crate" | "self" | "super") || self.modules.iter().any(|m| m == root)
    }

    /// What the name says: it is a type or a trait of the file, or it is std's.
    fn by_name(&self, name: &str) -> Option<bool> {
        let Some(imports) = self.imports.get(name) else {
            return if self.items.contains_key(name) { self.declared(name) } else { prelude(name).then_some(false) };
        };
        // A name that is both declared and imported from elsewhere isn't known.
        let mut answers = imports.iter().map(|(root, last)| if self.is_local(root) { self.declared(last) } else { std_name(root, last) });
        let first = answers.next()??;
        (answers.all(|a| a == Some(first)) && (!self.items.contains_key(name) || imports.iter().all(|(root, _)| self.is_local(root))))
            .then_some(first)
    }
}

/// Does the type or trait that `path` names have lifetime parameters that the path leaves out? `None` is that this doesn't
/// know.
pub(super) fn hides(path: &ast::Path, scope: &Scope) -> Option<bool> {
    let mut segments = Vec::new();
    let mut next = Some(path.clone());
    while let Some(p) = next {
        let segment = p.segment()?;
        // `<T as Trait>::Name` is an associated type, which hides nothing.
        if segment.type_anchor().is_some() {
            return Some(false);
        }
        segments.push((segment.name_ref()?.text().to_string(), segment));
        next = p.qualifier();
    }
    segments.reverse();
    let (last_name, last) = segments.last()?;
    if last.generic_arg_list().is_some_and(|l| l.lifetime_args().next().is_some()) || last.parenthesized_arg_list().is_some() {
        return Some(false);
    }
    let first = &segments.first()?.0;
    if first == "Self" || scope.generics.contains(first) {
        return Some(false);
    }
    if segments.len() == 1 {
        return scope.decls.by_name(first);
    }
    if scope.decls.is_local(first) {
        return scope.decls.declared(last_name);
    }
    let from_std = |root: &str| matches!(root, "std" | "core" | "alloc");
    let imported_from_std = scope.decls.imports.get(first).is_some_and(|i| i.iter().all(|(root, last)| from_std(root) && last == first));
    if from_std(first) || imported_from_std {
        return std_name("std", last_name);
    }
    None
}

/// What std's `name` is, when its path has `root` first.
fn std_name(root: &str, name: &str) -> Option<bool> {
    if !matches!(root, "std" | "core" | "alloc") {
        return None;
    }
    // Types and traits of std with no lifetime parameters.
    const WITHOUT: &[&str] = &[
        "String", "Vec", "Option", "Result", "Box", "Rc", "Arc", "HashMap", "HashSet", "BTreeMap", "BTreeSet", "VecDeque", "BinaryHeap",
        "LinkedList", "Cell", "RefCell", "Mutex", "RwLock", "PathBuf", "OsString", "CString", "Duration", "Instant", "SystemTime", "Ordering",
        "PhantomData", "Pin", "NonNull", "Weak", "Infallible", "Range", "RangeInclusive", "RangeFrom", "RangeTo", "Wrapping", "Reverse",
        "OnceCell", "OnceLock", "Error", "Iterator", "IntoIterator", "DoubleEndedIterator", "ExactSizeIterator", "Display", "Debug", "Clone",
        "Copy", "Send", "Sync", "Sized", "Unpin", "Default", "Eq", "PartialEq", "Ord", "PartialOrd", "Hash", "Hasher", "Into", "From", "TryFrom",
        "TryInto", "AsRef", "AsMut", "ToString", "ToOwned", "Borrow", "BorrowMut", "Future", "Drop", "Deref", "DerefMut", "Any", "Extend",
        "FromIterator", "Sum", "Product", "Add", "Sub", "Mul", "Div", "Neg", "Not", "Index", "IndexMut", "Read", "Write", "BufRead", "Seek",
        "FromStr", "Fn", "FnMut", "FnOnce",
    ];
    // Types of std that have one.
    const WITH: &[&str] = &[
        "Formatter", "Ref", "RefMut", "Cow", "Chars", "CharIndices", "Lines", "MutexGuard", "RwLockReadGuard", "RwLockWriteGuard", "Arguments",
        "Drain",
    ];
    if WITHOUT.contains(&name) || is_primitive(name) {
        Some(false)
    } else {
        WITH.contains(&name).then_some(true)
    }
}

fn is_primitive(name: &str) -> bool {
    matches!(
        name,
        "bool" | "char" | "str" | "f32" | "f64" | "i8" | "i16" | "i32" | "i64" | "i128" | "isize" | "u8" | "u16" | "u32" | "u64" | "u128" | "usize"
    )
}

/// What a file has without importing it, and has no lifetime parameters.
fn prelude(name: &str) -> bool {
    is_primitive(name)
        || matches!(
            name,
            "String"
                | "Vec"
                | "Option"
                | "Result"
                | "Box"
                | "Iterator"
                | "IntoIterator"
                | "DoubleEndedIterator"
                | "ExactSizeIterator"
                | "Extend"
                | "FromIterator"
                | "Clone"
                | "Copy"
                | "Send"
                | "Sync"
                | "Sized"
                | "Unpin"
                | "Default"
                | "Eq"
                | "PartialEq"
                | "Ord"
                | "PartialOrd"
                | "Into"
                | "From"
                | "TryFrom"
                | "TryInto"
                | "AsRef"
                | "AsMut"
                | "ToString"
                | "ToOwned"
                | "Drop"
                | "Fn"
                | "FnMut"
                | "FnOnce"
        )
}
