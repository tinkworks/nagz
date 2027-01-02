//! The items of std that the lints of `src/syntax/` look for by what they are, and every way std spells each.

use super::scope::Name;

/// An item of std that a lint asks about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Std {
    Eq,
    PartialEq,
    ToString,
    String,
    Box,
    Vec,
    Option,
    Result,
    Rc,
    Arc,
    Cow,
    CString,
    Mutex,
    OsString,
    PathBuf,
    LinkedList,
    HashMap,
    HashSet,
    VecDeque,
    BTreeMap,
    BTreeSet,
    BinaryHeap,
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
    AddAssign,
    SubAssign,
    MulAssign,
    DivAssign,
    RemAssign,
    BitAndAssign,
    BitOrAssign,
    BitXorAssign,
    ShlAssign,
    ShrAssign,
    PartialOrd,
    Ord,
    Hash,
    Borrow,
    From,
    Into,
    TryFrom,
    Future,
    Infallible,
    Display,
    Drop,
    Debug,
}

/// The paths of each, after the crate's name: the first is where it is defined or the one its prelude gives.
const TABLE: &[(Std, &[&str], bool)] = &[
    (Std::Eq, &["cmp::Eq"], true),
    (Std::PartialEq, &["cmp::PartialEq"], true),
    (Std::ToString, &["string::ToString"], true),
    (Std::String, &["string::String"], true),
    (Std::Box, &["boxed::Box"], true),
    (Std::Vec, &["vec::Vec"], true),
    (Std::Option, &["option::Option"], true),
    (Std::Result, &["result::Result"], true),
    (Std::Rc, &["rc::Rc"], false),
    (Std::Arc, &["sync::Arc"], false),
    (Std::Cow, &["borrow::Cow"], false),
    (Std::CString, &["ffi::CString"], false),
    (Std::Mutex, &["sync::Mutex", "sync::poison::Mutex"], false),
    (Std::OsString, &["ffi::OsString"], false),
    (Std::PathBuf, &["path::PathBuf"], false),
    (Std::LinkedList, &["collections::LinkedList", "collections::linked_list::LinkedList"], false),
    (Std::HashMap, &["collections::HashMap", "collections::hash_map::HashMap"], false),
    (Std::HashSet, &["collections::HashSet", "collections::hash_set::HashSet"], false),
    (Std::VecDeque, &["collections::VecDeque", "collections::vec_deque::VecDeque"], false),
    (Std::BTreeMap, &["collections::BTreeMap", "collections::btree_map::BTreeMap"], false),
    (Std::BTreeSet, &["collections::BTreeSet", "collections::btree_set::BTreeSet"], false),
    (Std::BinaryHeap, &["collections::BinaryHeap", "collections::binary_heap::BinaryHeap"], false),
    (Std::Add, &["ops::Add"], false),
    (Std::Sub, &["ops::Sub"], false),
    (Std::Mul, &["ops::Mul"], false),
    (Std::Div, &["ops::Div"], false),
    (Std::Rem, &["ops::Rem"], false),
    (Std::BitAnd, &["ops::BitAnd"], false),
    (Std::BitOr, &["ops::BitOr"], false),
    (Std::BitXor, &["ops::BitXor"], false),
    (Std::Shl, &["ops::Shl"], false),
    (Std::Shr, &["ops::Shr"], false),
    (Std::AddAssign, &["ops::AddAssign"], false),
    (Std::SubAssign, &["ops::SubAssign"], false),
    (Std::MulAssign, &["ops::MulAssign"], false),
    (Std::DivAssign, &["ops::DivAssign"], false),
    (Std::RemAssign, &["ops::RemAssign"], false),
    (Std::BitAndAssign, &["ops::BitAndAssign"], false),
    (Std::BitOrAssign, &["ops::BitOrAssign"], false),
    (Std::BitXorAssign, &["ops::BitXorAssign"], false),
    (Std::ShlAssign, &["ops::ShlAssign"], false),
    (Std::ShrAssign, &["ops::ShrAssign"], false),
    (Std::PartialOrd, &["cmp::PartialOrd"], true),
    (Std::Ord, &["cmp::Ord"], true),
    (Std::Hash, &["hash::Hash"], false),
    (Std::Borrow, &["borrow::Borrow"], false),
    (Std::From, &["convert::From"], true),
    (Std::Into, &["convert::Into"], true),
    // The two that a later edition's prelude has: code of an earlier one doesn't compile with the bare name.
    (Std::TryFrom, &["convert::TryFrom"], true),
    (Std::Future, &["future::Future"], true),
    (Std::Infallible, &["convert::Infallible"], false),
    (Std::Display, &["fmt::Display"], false),
    (Std::Drop, &["ops::Drop"], true),
    (Std::Debug, &["fmt::Debug"], false),
];

/// std, and the two crates it is made of that have the same items.
fn is_std_crate(name: &str) -> bool {
    matches!(name, "std" | "core" | "alloc")
}

/// The item of std that `path`, from the crate's name, is.
fn item_at(path: &[String]) -> Option<Std> {
    let (krate, rest) = path.split_first()?;
    if !is_std_crate(krate) {
        return None;
    }
    let rest = rest.join("::");
    TABLE.iter().find(|(_, paths, _)| paths.contains(&rest.as_str())).map(|(item, _, _)| *item)
}

/// Whether std has an item at `path`, from the crate's name, among those that are asked about.
pub(super) fn exists(path: &[String]) -> bool {
    item_at(path).is_some()
}

/// Whether std has a module at `path`, from the crate's name, with an item that is asked about.
pub(super) fn has_items(path: &[String]) -> bool {
    let Some((krate, rest)) = path.split_first() else { return false };
    let rest = rest.join("::");
    is_std_crate(krate) && TABLE.iter().any(|(_, paths, _)| paths.iter().any(|p| p.rsplit_once("::").is_some_and(|(m, _)| m == rest)))
}

/// Where the prelude's name `name` leads, from the crate's name.
pub(super) fn prelude(name: &str) -> Option<Vec<String>> {
    let (_, paths, _) = TABLE.iter().find(|(_, paths, in_prelude)| *in_prelude && paths[0].ends_with(&format!("::{name}")))?;
    Some(["std"].into_iter().chain(paths[0].split("::")).map(ToString::to_string).collect())
}

/// The item of std that `name` is, when it is one that is asked about.
pub(crate) fn which(name: &Name) -> Option<Std> {
    match name {
        Name::Foreign(path) => item_at(path),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_spelling_is_one_item() {
        let path = |p: &str| p.split("::").map(ToString::to_string).collect::<Vec<_>>();
        assert_eq!(item_at(&path("std::collections::hash_map::HashMap")), Some(Std::HashMap));
        assert_eq!(item_at(&path("alloc::vec::Vec")), Some(Std::Vec));
        assert_eq!(item_at(&path("serde::vec::Vec")), None);
        assert!(has_items(&path("core::collections::hash_map")) && has_items(&path("std::vec")));
        assert!(!has_items(&path("std")) && !has_items(&path("std::vec::Vec")) && !has_items(&path("serde::vec")));
        assert_eq!(prelude("ToString"), Some(path("std::string::ToString")));
        assert_eq!(prelude("Add"), None);
        assert_eq!(prelude("Rc"), None);
    }
}
