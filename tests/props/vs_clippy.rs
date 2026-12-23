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
pub(crate) type Found = (String, u32, String);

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
        tag: "index:inferred",
        lints: &["clippy::indexing_slicing"],
        way: Way::NagzSilent,
        note: "Lint::gap: a receiver whose type has to be inferred",
    },
    Known {
        tag: "cfg-attr-other",
        lints: &[
            "clippy::allow_attributes",
            "clippy::allow_attributes_without_reason",
            "clippy::blanket_clippy_restriction_lints",
            "clippy::duplicated_attributes",
            "clippy::mixed_attributes_style",
            "clippy::useless_attribute",
        ],
        way: Way::NagzSilent,
        note: "Lint::gap: an attribute in a `cfg_attr` that a feature or a target decides, which is not looked at itself",
    },
    Known {
        tag: "cfg-attr-on-item",
        lints: &[
            "clippy::non_minimal_cfg",
            "clippy::duplicated_attributes",
            "clippy::allow_attributes",
            "clippy::allow_attributes_without_reason",
        ],
        way: Way::NagzExtra,
        note: "found by #143 (seeds 1 to 5 and 20261220 at 300 cases): clippy reads these lints before it expands a `cfg_attr`, so a level or an attribute that a `cfg_attr` on an item sets (not one on the crate) doesn't reach them; nagz counts it",
    },
    Known {
        tag: "cfg-test-or-target",
        lints: &["clippy::enum_glob_use"],
        way: Way::NagzExtra,
        note: "found by #143 (seeds 7, 11 and 12 at 300 cases): clippy says nothing of this lint in a function under `cfg(any(test, windows))`, as it says nothing under `cfg(test)`; nagz reports it. Why clippy is silent was not traced",
    },
    Known {
        tag: "expect:user-type",
        lints: &["clippy::unused_self"],
        way: Way::NagzSilent,
        note: "found by #143 (seeds 13, 14 and 15 at 300 cases): a `pub` method of a `pub` type in a private `mod` is reported by clippy, and by nagz only when the crate has no other file; the same gap as `self:pub-method`, whose cause in nagz was not traced further",
    },
    Known {
        tag: "mod-attr-and-inner",
        lints: &[
            "clippy::duplicated_attributes",
            "clippy::blanket_clippy_restriction_lints",
            "clippy::allow_attributes",
            "clippy::allow_attributes_without_reason",
        ],
        way: Way::Either,
        note: "Lint::gap: an `#![..]` of a module's file against an attribute on its `mod` declaration, in another file, and the levels that it sets there",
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
            "clippy::option_option",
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
            "clippy::else_if_without_else",
            "clippy::field_scoped_visibility_modifiers",
            "clippy::partial_pub_fields",
            "clippy::pub_use",
            "clippy::pub_with_shorthand",
            "clippy::pub_without_shorthand",
            "clippy::separated_literal_suffix",
            "clippy::single_char_lifetime_names",
            "clippy::unnecessary_self_imports",
            "clippy::unneeded_field_pattern",
            "clippy::unseparated_literal_suffix",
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
    Known {
        tag: "twice-cfg",
        lints: &["clippy::duplicate_mod"],
        way: Way::NagzSilent,
        note: "Lint::gap: two loads of a file, one of them under a `cfg` that a target or a feature decides: nagz can't know which are there",
    },
    Known { tag: "cfg-off", lints: &[], way: Way::NagzExtra, note: "#42 (7), the README's known limit: nagz evaluates no `cfg`" },
    Known {
        tag: "cfg-off-after",
        lints: &["clippy::items_after_test_module"],
        way: Way::NagzExtra,
        note: "#124, the same limit: the finding is at the test module, and the item under a `cfg` that is off is after it",
    },
];

/// Writes `files` as a crate, and what clippy and nagz report for it.
pub(crate) fn compare(files: &std::collections::BTreeMap<String, String>) -> Result<(BTreeSet<Found>, BTreeSet<Found>), String> {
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
    let report = lint_tree(root, &Config::with_every_preview(), &mut Cache::default(), 2);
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
#[expect(clippy::too_many_lines, reason = "one crate for each entry of `KNOWN`")]
fn pinned() -> Vec<(&'static str, Vec<(&'static str, String)>)> {
    let unwrap = format!("{MANIFEST_2021}[lints.clippy]\nunwrap_used = \"warn\"\n[workspace]\n");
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
            "map-unwrap-or:unsettled",
            vec![
                ("Cargo.toml", format!("{MANIFEST_2021}[lints.clippy]\nmap_unwrap_or = \"warn\"\n[workspace]\n")),
                ("src/lib.rs", "pub fn f(v: &[u8]) -> u8 {\n    v.iter().next().map(|x| x + 1).unwrap_or(0)\n}\n".into()),
            ],
        ),
        (
            "index:inferred",
            vec![
                ("Cargo.toml", format!("{MANIFEST_2021}[lints.clippy]\nindexing_slicing = \"warn\"\n[workspace]\n")),
                ("src/lib.rs", "pub fn f() -> u8 {\n    let v = vec![1, 2];\n    v[0]\n}\n".into()),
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
        ("cfg-attr-other", lib("#![cfg_attr(unix, warn(clippy::restriction))]\n")),
        (
            "cfg-attr-on-item",
            vec![
                ("Cargo.toml", format!("{MANIFEST_2021}[lints.clippy]\nnon_minimal_cfg = \"allow\"\n[workspace]\n")),
                ("src/lib.rs", "#[cfg(all())]\n#[cfg_attr(unix, warn(clippy::non_minimal_cfg))]\npub fn f() {}\n".into()),
            ],
        ),
        (
            "cfg-test-or-target",
            vec![
                ("Cargo.toml", format!("{MANIFEST_2021}[workspace]\n")),
                (
                    "src/lib.rs",
                    "pub enum E {\n    A,\n    B,\n}\n#[cfg(any(test, windows))]\n#[warn(clippy::enum_glob_use)]\npub fn f() -> E {\n    use self::E::*;\n    A\n}\n".into(),
                ),
            ],
        ),
        (
            "expect:user-type",
            vec![
                ("Cargo.toml", format!("{MANIFEST_2021}[lints.clippy]\nunused_self = \"warn\"\n[workspace]\n")),
                (
                    "src/lib.rs",
                    "mod a {\n    mod c {\n        pub struct S;\n        impl S {\n            pub fn expect(&self, what: &str) -> usize {\n                what.len()\n            }\n        }\n        pub fn f(s: &S) -> usize {\n            s.expect(\"x\")\n        }\n    }\n}\nmod b;\n".into(),
                ),
                ("src/b.rs", "pub fn g() {}\n".into()),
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
        ("cfg-off", lib("#[cfg(windows)]\npub fn f() -> u8 {\n    return 1;\n}\n")),
        ("cfg-off-after", lib("#[cfg(test)]\nmod tests {}\n#[cfg(windows)]\npub fn f() {}\n")),
        (
            "twice-cfg",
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

/// Seed 7204 of the weekly run: which loads there are of a file inside one loaded twice depends on the target too.
#[test]
fn a_file_inside_one_loaded_twice_is_a_known_difference_too() {
    if let Err(e) = check(&model::path_in_a_file_loaded_twice()) {
        panic!("{e}");
    }
}

/// #42 (4): a level in a `cfg_attr` that a feature or this machine decides, in packages where clippy and nagz must agree.
#[test]
fn a_cfg_attr_sets_a_level_where_clippy_runs() {
    let unwrap = "pub fn f(o: Option<u8>) -> u8 {\n    o.unwrap()\n}\n";
    let gated = "#[cfg(feature = \"x\")]\nmod a;\npub fn g() {}\n";
    let unsafe_code = "pub fn f() {\n    unsafe { std::hint::unreachable_unchecked() }\n}\n";
    let (off, on) = ("x = []\n", "default = [\"x\"]\nx = []\n");
    // The package's features, what its root says before the rest of it, and how many findings there are.
    for (features, attr, rest, want) in [
        (off, "#[cfg_attr(unix, warn(clippy::unwrap_used))]", unwrap, usize::from(cfg!(unix))),
        (off, "#[cfg_attr(windows, warn(clippy::unwrap_used))]", unwrap, usize::from(cfg!(windows))),
        (off, "#![cfg_attr(any(unix, windows), warn(clippy::unwrap_used))]", unwrap, 1),
        (off, "#![cfg_attr(all(unix, windows), warn(clippy::unwrap_used))]", unwrap, 0),
        (off, "#![warn(clippy::unwrap_used)]\n#[cfg_attr(not(feature = \"x\"), allow(clippy::unwrap_used))]", unwrap, 0),
        (on, "#![warn(clippy::unwrap_used)]\n#[cfg_attr(not(feature = \"x\"), allow(clippy::unwrap_used))]", unwrap, 1),
        (off, "#![cfg_attr(feature = \"x\", warn(clippy::unwrap_used))]", unwrap, 0),
        (on, "#![cfg_attr(feature = \"x\", cfg_attr(not(test), warn(clippy::unwrap_used)))]", unwrap, 1),
        // The code that the feature brings isn't there without it, where the level would count.
        (off, "#![cfg_attr(not(feature = \"x\"), forbid(unsafe_code))]", gated, 0),
        (on, "#![cfg_attr(feature = \"x\", warn(unsafe_code))]", gated, 1),
    ] {
        let manifest = format!("{MANIFEST_2021}[features]\n{features}[workspace]\n");
        let files = [("Cargo.toml", manifest), ("src/lib.rs", format!("{attr}\n{rest}")), ("src/a.rs", unsafe_code.to_string())];
        let files = files.into_iter().map(|(path, text)| (path.to_string(), text)).collect();
        let (theirs, ours) = compare(&files).unwrap_or_else(|e| panic!("{attr}: it doesn't compile:\n{e}"));
        assert_eq!((theirs.len(), &ours), (want, &theirs), "{features}{attr}");
    }
}

/// #124: seed 81118 of the weekly run. The item that is off in clippy's build isn't on the line of the finding.
#[test]
fn an_item_that_is_off_after_a_test_module_is_a_known_difference() {
    if let Err(e) = check(&model::off_after_a_test_module()) {
        panic!("{e}");
    }
}

/// What clippy and nagz report on each pinned crate, as `(file, line, lint)`.
type Expected = &'static [(&'static str, u32, &'static str)];

#[rustfmt::skip]
const EXPECTED: &[(&str, Expected, Expected)] = &[
    ("safety:macro-writes-fn", &[("src/lib.rs", 3, "clippy::missing_safety_doc")], &[]),
    ("return:in-closure", &[("src/lib.rs", 3, "clippy::needless_return")], &[]),
    ("unwrap:user-type", &[], &[("src/lib.rs", 8, "clippy::unwrap_used")]),
    ("map-unwrap-or:unsettled", &[("src/lib.rs", 2, "clippy::map_unwrap_or")], &[]),
    ("index:inferred", &[("src/lib.rs", 3, "clippy::indexing_slicing")], &[]),
    ("self:pub-method", &[("src/a.rs", 3, "clippy::unused_self")], &[]),
    ("cfg-attr-other", &[("(the crate's root)", 1, "clippy::blanket_clippy_restriction_lints")], &[]),
    ("cfg-attr-on-item", &[], &[("src/lib.rs", 1, "clippy::non_minimal_cfg")]),
    ("cfg-test-or-target", &[], &[("src/lib.rs", 8, "clippy::enum_glob_use")]),
    ("expect:user-type", &[("src/lib.rs", 5, "clippy::unused_self")], &[]),
    ("mod-attr-and-inner", &[("src/a.rs", 1, "clippy::duplicated_attributes")], &[]),
    ("glob-in-module", &[("src/lib.rs", 3, "clippy::borrowed_box")], &[]),
    ("cfg-target", &[("src/lib.rs", 2, "clippy::borrowed_box")], &[]),
    ("import", &[("src/lib.rs", 2, "clippy::wildcard_imports")], &[]),
    ("cfg-off", &[], &[("src/lib.rs", 3, "clippy::needless_return")]),
    ("cfg-off-after", &[], &[("src/lib.rs", 2, "clippy::items_after_test_module")]),
    ("twice-cfg", &[("src/lib.rs", 3, "clippy::duplicate_mod")], &[]),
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
