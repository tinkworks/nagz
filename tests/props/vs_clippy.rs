//! Generated crates, linted by nagz and by real clippy (the toolchain of `rust-toolchain.toml`): the findings must be
//! the same, by lint, file and line, except where nagz is known to differ.

use crate::Scratch;
use crate::model::{self, Tree};
use nagz::{Cache, Config, Level, Lint, lint_tree};
use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;
use tear_pbt::prelude::*;

/// A finding: file, line, lint.
type Found = (String, u32, String);

/// Which way an excused difference goes.
#[derive(Clone, Copy, PartialEq)]
enum Way {
    /// nagz is silent where clippy is not.
    NagzSilent,
    /// nagz reports what clippy doesn't.
    NagzExtra,
    Either,
}

/// A known difference: the tag of the construct that causes it, the lints it excuses (none listed: any lint), the
/// direction it excuses, and where it is written down.
struct Known {
    tag: &'static str,
    lints: &'static [&'static str],
    way: Way,
    note: &'static str,
}

const STYLE: &[&str] = &[
    "clippy::disallowed_methods",
    "clippy::byte_char_slices",
    "clippy::missing_safety_doc",
    "clippy::needless_range_loop",
    "clippy::needless_return",
    "clippy::redundant_field_names",
    "clippy::doc_lazy_continuation",
    "clippy::doc_overindented_list_items",
    "clippy::init_numbered_fields",
    "clippy::legacy_numeric_constants",
];
const COMPLEXITY: &[&str] = &[
    "clippy::needless_bool",
    "clippy::too_many_arguments",
    "clippy::type_complexity",
    "clippy::borrowed_box",
    "clippy::double_comparisons",
    "clippy::extra_unused_lifetimes",
    "clippy::needless_lifetimes",
];
const SUSPICIOUS: &[&str] = &[
    "clippy::duplicate_mod",
    "clippy::ineffective_open_options",
    "clippy::permissions_set_readonly_false",
    "clippy::suspicious_open_options",
    "clippy::doc_nested_refdefs",
    "clippy::empty_docs",
];
const RESTRICTION: &[&str] = &[
    "clippy::cognitive_complexity",
    "clippy::dbg_macro",
    "clippy::exit",
    "clippy::todo",
    "clippy::undocumented_unsafe_blocks",
    "clippy::unwrap_used",
];
/// `clippy::all` holds these groups (the ported lints of `correctness` and `perf` are none).
const ALL: &[&str] = &[
    "clippy::disallowed_methods",
    "clippy::ineffective_open_options",
    "clippy::nonsensical_open_options",
    "clippy::permissions_set_readonly_false",
    "clippy::suspicious_open_options",
    "clippy::byte_char_slices",
    "clippy::missing_safety_doc",
    "clippy::needless_range_loop",
    "clippy::needless_return",
    "clippy::redundant_field_names",
    "clippy::needless_bool",
    "clippy::too_many_arguments",
    "clippy::type_complexity",
    "clippy::duplicate_mod",
    "clippy::doc_lazy_continuation",
    "clippy::doc_overindented_list_items",
    "clippy::init_numbered_fields",
    "clippy::legacy_numeric_constants",
    "clippy::borrowed_box",
    "clippy::double_comparisons",
    "clippy::extra_unused_lifetimes",
    "clippy::needless_lifetimes",
    "clippy::doc_nested_refdefs",
    "clippy::empty_docs",
];

/// Where nagz and clippy are known to differ: a difference passes when a tag of its line is an entry that excuses its
/// lint and its direction, and every other difference fails. The smallest crate of each entry is in `pinned`, and an
/// entry whose difference is gone fails the test, so the list can only shrink.
const KNOWN: &[Known] = &[
    Known {
        tag: "safety:macro-writes-fn",
        lints: &["clippy::missing_safety_doc", "unsafe_code"],
        way: Way::NagzSilent,
        note: "Lint::gap: an item (or unsafe code) that a macro writes",
    },
    Known {
        tag: "return:in-closure",
        lints: &["clippy::needless_return"],
        way: Way::NagzSilent,
        note: "Lint::gap: a `return` that ends a closure",
    },
    Known {
        tag: "unwrap:user-type",
        lints: &["clippy::unwrap_used"],
        way: Way::NagzExtra,
        note: "Lint::gap: an `unwrap` that isn't Option's or Result's",
    },
    Known {
        tag: "unwrap:gen-ident",
        lints: &[],
        way: Way::NagzSilent,
        note: "#42 (2): nagz parses every file as edition 2024, where `gen` is a keyword, and lints nothing in the function",
    },
    Known {
        tag: "self:pub-method",
        lints: &["clippy::unused_self"],
        way: Way::NagzSilent,
        note: "Lint::gap: whether a `pub` method of a `pub` type is exported (a type of another file than its `mod`'s)",
    },
    Known {
        tag: "map-unwrap-or:unsettled",
        lints: &["clippy::map_unwrap_or"],
        way: Way::NagzSilent,
        note: "Lint::gap: a receiver that the syntax doesn't settle is an Option or a Result",
    },
    Known {
        tag: "same-priority:all",
        lints: ALL,
        way: Way::Either,
        note: "#42 (3): a group and a lint at one priority: cargo applies them by name, backwards",
    },
    Known { tag: "same-priority:style", lints: STYLE, way: Way::Either, note: "#42 (3), as above" },
    Known { tag: "same-priority:complexity", lints: COMPLEXITY, way: Way::Either, note: "#42 (3), as above" },
    Known { tag: "same-priority:suspicious", lints: SUSPICIOUS, way: Way::Either, note: "#42 (3), as above" },
    Known { tag: "same-priority:restriction", lints: RESTRICTION, way: Way::Either, note: "#42 (3), as above" },
    Known {
        tag: "cfg-attr-other",
        lints: &[],
        way: Way::Either,
        note: "#42 (4): a `cfg_attr` that turns a lint on under a condition about a feature or the platform is not read",
    },
    Known {
        tag: "cfg-attr-test",
        lints: &["clippy::duplicated_attributes", "clippy::blanket_clippy_restriction_lints"],
        way: Way::NagzSilent,
        note: "Lint::gap: an attribute that a `cfg_attr(test, ..)` gives, which clippy sees in the test build: one that repeats another, or `restriction` as a group",
    },
    Known {
        tag: "mod-attr-and-inner",
        lints: &["clippy::duplicated_attributes", "clippy::blanket_clippy_restriction_lints"],
        way: Way::Either,
        note: "Lint::gap: an `#![..]` of a module's file against an attribute on its `mod` declaration, in another file",
    },
    Known {
        tag: "cfg-attr-test-raises",
        lints: &["clippy::blanket_clippy_restriction_lints"],
        way: Way::NagzSilent,
        note: "Lint::gap: a `cfg_attr(test, warn(clippy::restriction))`, which clippy reads in the test build",
    },
    Known {
        tag: "glob-in-module",
        lints: &[
            "clippy::borrowed_box",
            "clippy::linkedlist",
            "clippy::needless_lifetimes",
            "clippy::elidable_lifetime_names",
            "clippy::extra_unused_lifetimes",
            "clippy::init_numbered_fields",
            "clippy::legacy_numeric_constants",
        ],
        way: Way::NagzSilent,
        note: "Lint::gap: a name that a glob of another file may give is not taken for std's or the file's own",
    },
    Known {
        tag: "cfg-target",
        lints: &[
            "clippy::borrowed_box",
            "clippy::linkedlist",
            "clippy::init_numbered_fields",
            "clippy::pub_underscore_fields",
            "clippy::no_mangle_with_rust_abi",
            "clippy::similar_names",
            "clippy::many_single_char_names",
        ],
        way: Way::NagzSilent,
        note: "Lint::gap: code under a `cfg` that the target decides (`unix`, `windows`, `target_*`) isn't reported, as nagz can't know the target",
    },
    Known {
        tag: "import",
        lints: &["clippy::wildcard_imports", "clippy::enum_glob_use"],
        way: Way::NagzSilent,
        note: "Lint::gap: a glob of a module in another file, or what it gives, isn't known",
    },
    Known { tag: "cfg-off", lints: &[], way: Way::Either, note: "#42 (7), the README's known limit: nagz evaluates no `cfg`" },
];

/// Writes `files` as a crate, and what clippy and nagz report for it.
fn compare(files: &std::collections::BTreeMap<String, String>) -> Result<(BTreeSet<Found>, BTreeSet<Found>), String> {
    let dir = Scratch::new("clippy");
    dir.write(files);
    let toolchain =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("rust-toolchain.toml")).expect("rust-toolchain.toml");
    std::fs::write(dir.0.join("rust-toolchain.toml"), toolchain).expect("a file");
    let theirs = clippy(&dir.0)?;
    Ok((theirs, nagz(&dir.0)))
}

/// What clippy reports in the crate at `root` for the lints nagz ports; an error that isn't a lint's means the
/// generator wrote a crate that doesn't compile.
fn clippy(root: &Path) -> Result<BTreeSet<Found>, String> {
    let out = Command::new("cargo")
        .args(["clippy", "--all-targets", "--message-format=json", "--quiet", "--offline"])
        .current_dir(root)
        // A lint at deny stops cargo from building what depends on the crate that has it, and clippy then says nothing about
        // those targets. Warnings keep every target in the answer; the level isn't compared.
        .env("RUSTFLAGS", "--cap-lints=warn")
        .env_remove("CARGO_TARGET_DIR")
        // What the caller's environment would add to the crate's own: other flags, and a configuration directory.
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .env_remove("CLIPPY_CONF_DIR")
        .env("CARGO_INCREMENTAL", "0")
        .env("CARGO_PROFILE_DEV_DEBUG", "0")
        .output()
        .map_err(|e| format!("cargo clippy didn't start: {e}"))?;
    let (mut found, mut finished, mut errors) = (BTreeSet::new(), false, Vec::new());
    let ported: BTreeSet<&str> = Lint::ALL.iter().map(|l| l.name()).collect();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let Ok(m) = serde_json::from_str::<serde_json::Value>(line) else { continue };
        match m["reason"].as_str() {
            Some("build-finished") => finished = true,
            Some("compiler-message") => {
                let msg = &m["message"];
                let code = msg["code"]["code"].as_str().unwrap_or("");
                let text = msg["message"].as_str().unwrap_or("");
                let level = msg["level"].as_str().unwrap_or("");
                if ported.contains(code) {
                    let spans = msg["spans"].as_array().cloned().unwrap_or_default();
                    if let Some(s) = spans.iter().find(|s| s["is_primary"] == true) {
                        let file = s["file_name"].as_str().unwrap_or("");
                        found.insert(place(file, u32::try_from(s["line_start"].as_u64().unwrap_or(0)).unwrap_or(0), code));
                    }
                } else if level == "error" && !text.starts_with("aborting due to") && !text.starts_with("could not compile") {
                    // A lint at deny is an error too, with its lint's name as the code.
                    let is_lint = code.starts_with("clippy::") || msg["children"].to_string().contains("#[deny(");
                    if !is_lint {
                        errors.push(msg["rendered"].as_str().unwrap_or(text).to_string());
                    }
                }
            }
            _ => {}
        }
    }
    if !errors.is_empty() || !finished {
        return Err(format!("{}\n{}", errors.join("\n"), String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(found)
}

/// What nagz reports for the crate at `root`.
pub(crate) fn nagz(root: &Path) -> BTreeSet<Found> {
    let report = lint_tree(root, &Config::default(), &mut Cache::default(), 2);
    report
        .findings
        .iter()
        .filter(|(_, f)| f.level > Level::Allow)
        .map(|(path, f)| place(&path.replace('\\', "/"), f.line, f.lint.name()))
        .collect()
}

/// Where a finding is, as the two compare it. `restriction` given as a group outside the crate's own files (the manifest, or
/// the command line) is one finding of the crate: clippy puts it at line 0 or 1 of `clippy.toml` (by its path from the
/// root, however deep), nagz at line 1 of each crate root, of each member. All of those are one place.
fn place(file: &str, line: u32, code: &str) -> Found {
    let config = file == "clippy.toml" || file.ends_with("/clippy.toml");
    if code == "clippy::blanket_clippy_restriction_lints"
        && ((config && line <= 1) || (line == 1 && Path::new(file).extension().is_some_and(|e| e == "rs")))
    {
        return ("(the crate's root)".to_string(), 1, code.to_string());
    }
    (file.to_string(), line, code.to_string())
}

/// The differences with the tags of their lines: `(who has it, finding, tags)`.
fn differences(tree: &Tree, clippy: &BTreeSet<Found>, nagz: &BTreeSet<Found>) -> Vec<(&'static str, Found, Vec<&'static str>)> {
    let only = |who: &'static str, a: &BTreeSet<Found>, b: &BTreeSet<Found>| -> Vec<_> {
        a.difference(b).map(|f| (who, f.clone(), tree.tags_at(&f.0, f.1))).collect()
    };
    let mut all = only("nagz only", nagz, clippy);
    all.extend(only("clippy only", clippy, nagz));
    all
}

const MANIFEST_2021: &str = "[package]\nname = \"p\"\nversion = \"0.0.0\"\nedition = \"2021\"\n";

/// The smallest crate of each difference that #42 holds, by its tag: clippy and nagz must still differ on it, so an entry
/// whose bug is fixed fails the test and goes. The generated crates seldom have a difference alone on a line, so the
/// property can't tell which entry is still needed.
#[expect(clippy::too_many_lines, reason = "one crate for each entry")]
fn pinned() -> Vec<(&'static str, Vec<(&'static str, String)>)> {
    let unwrap = format!("{MANIFEST_2021}[lints.clippy]\nunwrap_used = \"warn\"\n[workspace]\n");
    let tie = |tag: &'static str, group: &str, lint: &str, code: &str| {
        let manifest =
            format!("{MANIFEST_2021}[lints.clippy]\n{lint} = \"warn\"\n{group} = {{ level = \"allow\", priority = 0 }}\n[workspace]\n");
        let mut files = vec![("Cargo.toml", manifest), ("src/lib.rs", code.to_string())];
        if group == "suspicious" {
            files.push(("src/a.rs", "pub fn f() {}\n".to_string()));
        }
        (tag, files)
    };
    let lib = |text: &str| vec![("Cargo.toml", format!("{MANIFEST_2021}[workspace]\n")), ("src/lib.rs", text.to_string())];
    vec![
        ("safety:macro-writes-fn", lib("macro_rules! m {\n    () => {\n        pub unsafe fn g() {}\n    };\n}\nm!();\n")),
        ("return:in-closure", lib("pub fn f() -> u8 {\n    let g = || {\n        return 1;\n    };\n    g()\n}\n")),
        (
            "unwrap:user-type",
            vec![
                ("Cargo.toml", unwrap.clone()),
                ("src/lib.rs", "pub struct S;\nimpl S {\n    pub fn unwrap(&self) -> u8 {\n        0\n    }\n}\npub fn f() -> u8 {\n    S.unwrap()\n}\n".into()),
            ],
        ),
        (
            "unwrap:gen-ident",
            vec![("Cargo.toml", unwrap.clone()), ("src/lib.rs", "pub fn f(gen: Option<u8>) -> u8 {\n    gen.unwrap()\n}\n".into())],
        ),
        (
            "map-unwrap-or:unsettled",
            vec![
                ("Cargo.toml", format!("{MANIFEST_2021}[lints.clippy]\nmap_unwrap_or = \"warn\"\n[workspace]\n")),
                ("src/lib.rs", "pub fn f(v: &[u8]) -> u8 {\n    v.iter().next().map(|x| x + 1).unwrap_or(0)\n}\n".into()),
            ],
        ),
        (
            "self:pub-method",
            vec![
                ("Cargo.toml", format!("{MANIFEST_2021}[lints.clippy]\nunused_self = \"warn\"\n[workspace]\n")),
                ("src/lib.rs", "mod a;\n".into()),
                ("src/a.rs", "pub struct S;\nimpl S {\n    pub fn m(&self) -> u8 {\n        1\n    }\n}\n".into()),
            ],
        ),
        tie("same-priority:all", "all", "needless_return", "pub fn f() -> u8 {\n    return 1;\n}\n"),
        tie("same-priority:style", "style", "needless_return", "pub fn f() -> u8 {\n    return 1;\n}\n"),
        tie("same-priority:complexity", "complexity", "needless_bool", "pub fn f(x: bool) -> bool {\n    if x { true } else { false }\n}\n"),
        tie("same-priority:suspicious", "suspicious", "duplicate_mod", "mod a;\n#[path = \"a.rs\"]\nmod b;\n"),
        tie("same-priority:restriction", "restriction", "unwrap_used", "pub fn f(o: Option<u8>) -> u8 {\n    o.unwrap()\n}\n"),
        (
            "cfg-attr-other",
            vec![
                ("Cargo.toml", format!("{MANIFEST_2021}[workspace]\n")),
                ("src/lib.rs", "#[cfg_attr(unix, warn(clippy::unwrap_used))]\npub fn f(o: Option<u8>) -> u8 {\n    o.unwrap()\n}\n".into()),
            ],
        ),
        (
            "cfg-attr-test",
            vec![
                ("Cargo.toml", format!("{MANIFEST_2021}[workspace]\n")),
                (
                    "src/lib.rs",
                    "#[cfg_attr(test, allow(clippy::byte_char_slices))]\n#[allow(clippy::byte_char_slices)]\npub fn f() {}\n".into(),
                ),
            ],
        ),
        (
            "mod-attr-and-inner",
            vec![
                ("Cargo.toml", format!("{MANIFEST_2021}[workspace]\n")),
                ("src/lib.rs", "#[allow(clippy::byte_char_slices)]\nmod a;\n".into()),
                ("src/a.rs", "#![allow(clippy::byte_char_slices)]\n".into()),
            ],
        ),
        (
            "cfg-attr-test-raises",
            vec![
                ("Cargo.toml", format!("{MANIFEST_2021}[workspace]\n")),
                ("src/lib.rs", "#[cfg_attr(test, warn(clippy::restriction))]\nmod a {}\n".into()),
            ],
        ),
        (
            "glob-in-module",
            vec![
                ("Cargo.toml", format!("{MANIFEST_2021}[lints.clippy]\nborrowed_box = \"warn\"\n[workspace]\n")),
                ("src/lib.rs", "mod a;\npub use self::a::*;\npub fn f(x: &Box<u8>) -> u8 {\n    **x\n}\n".into()),
                ("src/a.rs", "pub fn g() {}\n".into()),
            ],
        ),
        (
            "cfg-target",
            vec![
                ("Cargo.toml", format!("{MANIFEST_2021}[lints.clippy]\nborrowed_box = \"warn\"\n[workspace]\n")),
                ("src/lib.rs", "#[cfg(unix)]\npub fn f(x: &Box<u8>) -> u8 {\n    **x\n}\n".into()),
            ],
        ),
        (
            "import",
            vec![
                ("Cargo.toml", format!("{MANIFEST_2021}[lints.clippy]\nwildcard_imports = \"warn\"\n[workspace]\n")),
                ("src/lib.rs", "mod a;\nuse self::a::*;\npub fn f() -> u8 {\n    g()\n}\n".into()),
                ("src/a.rs", "pub fn g() -> u8 {\n    1\n}\n".into()),
            ],
        ),
        (
            "cfg-off",
            vec![
                ("Cargo.toml", format!("{MANIFEST_2021}[workspace]\n")),
                ("src/lib.rs", "#[cfg(windows)]\nmod x;\n#[path = \"x.rs\"]\nmod a;\n#[path = \"x.rs\"]\nmod b;\n".into()),
                ("src/x.rs", "pub fn f() {}\n".into()),
            ],
        ),
    ]
}

/// Whether an entry of `KNOWN` that a line's tags have excuses this difference (`who` is "nagz only" or "clippy only").
fn excused(tags: &[&str], lint: &str, who: &str) -> bool {
    let way = if who == "nagz only" { Way::NagzExtra } else { Way::NagzSilent };
    KNOWN.iter().any(|k| tags.contains(&k.tag) && (k.lints.is_empty() || k.lints.contains(&lint)) && (k.way == Way::Either || k.way == way))
}

fn render(tree: &Tree) -> String {
    let mut out = String::new();
    for (path, text) in tree.contents() {
        out += &format!("--- {path}\n{text}");
    }
    out
}

/// The failure message of a crate where nagz and clippy differ: the differences, then the crate.
fn check(case: &model::Case) -> Result<(), String> {
    let tree = case.write();
    let (theirs, ours) =
        compare(&tree.contents()).map_err(|e| format!("GENERATOR ERROR: the crate doesn't compile:\n{e}\n{}", render(&tree)))?;
    let new: Vec<_> =
        differences(&tree, &theirs, &ours).into_iter().filter(|(who, (_, _, lint), tags)| !excused(tags, lint, who)).collect();
    if new.is_empty() {
        return Ok(());
    }
    let list: String =
        new.iter().map(|(who, (file, line, lint), tags)| format!("  {who}: {lint} at {file}:{line} ({})\n", tags.join(", "))).collect();
    Err(format!("nagz and clippy differ:\n{list}{}", render(&tree)))
}

#[test]
fn nagz_finds_what_clippy_finds() {
    tuned!(
        property(model::case(2), |_cx, case: model::Case| {
            if let Err(e) = check(&case) {
                panic!("{e}");
            }
        }),
        8,
        1000,
        20_261_220
    )
    .max_shrink_trials(400)
    .check();
}

/// What clippy and nagz report on each pinned crate, as `(file, line, lint)`.
type Expected = &'static [(&'static str, u32, &'static str)];

#[rustfmt::skip]
const EXPECTED: &[(&str, Expected, Expected)] = &[
    ("safety:macro-writes-fn", &[("src/lib.rs", 3, "clippy::missing_safety_doc")], &[]),
    ("return:in-closure", &[("src/lib.rs", 3, "clippy::needless_return")], &[]),
    ("unwrap:user-type", &[], &[("src/lib.rs", 8, "clippy::unwrap_used")]),
    ("unwrap:gen-ident", &[("src/lib.rs", 2, "clippy::unwrap_used")], &[]),
    ("map-unwrap-or:unsettled", &[("src/lib.rs", 2, "clippy::map_unwrap_or")], &[]),
    ("self:pub-method", &[("src/a.rs", 3, "clippy::unused_self")], &[]),
    ("same-priority:all", &[], &[("src/lib.rs", 2, "clippy::needless_return")]),
    ("same-priority:style", &[("Cargo.toml", 7, "clippy::lint_groups_priority"), ("src/lib.rs", 2, "clippy::needless_return")], &[("Cargo.toml", 7, "clippy::lint_groups_priority")]),
    ("same-priority:complexity", &[("Cargo.toml", 7, "clippy::lint_groups_priority")], &[("Cargo.toml", 7, "clippy::lint_groups_priority"), ("src/lib.rs", 2, "clippy::needless_bool")]),
    ("same-priority:suspicious", &[("Cargo.toml", 7, "clippy::lint_groups_priority"), ("src/lib.rs", 1, "clippy::duplicate_mod")], &[("Cargo.toml", 7, "clippy::lint_groups_priority")]),
    ("same-priority:restriction", &[("Cargo.toml", 7, "clippy::lint_groups_priority")], &[("Cargo.toml", 7, "clippy::lint_groups_priority"), ("src/lib.rs", 2, "clippy::unwrap_used")]),
    ("cfg-attr-other", &[("src/lib.rs", 3, "clippy::unwrap_used")], &[]),
    ("cfg-attr-test", &[("src/lib.rs", 2, "clippy::duplicated_attributes")], &[]),
    ("mod-attr-and-inner", &[("src/a.rs", 1, "clippy::duplicated_attributes")], &[]),
    ("cfg-attr-test-raises", &[("(the crate's root)", 1, "clippy::blanket_clippy_restriction_lints")], &[]),
    ("glob-in-module", &[("src/lib.rs", 3, "clippy::borrowed_box")], &[]),
    ("cfg-target", &[("src/lib.rs", 2, "clippy::borrowed_box")], &[]),
    ("import", &[("src/lib.rs", 2, "clippy::wildcard_imports")], &[]),
    ("cfg-off", &[("src/lib.rs", 3, "clippy::duplicate_mod")], &[("src/lib.rs", 1, "clippy::duplicate_mod")]),
];

fn found(of: Expected) -> BTreeSet<Found> {
    of.iter().map(|(file, line, lint)| (file.to_string(), *line, lint.to_string())).collect()
}

#[test]
fn known_differences_still_happen() {
    let pinned = pinned();
    for Known { tag, .. } in KNOWN {
        assert!(pinned.iter().any(|(t, _)| t == tag), "{tag} is in KNOWN and has no crate in `pinned`");
    }
    for (tag, files) in pinned {
        let known = KNOWN.iter().find(|k| k.tag == tag).unwrap_or_else(|| panic!("{tag} is pinned and not in KNOWN"));
        let (_, clippy, nagz) = EXPECTED.iter().find(|(t, ..)| *t == tag).unwrap_or_else(|| panic!("{tag} has no entry in EXPECTED"));
        let files = files.into_iter().map(|(path, text)| (path.to_string(), text)).collect();
        let (theirs, ours) = compare(&files).unwrap_or_else(|e| panic!("the pinned crate of {tag} doesn't compile:\n{e}"));
        assert!(
            theirs == found(clippy) && ours == found(nagz),
            "{tag} ({}): the pinned crate should give clippy {clippy:?} and nagz {nagz:?}, and gives clippy {theirs:?} and nagz {ours:?}. If nagz now agrees with clippy, the bug is fixed: remove the entry from KNOWN, `pinned` and EXPECTED",
            known.note
        );
    }
}
