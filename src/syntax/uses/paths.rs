//! Which paths name one item. clippy looks a configured path up in the crates' modules, and a path in the code names
//! the item it resolves to: `std::vec::Vec::new` and `alloc::vec::Vec::new` are one function, and so are
//! `std::collections::HashMap::new` and `std::collections::hash_map::HashMap::new`. This puts both in one form.

/// The modules of `core`: a path of `core::` is valid when its second segment is one of these.
const CORE: &[&str] = &[
    "alloc",
    "any",
    "arch",
    "array",
    "ascii",
    "assert_matches",
    "async_iter",
    "autodiff",
    "borrow",
    "bstr",
    "cell",
    "char",
    "clone",
    "cmp",
    "convert",
    "default",
    "error",
    "f32",
    "f64",
    "ffi",
    "fmt",
    "future",
    "hash",
    "hint",
    "i8",
    "i16",
    "i32",
    "i64",
    "i128",
    "intrinsics",
    "isize",
    "iter",
    "marker",
    "mem",
    "net",
    "num",
    "ops",
    "option",
    "panic",
    "pat",
    "pin",
    "prelude",
    "primitive",
    "ptr",
    "random",
    "range",
    "result",
    "simd",
    "slice",
    "str",
    "sync",
    "task",
    "time",
    "u8",
    "u16",
    "u32",
    "u64",
    "u128",
    "usize",
    "unsafe_binder",
];

/// The modules of `alloc`.
const ALLOC: &[&str] =
    &["alloc", "borrow", "boxed", "bstr", "collections", "ffi", "fmt", "rc", "slice", "str", "string", "sync", "task", "vec"];

/// The collections that `std::collections` re-exports from a module of their own: `(module, type)`.
const COLLECTIONS: &[(&str, &str)] = &[
    ("hash_map", "HashMap"),
    ("hash_set", "HashSet"),
    ("btree_map", "BTreeMap"),
    ("btree_set", "BTreeSet"),
    ("binary_heap", "BinaryHeap"),
    ("vec_deque", "VecDeque"),
    ("linked_list", "LinkedList"),
];

/// The primitive types, which a path may start with.
const PRIMITIVES: &[&str] =
    &["bool", "char", "str", "u8", "u16", "u32", "u64", "u128", "usize", "i8", "i16", "i32", "i64", "i128", "isize", "f32", "f64"];

/// The path `path` is in its one form: `core` and `alloc` as `std`, and a collection in `std::collections` directly.
/// A path that no such module can have, such as `core::vec::Vec`, is `None`: clippy finds nothing for it.
pub(super) fn canonical<S: AsRef<str>>(path: &[S]) -> Option<Vec<String>> {
    let mut out: Vec<String> = path.iter().map(|s| s.as_ref().to_string()).collect();
    let module = out.get(1).map(String::as_str);
    match (out.first()?.as_str(), module) {
        ("core", Some(m)) if CORE.contains(&m) => out[0] = "std".to_string(),
        ("alloc", Some(m)) if ALLOC.contains(&m) => out[0] = "std".to_string(),
        ("core" | "alloc", _) => return None,
        _ => {}
    }
    if out.len() > 3
        && out[0] == "std"
        && out[1] == "collections"
        && COLLECTIONS.iter().any(|&(module, ty)| out[2] == module && out[3] == ty)
    {
        out.remove(2);
    }
    Some(out)
}

/// Is `name` the name of a primitive type?
pub(super) fn is_primitive(name: &str) -> bool {
    PRIMITIVES.contains(&name)
}

#[cfg(test)]
mod tests {
    use super::canonical;

    #[test]
    fn the_crates_of_std_are_one() {
        assert_eq!(canonical(&["alloc", "vec", "Vec", "new"]), canonical(&["std", "vec", "Vec", "new"]));
        assert_eq!(canonical(&["core", "time", "Duration", "from_secs"]), canonical(&["std", "time", "Duration", "from_secs"]));
        assert_eq!(canonical(&["std", "collections", "hash_map", "HashMap", "new"]), canonical(&["std", "collections", "HashMap", "new"]));
        assert_eq!(canonical(&["alloc", "collections", "btree_map", "BTreeMap", "new"]).unwrap()[2], "BTreeMap");
    }

    #[test]
    fn a_module_that_a_crate_lacks_is_no_path() {
        assert_eq!(canonical(&["core", "vec", "Vec", "new"]), None);
        assert_eq!(canonical(&["alloc", "time", "Instant"]), None);
        assert_eq!(canonical(&["std", "anything"]).map(|p| p.len()), Some(2));
        assert_eq!(canonical(&["tokio", "spawn"]).unwrap(), ["tokio", "spawn"]);
    }
}
