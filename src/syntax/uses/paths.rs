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

/// Are the configured path `entry` and `path` one item's?
pub(super) fn same(entry: &str, path: &[String]) -> bool {
    let entry = canonical(&entry.split("::").collect::<Vec<_>>());
    entry.is_some() && entry == canonical(path)
}

/// The modules at the root of std that are those of `core` themselves, and those that are `alloc`'s. The others are std's own.
const SHARED: &[(&str, &[&str])] = &[
    (
        "core",
        &[
            "any", "array", "cell", "char", "clone", "cmp", "convert", "default", "future", "hint", "iter", "marker", "mem", "ops",
            "option", "pin", "ptr", "result",
        ],
    ),
    ("alloc", &["borrow", "boxed", "fmt", "rc", "slice", "str", "string", "vec"]),
];

/// Are the configured path `entry` and `path`, which may be modules, one item's?
pub(super) fn same_import(entry: &str, path: &[String]) -> bool {
    let entry: Vec<&str> = entry.split("::").collect();
    let home = |root: &str, module: &str| {
        let of = SHARED.iter().find(|(_, modules)| modules.contains(&module));
        if root == "std" { of.map_or("std", |(root, _)| root).to_string() } else { root.to_string() }
    };
    if let ([a, module], [b, _]) = (entry.as_slice(), path)
        && home(a, module) != home(b, module)
    {
        return false;
    }
    canonical(&entry).is_some_and(|e| Some(e) == canonical(path))
}

/// Structs and enums of std, by module, and whether every one has something to drop: what is known not to be a trait or an alias.
const TYPES: &[(&str, &[&str], bool)] = &[
    ("boxed", &["Box"], true),
    ("cell", &["Cell", "OnceCell", "RefCell", "UnsafeCell"], false),
    ("collections", &["BTreeMap", "BTreeSet", "BinaryHeap", "HashMap", "HashSet", "LinkedList", "VecDeque"], true),
    ("ffi", &["CStr", "OsStr"], false),
    ("ffi", &["CString", "OsString"], true),
    ("fs", &["File"], true),
    ("fs", &["OpenOptions", "Permissions"], false),
    ("io", &["Error"], false),
    ("net", &["IpAddr", "Ipv4Addr", "Ipv6Addr", "SocketAddr"], false),
    ("net", &["TcpListener", "TcpStream", "UdpSocket"], true),
    ("ops", &["Range", "RangeFrom", "RangeFull", "RangeInclusive", "RangeTo", "RangeToInclusive"], false),
    ("option", &["Option"], false),
    ("path", &["Path"], false),
    ("path", &["PathBuf"], true),
    ("process", &["Command"], true),
    ("rc", &["Rc"], true),
    ("result", &["Result"], false),
    ("string", &["String"], true),
    ("sync", &["Arc"], true),
    ("sync", &["Barrier", "Condvar", "Mutex", "Once", "OnceLock", "RwLock"], false),
    ("time", &["Duration", "Instant", "SystemTime"], false),
    ("vec", &["Vec"], true),
];

/// Is `path`, in its one form, a struct or an enum of std's that is known here?
pub(super) fn is_std_type(path: &[String]) -> bool {
    std_type(path).is_some()
}

/// Is `path` a type of std's whose every value has something to drop?
pub(super) fn has_drop(path: &[String]) -> bool {
    canonical(path).as_deref().and_then(std_type).unwrap_or(false)
}

fn std_type(path: &[String]) -> Option<bool> {
    let [root, module, name] = path else { return None };
    let found = TYPES.iter().find(|(m, names, _)| m == module && names.contains(&name.as_str()))?;
    (root == "std").then_some(found.2)
}

/// Is `name` the name of a primitive type?
pub(super) fn is_primitive(name: &str) -> bool {
    PRIMITIVES.contains(&name)
}

#[cfg(test)]
mod tests {
    use super::{canonical, same_import};

    #[test]
    fn the_crates_of_std_are_one() {
        assert_eq!(canonical(&["alloc", "vec", "Vec", "new"]), canonical(&["std", "vec", "Vec", "new"]));
        assert_eq!(canonical(&["core", "time", "Duration", "from_secs"]), canonical(&["std", "time", "Duration", "from_secs"]));
        assert_eq!(canonical(&["std", "collections", "hash_map", "HashMap", "new"]), canonical(&["std", "collections", "HashMap", "new"]));
        assert_eq!(canonical(&["alloc", "collections", "btree_map", "BTreeMap", "new"]).unwrap()[2], "BTreeMap");
    }

    #[test]
    fn a_module_of_std_s_own_is_not_core_s() {
        let same = |a: &str, b: &str| same_import(a, &b.split("::").map(String::from).collect::<Vec<_>>());
        assert!(same("std::fmt", "alloc::fmt") && same("core::mem", "std::mem") && same("std::sync::atomic", "core::sync::atomic"));
        assert!(!same("std::fmt", "core::fmt") && !same("std::sync", "core::sync") && !same("core::time", "std::time"));
    }

    #[test]
    fn a_module_that_a_crate_lacks_is_no_path() {
        assert_eq!(canonical(&["core", "vec", "Vec", "new"]), None);
        assert_eq!(canonical(&["alloc", "time", "Instant"]), None);
        assert_eq!(canonical(&["std", "anything"]).map(|p| p.len()), Some(2));
        assert_eq!(canonical(&["tokio", "spawn"]).unwrap(), ["tokio", "spawn"]);
    }
}
