//! Generated crates, linted by nagz and by real clippy (the toolchain of `rust-toolchain.toml`): the findings must be
//! the same, by lint, file and line, except where nagz is known to differ.

use crate::Scratch;
use crate::model::{self, Tree};
use crate::snippets;
use nagz::{Cache, Config, Level, Lint, lint_tree};
use std::collections::{BTreeMap, BTreeSet};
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
        tag: "legacy:constant",
        lints: &["deprecated"],
        way: Way::NagzSilent,
        note: "Lint::gap: an item of another crate, std's too: rustc 1.100 deprecates `std::u32::MAX`",
    },
    Known {
        tag: "unwrap:user-type",
        lints: &["clippy::unwrap_used"],
        way: Way::NagzExtra,
        note: "Lint::gap: an `unwrap` that isn't Option's or Result's",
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
        tag: "glob-in-module",
        lints: &[
            "clippy::borrowed_box",
            "clippy::box_collection",
            "clippy::elidable_lifetime_names",
            "clippy::empty_drop",
            "clippy::extra_unused_lifetimes",
            "clippy::from_over_into",
            "clippy::init_numbered_fields",
            "clippy::legacy_numeric_constants",
            "clippy::linkedlist",
            "clippy::needless_lifetimes",
            "clippy::option_option",
            "clippy::partialeq_ne_impl",
            "clippy::rc_buffer",
            "clippy::rc_mutex",
            "clippy::ref_option_ref",
            "clippy::to_string_trait_impl",
        ],
        way: Way::NagzSilent,
        note: "Lint::gap: a name that a glob of another file may give is not taken for std's or the file's own",
    },
    Known {
        tag: "import",
        lints: &["clippy::wildcard_imports", "clippy::enum_glob_use"],
        way: Way::NagzSilent,
        note: "Lint::gap: a glob of a module in another file, or what it gives, isn't known",
    },
    Known {
        tag: "import:glob",
        lints: &["unused_imports"],
        way: Way::NagzSilent,
        note: "Lint::gap: a glob that nothing uses, as what it gives isn't looked at, wherever its module is",
    },
    Known {
        tag: "std-path:level",
        lints: &["clippy::alloc_instead_of_core", "clippy::std_instead_of_alloc", "clippy::std_instead_of_core"],
        way: Way::NagzSilent,
        note: "Lint::gap: clippy gives a path into std the level of the code that has the next one",
    },
    Known {
        tag: "std-path:level",
        lints: &["clippy::alloc_instead_of_core", "clippy::std_instead_of_alloc", "clippy::std_instead_of_core"],
        way: Way::NagzExtra,
        note: "Lint::gap: clippy gives a path into std the level of the code that has the next one",
    },
];

/// The lints that say nothing of code under a `cfg` that nagz can't tell to be on, such as one that a build script may set.
const NEED_A_BUILD: &[&str] = &[
    "clippy::absolute_paths",
    "clippy::alloc_instead_of_core",
    "clippy::arbitrary_source_item_ordering",
    "clippy::as_conversions",
    "clippy::as_pointer_underscore",
    "clippy::as_ptr_cast_mut",
    "clippy::as_underscore",
    "clippy::assertions_on_result_states",
    "clippy::big_endian_bytes",
    "clippy::borrowed_box",
    "clippy::cfg_not_test",
    "clippy::clear_with_drain",
    "clippy::clone_on_ref_ptr",
    "clippy::collection_is_never_read",
    "clippy::create_dir",
    "clippy::debug_assert_with_mut_call",
    "clippy::decimal_literal_representation",
    "clippy::default_union_representation",
    "clippy::deref_by_slicing",
    "clippy::derive_ord_xor_partial_ord",
    "clippy::derive_partial_eq_without_eq",
    "clippy::derived_hash_with_manual_eq",
    "clippy::else_if_without_else",
    "clippy::empty_drop",
    "clippy::empty_enum_variants_with_brackets",
    "clippy::empty_enums",
    "clippy::empty_structs_with_brackets",
    "clippy::equatable_if_let",
    "clippy::error_impl_error",
    "clippy::fallible_impl_from",
    "clippy::field_scoped_visibility_modifiers",
    "clippy::filetype_is_file",
    "clippy::float_arithmetic",
    "clippy::float_cmp_const",
    "clippy::fn_to_numeric_cast_any",
    "clippy::format_push_string",
    "clippy::from_over_into",
    "clippy::get_unwrap",
    "clippy::host_endian_bytes",
    "clippy::if_then_some_else_none",
    "clippy::impl_trait_in_params",
    "clippy::implicit_return",
    "clippy::imprecise_flops",
    "clippy::infallible_try_from",
    "clippy::infinite_loop",
    "clippy::inherent_to_string",
    "clippy::init_numbered_fields",
    "clippy::inline_trait_bounds",
    "clippy::integer_division",
    "clippy::integer_division_remainder_used",
    "clippy::iter_on_empty_collections",
    "clippy::iter_on_single_items",
    "clippy::iter_over_hash_type",
    "clippy::iter_with_drain",
    "clippy::let_underscore_untyped",
    "clippy::linkedlist",
    "clippy::literal_string_with_formatting_args",
    "clippy::little_endian_bytes",
    "clippy::lossy_float_literal",
    "clippy::many_single_char_names",
    "clippy::map_err_ignore",
    "clippy::map_with_unused_argument_over_ranges",
    "clippy::mem_forget",
    "clippy::min_ident_chars",
    "clippy::missing_assert_message",
    "clippy::missing_asserts_for_indexing",
    "clippy::missing_panics_doc",
    "clippy::missing_trait_methods",
    "clippy::mixed_read_write_in_expression",
    "clippy::modulo_arithmetic",
    "clippy::must_use_unit",
    "clippy::mutex_atomic",
    "clippy::mutex_integer",
    "clippy::needless_type_cast",
    "clippy::new_ret_no_self",
    "clippy::no_mangle_with_rust_abi",
    "clippy::non_zero_suggestions",
    "clippy::partial_pub_fields",
    "clippy::path_buf_push_overwrite",
    "clippy::pathbuf_init_then_push",
    "clippy::pointer_format",
    "clippy::pub_underscore_fields",
    "clippy::pub_use",
    "clippy::pub_with_shorthand",
    "clippy::pub_without_shorthand",
    "clippy::question_mark_used",
    "clippy::read_zero_byte_vec",
    "clippy::redundant_test_prefix",
    "clippy::redundant_type_annotations",
    "clippy::ref_patterns",
    "clippy::renamed_function_params",
    "clippy::rest_pat_in_fully_bound_structs",
    "clippy::rest_pattern_accessible_field",
    "clippy::return_and_then",
    "clippy::same_name_method",
    "clippy::search_is_some",
    "clippy::self_named_constructors",
    "clippy::semicolon_inside_block",
    "clippy::semicolon_outside_block",
    "clippy::separated_literal_suffix",
    "clippy::set_contains_or_insert",
    "clippy::shadow_reuse",
    "clippy::shadow_same",
    "clippy::shadow_unrelated",
    "clippy::similar_names",
    "clippy::single_char_lifetime_names",
    "clippy::single_option_map",
    "clippy::std_instead_of_alloc",
    "clippy::std_instead_of_core",
    "clippy::str_to_string",
    "clippy::string_add",
    "clippy::string_add_assign",
    "clippy::string_lit_as_bytes",
    "clippy::string_lit_chars_any",
    "clippy::suboptimal_flops",
    "clippy::suspicious_operation_groupings",
    "clippy::suspicious_xor_used_as_pow",
    "clippy::tests_outside_test_module",
    "clippy::trailing_empty_array",
    "clippy::trait_duplication_in_bounds",
    "clippy::try_err",
    "clippy::tuple_array_conversions",
    "clippy::type_repetition_in_bounds",
    "clippy::uninhabited_references",
    "clippy::unnecessary_rest_pattern",
    "clippy::unnecessary_safety_comment",
    "clippy::unnecessary_self_imports",
    "clippy::unnecessary_struct_initialization",
    "clippy::unneeded_field_pattern",
    "clippy::unseparated_literal_suffix",
    "clippy::unused_peekable",
    "clippy::unused_result_ok",
    "clippy::unused_rounding",
    "clippy::unwrap_in_result",
    "clippy::use_debug",
    "clippy::use_self",
    "clippy::useless_let_if_seq",
    "clippy::verbose_file_reads",
    "clippy::while_float",
    "clippy::wildcard_enum_match_arm",
];

/// The lints whose findings are in `Cargo.toml`, where no code is: an entry for any lint is about code, and excuses none of these.
const OF_THE_MANIFEST: &[&str] = &[
    "clippy::cargo_common_metadata",
    "clippy::lint_groups_priority",
    "clippy::negative_feature_names",
    "clippy::redundant_feature_names",
    "clippy::wildcard_dependencies",
];

/// Writes `files` as a crate, and what clippy and nagz report for it.
pub(crate) fn compare(files: &std::collections::BTreeMap<String, String>) -> Result<(BTreeSet<Found>, BTreeSet<Found>), String> {
    let dir = Scratch::new("clippy");
    dir.write(files);
    let toolchain =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("rust-toolchain.toml")).expect("rust-toolchain.toml");
    std::fs::write(dir.0.join("rust-toolchain.toml"), toolchain).expect("a file");
    let mut theirs = clippy(&dir.0, &["--all-targets"], &[])?;
    let ours = nagz(&dir.0);
    // The generated crates are dead for the most part: `pub` items in private modules, methods and fields, which `Lint::gap` leaves to
    // `cargo check`. What nagz alone finds still fails, and `each_snippet_breaks_its_lint_for_both` wants a finding of both.
    theirs.retain(|found| found.2 != "dead_code" || ours.contains(found));
    Ok((theirs, ours))
}

/// What clippy reports in the crate at `root` for the lints nagz ports; an error that isn't a lint's means the
/// generator wrote a crate that doesn't compile. `cargo` has cargo's own flags.
pub(crate) fn clippy(root: &Path, cargo: &[&str], flags: &[&str]) -> Result<BTreeSet<Found>, String> {
    let out = Command::new("cargo")
        .args(["clippy", "--message-format=json", "--quiet", "--offline"])
        .args(cargo)
        .arg("--")
        .args(flags)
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
    // What only `--types` answers is compared in tests/types.rs.
    let ported: BTreeSet<&str> = Lint::ALL.iter().filter(|l| !l.needs_types()).map(|l| l.name()).collect();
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
                        let [line, column] = ["line_start", "column_start"].map(|k| u32::try_from(s[k].as_u64().unwrap_or(0)).unwrap_or(0));
                        // An empty file has no line to rustc, which says 0.
                        found.insert(place(file, (line.max(1), column), code));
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
        .map(|(path, f)| place(&path.replace('\\', "/"), (f.line, f.column), f.lint.name()))
        .collect()
}

/// Where a finding is, as the two compare it. `restriction` given as a group outside the crate's own files (the manifest, or
/// the command line) is one finding of the crate: clippy puts it at line 0 or 1 of `clippy.toml` (by its path from the
/// root, however deep), nagz at the first column of line 1 of each crate root, of each member. All of those are one place. An
/// attribute that names the group is at the name, never in the first column.
fn place(file: &str, (line, column): (u32, u32), code: &str) -> Found {
    let config = file == "clippy.toml" || file.ends_with("/clippy.toml");
    if code == "clippy::blanket_clippy_restriction_lints"
        && ((config && line <= 1) || ((line, column) == (1, 1) && Path::new(file).extension().is_some_and(|e| e == "rs")))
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
fn pinned() -> Vec<(&'static str, Vec<(&'static str, String)>)> {
    let unwrap = format!("{MANIFEST_2021}[lints.clippy]\nunwrap_used = \"warn\"\n[workspace]\n");
    let lib = |text: &str| vec![("Cargo.toml", format!("{MANIFEST_2021}[workspace]\n")), ("src/lib.rs", text.to_string())];
    vec![
        ("legacy:constant", lib("pub fn f() -> u32 {\n    #[allow(clippy::legacy_numeric_constants)]\n    std::u32::MAX\n}\n")),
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
            "glob-in-module",
            vec![
                ("Cargo.toml", format!("{MANIFEST_2021}[lints.clippy]\nborrowed_box = \"warn\"\n[workspace]\n")),
                ("src/lib.rs", "mod a;\npub use self::a::*;\npub fn f(x: &Box<u8>) -> u8 {\n    **x\n}\n".into()),
                ("src/a.rs", "pub fn g() {}\n".into()),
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
            "import:glob",
            vec![
                ("Cargo.toml", format!("{MANIFEST_2021}[workspace]\n")),
                ("src/lib.rs", "mod a;\nuse self::a::*;\n".into()),
                ("src/a.rs", "pub fn g() -> u8 {\n    1\n}\n".into()),
            ],
        ),
        // Both ways: the `warn` holds for the path before its item, and not for the one in it.
        (
            "std-path:level",
            lib("#![allow(clippy::useless_attribute)]\npub use std::rc::Rc as A;\n#[warn(clippy::std_instead_of_alloc)]\npub use std::rc::Rc as B;\npub fn f<T: Clone>(_: T) {}\n"),
        ),
    ]
}

/// Whether an entry of `KNOWN` that a line's tags have excuses this difference (`who` is "nagz only" or "clippy only").
fn excused(tags: &[&str], lint: &str, who: &str) -> bool {
    let way = if who == "nagz only" { Way::NagzExtra } else { Way::NagzSilent };
    let about = |k: &Known| if k.lints.is_empty() { !OF_THE_MANIFEST.contains(&lint) } else { k.lints.contains(&lint) };
    KNOWN.iter().any(|k| tags.contains(&k.tag) && about(k) && k.way == way)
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

/// #42 and #180: clippy runs five lints on a file when rustc loads it, before what is in it is expanded. They have the levels of
/// the `mod` that loads the file, in a `cfg_attr` too, and those written plainly in it, but none of a module or a crate further out.
#[test]
fn a_lint_that_runs_before_a_file_is_expanded_has_the_levels_of_its_mod_and_the_plain_ones_in_it() {
    let code = "#[cfg_attr(rustfmt, rustfmt_skip)]\npub fn a() {}\n#[cfg(feature = \"cargo-clippy\")]\npub fn b() {}\n#[cfg(all())]\n\
                pub fn c() {}\n#[cfg_attr(clippy, allow(clippy::todo))]\npub fn d() {}\npub fn e() -> Vec<u8> {\n    vec!{1, 2}\n}\n";
    let lints =
        ["deprecated_cfg_attr", "deprecated_clippy_cfg_attr", "non_minimal_cfg", "unnecessary_clippy_cfg", "nonstandard_macro_braces"];
    let (load_a, load_b) = ("pub mod a;\n", "pub mod b;\n");
    for (base, other) in [("allow", "warn"), ("warn", "allow")] {
        let table: String = lints.iter().map(|l| format!("{l} = \"{base}\"\n")).collect();
        let manifest = format!("{MANIFEST_2021}[lints.clippy]\n{table}[lints.rust]\nunexpected_cfgs = \"allow\"\n[workspace]\n");
        let sets: Vec<String> = lints.iter().map(|l| format!("{other}(clippy::{l})")).collect();
        let sets = sets.join(", ");
        let when = |cfg: &str| format!("cfg_attr({cfg}, {sets})");
        for (form, on) in
            [("plain", format!("{other}({})", lints.map(|l| format!("clippy::{l}")).join(", "))), ("cfg_attr", when("any(unix, windows)"))]
        {
            let plain = form == "plain";
            // Where the level is, the files, and whether it counts for the code.
            for (place, files, counts) in [
                ("the crate, for its root", vec![("lib", format!("#![{on}]\n{code}"))], true),
                ("an inline module", vec![("lib", format!("#[{on}]\npub mod m {{\n{code}}}\n"))], plain),
                ("an inline module's body", vec![("lib", format!("pub mod m {{\n#![{on}]\n{code}}}\n"))], plain),
                ("the file", vec![("lib", load_a.into()), ("a", format!("#![{on}]\n{code}"))], plain),
                ("its `mod`", vec![("lib", format!("#[{on}]\n{load_a}")), ("a", code.into())], true),
                ("its `mod`, in an inline one", vec![("lib", format!("pub mod o {{\n#[{on}]\n{load_a}}}\n")), ("o/a", code.into())], true),
                ("its `mod`, in a file", vec![("lib", load_a.into()), ("a", format!("#[{on}]\n{load_b}")), ("a/b", code.into())], true),
                ("the crate", vec![("lib", format!("#![{on}]\n{load_a}")), ("a", code.into())], false),
                ("the inline module around it", vec![("lib", format!("#[{on}]\npub mod o {{\n{load_a}}}\n")), ("o/a", code.into())], false),
                ("the body around it", vec![("lib", format!("pub mod o {{\n#![{on}]\n{load_a}}}\n")), ("o/a", code.into())], false),
                ("the `mod` of its parent", vec![("lib", format!("#[{on}]\n{load_a}")), ("a", load_b.into()), ("a/b", code.into())], false),
                ("the file of its parent", vec![("lib", load_a.into()), ("a", format!("#![{on}]\n{load_b}")), ("a/b", code.into())], false),
            ] {
                let files = files.into_iter().map(|(name, text)| (format!("src/{name}.rs"), text));
                let files = files.chain([("Cargo.toml".to_string(), manifest.clone())]).collect();
                let what = format!("{base}, and {other} ({form}) on {place}");
                let (theirs, ours) = compare(&files).unwrap_or_else(|e| panic!("{what}: it doesn't compile:\n{e}"));
                assert_eq!(ours, theirs, "{what}");
                let reported = if counts { other == "warn" } else { base == "warn" };
                for lint in lints {
                    let has = theirs.iter().any(|(_, _, name)| name.strip_prefix("clippy::") == Some(lint));
                    assert_eq!(has, reported, "{lint} at {what}: {theirs:?}");
                }
            }
        }
        // Each build reads the module, though only one keeps it, and one of the two has the lints on.
        let root = format!("#![{}]\n#[cfg(test)]\nmod t {{\n{code}}}\n", when("not(test)"));
        let files = [("Cargo.toml".to_string(), manifest), ("src/lib.rs".to_string(), root)].into_iter().collect();
        let (theirs, ours) = compare(&files).unwrap_or_else(|e| panic!("one build: it doesn't compile:\n{e}"));
        assert_eq!((ours, theirs.len()), (theirs.clone(), lints.len()), "{base}, and {other} in one build");
    }
}

/// #42: a file whose `mod` is among the tokens of a macro's call has the levels on that `mod`. Those of the crate reach the lints that
/// run on an expanded crate, and not the ones that run before.
#[test]
fn a_file_that_a_macros_mod_loads_has_the_levels_on_the_mod() {
    let code = "#[cfg(all())]\npub fn f() -> u8 {\n    return 1;\n}\n";
    let both = "clippy::non_minimal_cfg, clippy::needless_return";
    for (base, other) in [("allow", "warn"), ("warn", "allow")] {
        for on_crate in [true, false] {
            let root = if on_crate { format!("#![{other}({both})]\n") } else { String::new() };
            let lib = format!(
                "{root}macro_rules! m {{ ($($t:tt)*) => {{ $($t)* }}; }}\n\
                 m! {{ pub mod bare; #[{other}({both})] pub mod set; #[cfg_attr(all(), {other}({both}))] pub mod given; }}\n\
                 m! {{ #[{base}({both})] pub mod back; #[{other}(clippy::non_minimal_cfg)] pub mod o {{ pub mod inside; }} pub mod outer; }}\n\
                 m! {{ #[path = \"twice.rs\"] pub mod one; #[{other}({both})] #[path = \"twice.rs\"] pub mod two; }}\n"
            );
            let manifest = format!(
                "{MANIFEST_2021}[lints.clippy]\nnon_minimal_cfg = \"{base}\"\nneedless_return = \"{base}\"\nduplicate_mod = \"allow\"\n[workspace]\n"
            );
            let mut files = vec![
                ("Cargo.toml".to_string(), manifest),
                ("src/lib.rs".to_string(), lib),
                ("src/outer.rs".to_string(), format!("#[{other}({both})]\npub mod set;\npub mod bare;\n")),
            ];
            let loaded = ["bare", "set", "given", "back", "o/inside", "outer/set", "outer/bare", "twice"];
            files.extend(loaded.map(|name| (format!("src/{name}.rs"), code.to_string())));
            let what = format!("{base}, and {other} on the `mod`s{}", if on_crate { " and the crate" } else { "" });
            let (theirs, ours) = compare(&files.into_iter().collect()).unwrap_or_else(|e| panic!("{what}: it doesn't compile:\n{e}"));
            assert_eq!(ours, theirs, "{what}");
            // The lint that runs before looks no further than the `mod`.
            let early: BTreeSet<&str> = theirs.iter().filter(|f| f.2 == "clippy::non_minimal_cfg").map(|f| f.0.as_str()).collect();
            let want: &[&str] = if other == "warn" {
                &["src/given.rs", "src/outer/set.rs", "src/set.rs", "src/twice.rs"]
            } else {
                &["src/back.rs", "src/bare.rs", "src/o/inside.rs", "src/outer/bare.rs", "src/twice.rs"]
            };
            assert_eq!(early, want.iter().copied().collect(), "{what}");
        }
    }
}

/// #136: the difference that `scoreboard/proven.toml` explains for three lints, in each way that there is one. rustc reads no file as a module
/// that a `cfg` leaves out, that only an `include!` loads (a call still, when clippy looks for these) or that nothing loads, so clippy has
/// nothing there. nagz can't tell that a build script or a proc macro doesn't load it, and what it reports is what clippy has once a `mod` does.
#[test]
fn an_attribute_in_a_file_that_clippy_never_reads_is_as_wrong_as_in_one_that_it_does() {
    let module = include_str!("../more-correct/off_module.rs.txt");
    let manifest = format!("{MANIFEST_2021}[features]\non = []\n[lints.rust]\nunexpected_cfgs = \"allow\"\n[workspace]\n");
    let run = |root: &str, script: &str| {
        let files = [("Cargo.toml", &*manifest), ("build.rs", script), ("src/lib.rs", root), ("src/part.rs", module)];
        let files = files.map(|(path, text)| (path.to_string(), text.to_string())).into_iter().collect();
        compare(&files).unwrap_or_else(|e| panic!("{root}: it doesn't compile:\n{e}"))
    };
    let (read, ours) = run("pub mod part;\n", "fn main() {}\n");
    assert_eq!(ours, read);
    let lints: Vec<&str> = read.iter().map(|f| f.2.as_str()).collect();
    assert_eq!(lints, ["clippy::non_minimal_cfg", "clippy::deprecated_clippy_cfg_attr", "clippy::unnecessary_clippy_cfg"]);
    for root in ["#[cfg(feature = \"on\")]\npub mod part;\n", "pub mod m {\n    include!(\"part.rs\");\n}\n", ""] {
        assert_eq!(run(root, "fn main() {}\n"), (BTreeSet::new(), read.clone()), "{root}");
    }
}

/// #136: a build script's `mod` loads a file that an `include!` loads as well: clippy has the lints that run before macros there, by the `mod`.
#[test]
fn a_file_that_an_include_and_a_build_script_s_mod_load_keeps_its_findings() {
    let module = include_str!("../more-correct/off_module.rs.txt");
    let script = "fn main() {\n    let (from, to) = (std::env::var(\"CARGO_MANIFEST_DIR\").unwrap(), std::env::var(\"OUT_DIR\").unwrap());\n    \
                  std::fs::write(format!(\"{to}/g.rs\"), format!(\"#[path = {:?}] pub mod made;\", format!(\"{from}/src/part.rs\"))).unwrap();\n}\n";
    let made = "include!(concat!(env!(\"OUT_DIR\"), \"/g.rs\"));\n";
    let manifest = format!("{MANIFEST_2021}[lints.rust]\nunexpected_cfgs = \"allow\"\n[workspace]\n");
    for (root, more) in [
        // The one file, and another of its name.
        (format!("{made}pub mod m {{\n    include!(\"part.rs\");\n}}\n"), &[][..]),
        (format!("{made}pub mod inc;\n"), &[("src/inc/mod.rs", "include!(\"part.rs\");\n"), ("src/inc/part.rs", "pub fn other() {}\n")]),
    ] {
        let files = [("Cargo.toml", &*manifest), ("build.rs", script), ("src/lib.rs", &*root), ("src/part.rs", module)];
        let files = files.iter().chain(more).map(|(path, text)| ((*path).to_string(), (*text).to_string())).collect();
        let (theirs, ours) = compare(&files).unwrap_or_else(|e| panic!("{root}: it doesn't compile:\n{e}"));
        let of_it = |all: &BTreeSet<Found>| {
            all.iter().filter(|f| f.0.ends_with("src/part.rs")).map(|f| (f.1, f.2.clone())).collect::<BTreeSet<_>>()
        };
        assert_eq!((of_it(&ours), of_it(&theirs).len()), (of_it(&theirs), 3), "{root}");
    }
}

/// #136: a name in an attribute may be raw, and rustc sets no limit on how deep a `cfg` nests.
#[test]
fn an_attribute_with_raw_names_or_many_levels_is_read_as_clippy_reads_it() {
    let lib = format!(
        "#[cfg(r#all())]\npub fn a() {{}}\n#[r#cfg(any(r#unix))]\npub fn b() {{}}\n#[cfg_attr(clippy, r#allow(clippy::todo))]\npub fn c() {{}}\n\
         #[cfg_attr(r#clippy, allow(r#clippy::todo))]\npub fn d() {{}}\n#[cfg_attr(r#feature = \"cargo-clippy\", allow(dead_code))]\npub fn e() {{}}\n\
         #[cfg({}unix{})]\npub fn f() {{}}\n",
        "all(".repeat(100),
        ")".repeat(100)
    );
    let manifest = format!("{MANIFEST_2021}[lints.rust]\nunexpected_cfgs = \"allow\"\n[workspace]\n");
    let files = [("Cargo.toml".to_string(), manifest), ("src/lib.rs".to_string(), lib)].into_iter().collect();
    let (theirs, ours) = compare(&files).unwrap_or_else(|e| panic!("it doesn't compile:\n{e}"));
    assert_eq!(ours, theirs);
    let lines: BTreeSet<u32> = theirs.iter().map(|f| f.1).collect();
    assert_eq!(lines, [1, 3, 5, 7, 9, 11].into(), "{theirs:?}");
}

/// #42: seed 72 at 300 cases. rustc takes a primitive's name that a `use` gives to a module for the primitive.
#[test]
fn a_primitive_keeps_its_name_beside_a_module_that_a_use_calls_so() {
    let lib = "pub mod a {\n    use std::fmt as u8;\n    pub fn f<'a>(x: &'a u8) -> &'a u8 {\n        x\n    }\n    \
               pub fn g() -> u8::Result {\n        Ok(())\n    }\n}\npub mod b {\n    use std::ffi::c_int;\n    \
               pub fn f<'a>(x: &'a str, _: c_int) -> &'a str {\n        x\n    }\n}\n";
    let manifest = format!("{MANIFEST_2021}[workspace]\n");
    let files = [("Cargo.toml".to_string(), manifest), ("src/lib.rs".to_string(), lib.to_string())].into_iter().collect();
    let (theirs, ours) = compare(&files).unwrap_or_else(|e| panic!("it doesn't compile:\n{e}"));
    assert_eq!(ours, theirs);
    assert_eq!(theirs.iter().filter(|f| f.2 == "clippy::needless_lifetimes").count(), 2, "{theirs:?}");
}

/// #42: seed 4200117 at 80 cases, in which the function numbered 32 is called `f32`. A primitive type's name is a use of an import only where
/// that gives a type or a module.
#[test]
fn a_primitive_type_is_no_use_of_an_import_that_gives_no_type() {
    let x = "pub mod x { pub fn f32() -> u8 { 1 } pub mod u8 { pub const A: i32 = 1; } pub const i64: i32 = 1; #[derive(Default)] pub struct u16; \
             pub mod up { pub fn f32() {} } }\n";
    let cases = [
        "use self::x::f32;\npub fn g(x: f32) -> f32 { x }\n",
        "use self::x::f32;\npub fn g(x: Vec<f32>) -> usize { x.len() }\n",
        "use self::x::f32;\npub fn g(x: f32) -> bool { x < f32::MAX }\n",
        "use self::x::f32;\npub fn g(x: f32) { assert!(x < f32::MAX); }\n",
        "use self::x::f32;\npub fn g(x: i32) -> bool { (x as f32) > 1.0 }\n",
        "use self::x::f32;\npub fn g(x: [f32; 2], y: &dyn Fn(f32) -> f32, z: <f32 as std::ops::Add>::Output) -> f32 { y(x[0]) + z }\n",
        "use self::x::f32;\npub trait T {}\nimpl T for f32 {}\n",
        "use self::x::i64 as f32;\nuse self::x::f32 as char;\npub fn g(x: char, y: f32) -> f32 { let _ = x; y }\n",
        "pub fn g() { use self::x::f32; let _a: f32 = 1.0; }\n",
        "pub mod y { use super::x::f32; mod z { use super::*; pub fn q(x: f32) -> f32 { x } } }\n",
        "use self::x::f32;\npub mod y { pub enum E { A, B } pub fn k() -> E { use self::E::*; A } pub fn g(x: f32) -> f32 { x } }\n",
        "use self::x::f32;\n#[cfg(test)]\npub fn g(x: f32) -> f32 { x }\n",
        // These are used.
        "use self::x::f32;\npub fn g(x: f32) -> f32 { f32(); x }\n",
        "use self::x::i64;\npub fn g(x: i64) -> [u8; i64 as usize] { let _ = x; [0; i64 as usize] }\n",
        "use self::x::u8;\npub fn g(x: u8) -> u8 { x }\n",
        "use self::x::u16;\npub fn g(x: u16) -> u16 { x }\n",
        "use self::x::up as f32;\npub fn g(x: f32) -> f32 { x }\n",
        "#[cfg(not(test))]\nuse self::x::f32;\n#[cfg(test)]\nuse self::x::up as f32;\npub fn g(x: f32) -> f32 { x }\n",
        // Only tests, or a build that isn't here, use these.
        "use self::x::u16;\n#[cfg(test)]\npub fn g(x: u16) -> u16 { x }\n",
        "extern crate p;\nuse p::far::u16;\n#[cfg(test)]\nmod tests { use super::*; pub fn g(x: u16) -> u16 { x } }\n",
        "use self::x::u16;\n#[cfg(all(test, not(test)))]\npub fn g(x: u16) -> u16 { x }\n",
        "use self::x::u16;\n#[cfg(not(test))]\npub fn g(x: u16) -> u16 { x }\n",
    ];
    let levels = "#![allow(clippy::all)]\n#![warn(unused_imports)]\n";
    let of_it = |all: BTreeSet<Found>| all.into_iter().filter(|f| f.2 == "unused_imports").collect::<BTreeSet<_>>();
    for edition in ["2015", "2021"] {
        let mut files = vec![("Cargo.toml".to_string(), format!("{}[workspace]\n", MANIFEST_2021.replace("2021", edition)))];
        let lib = "pub mod far { pub struct u16; }\nuse crate::far::u16;\n#[cfg(test)]\nmod tests { use super::*; pub fn g(x: u16) -> u16 { x } }\n";
        files.push(("src/lib.rs".to_string(), format!("{levels}{lib}")));
        for (n, case) in cases.iter().enumerate() {
            files.push((format!("examples/e{n}.rs"), format!("{levels}{x}{case}fn main() {{}}\n")));
            files.push((format!("tests/t{n}.rs"), format!("{levels}{x}{case}")));
        }
        // The type is in another file than the import.
        files.push((
            "examples/far/main.rs".to_string(),
            format!("{levels}{x}mod a;\nuse self::x::f32;\nuse self::x::u8;\nfn main() {{}}\n"),
        ));
        files.push(("examples/far/a.rs".to_string(), "pub use super::*;\npub fn g(x: f32, _: u8) -> f32 { x }\n".to_string()));
        let (theirs, ours) = compare(&files.into_iter().collect()).unwrap_or_else(|e| panic!("it doesn't compile:\n{e}"));
        let (theirs, ours) = (of_it(theirs), of_it(ours));
        assert_eq!(ours, theirs, "{edition}");
        for (n, case) in cases.iter().enumerate() {
            let is_found = |file: String| theirs.iter().any(|f| f.0 == file);
            assert_eq!(is_found(format!("tests/t{n}.rs")), !(12..=19).contains(&n), "{edition}: {case}");
        }
        // An example has no build with `cfg(test)`, and a test none without it.
        for file in ["src/lib.rs", "examples/e17.rs", "examples/e18.rs", "examples/e19.rs", "examples/e20.rs", "examples/far/main.rs"] {
            assert!(theirs.iter().any(|f| f.0 == file), "{edition}, {file}: {theirs:?}");
        }
    }
}

/// #42: seed 940003 at 400 cases, whose import is `use std::fmt as u32;`. A glob in a body gives nothing to what is outside of that body.
#[test]
fn a_glob_in_a_body_is_for_that_body_alone() {
    let k = "pub fn k() -> super::E { use super::E::*; A }";
    // What the module has, and whether the import is unused.
    let cases = [
        ("std::fmt as u32", format!("{k} pub fn g(_: u32) {{}}"), true),
        ("std::fs::read", format!("{k} pub fn g() -> u8 {{ let read = 1; read }}"), true),
        ("self::x::u16", format!("{k} pub fn g(_: u16) {{}}"), true),
        ("self::x::up as u32", format!("{k} pub fn g(_: u32) {{}}"), true),
        ("self::x::read", "pub fn k() { use super::*; let _ = E::A; } pub fn g() -> u8 { let read = 1; read }".to_string(), true),
        ("self::x::read", "pub fn g() -> u8 { { use super::*; let _ = E::A; } let read = 1; read }".to_string(), true),
        ("std::fmt as u32", "pub fn g(_: u32) { use super::*; let _ = E::A; }".to_string(), true),
        (
            "self::x::read",
            "mod c { use super::super::*; pub fn h() -> E { E::B } } pub fn g() -> u8 { let read = 1; read }".to_string(),
            true,
        ),
        ("self::x::read", "pub fn k() -> u8 { use super::*; fn q() -> u8 { read() } q() }".to_string(), false),
        ("self::x::read", "pub fn k() -> u8 { if true { use super::*; return read(); } 1 }".to_string(), false),
        ("self::x::read", "pub const K: fn() -> u8 = { use super::*; read };".to_string(), false),
        ("self::x::read", "pub fn k() -> u8 { mod c { pub use super::super::*; pub fn g() -> u8 { read() } } c::g() }".to_string(), false),
        ("self::x::read", format!("{k} pub use super::*; pub fn g() -> u8 {{ read() }}"), false),
        ("self::x::read", format!("{k} pub mod c {{ pub use super::super::*; }} use self::c::*; pub fn g() -> u8 {{ read() }}"), false),
        ("std::fmt as u32", "pub fn g() { use super::*; let _: u32 = 1; let _ = E::A; }".to_string(), false),
    ];
    let top = "#![allow(clippy::all, dead_code)]\n#![warn(unused_imports)]\npub enum E { A, B }\n\
               pub mod x { pub fn read() -> u8 { 1 } pub struct u16; pub mod up { pub fn z() {} } }\n";
    let mut files = vec![("Cargo.toml".to_string(), format!("{MANIFEST_2021}[workspace]\n")), ("src/lib.rs".to_string(), String::new())];
    for (n, (import, module, _)) in cases.iter().enumerate() {
        files.push((format!("examples/e{n}.rs"), format!("{top}use {import};\npub mod b {{ {module} }}\nfn main() {{}}\n")));
        // The module in a file of its own.
        files.push((format!("examples/d{n}/main.rs"), format!("{top}use {import};\npub mod b;\nfn main() {{}}\n")));
        files.push((format!("examples/d{n}/b.rs"), format!("{module}\n")));
    }
    let (theirs, ours) = compare(&files.into_iter().collect()).unwrap_or_else(|e| panic!("it doesn't compile:\n{e}"));
    for (n, (import, module, is_unused)) in cases.iter().enumerate() {
        for file in [format!("examples/e{n}.rs"), format!("examples/d{n}/main.rs")] {
            let is_found = |all: &BTreeSet<Found>| all.iter().any(|f| f.0 == file && f.1 == 5 && f.2 == "unused_imports");
            assert_eq!((is_found(&theirs), is_found(&ours)), (*is_unused, *is_unused), "{file}: use {import}; {module}");
        }
    }
}

/// #42: rustc looks for a name from the inside out, so that an import is unused where only variables, parameters and items of a body are called as
/// it. In its own module, and in one in another file that has it by a glob.
#[test]
fn what_a_body_has_is_no_use_of_an_import_called_so() {
    // The import, what is beside it, and whether it is unused.
    let cases = [
        ("std::fs::read", "pub fn g() -> u8 { let read = 1; read }", true),
        ("std::fs::read", "pub fn g(read: u8) -> u8 { read }", true),
        ("std::fs::read", "pub fn g((read, _): (u8, u8)) -> u8 { let &(ref read, _) = &(read, 1); *read }", true),
        ("std::fs::read", "pub fn g() -> u8 { (|read: u8| read)(1) }", true),
        ("std::fs::read", "pub fn g(a: Option<u8>) -> u8 { match a { Some(read) if read > 1 => read, _ => 0 } }", true),
        ("std::fs::read", "pub fn g(a: Option<u8>) -> u8 { if let Some(read) = a { read } else { 0 } }", true),
        ("std::fs::read", "pub fn g(mut a: Option<u8>) { while let Some(read) = a { a = None; let _ = read; } }", true),
        ("std::fs::read", "pub fn g() { for read in 0..3 { let _ = read; } }", true),
        ("std::fs::read", "pub fn g(read: u8) { let _ = async move { read }; }", true),
        ("std::fs::read", "pub struct S { read: u8 } pub fn g(s: S) -> S { let S { read } = s; S { read } }", true),
        ("std::fs::read", "pub trait T { fn g(read: u8); fn h(read: u8) -> u8 { read } } pub type F = fn(read: u8) -> u8;", true),
        ("std::fs::read", "pub fn g(read: u8) { println!(\"{read} {}\", read); assert_eq!(read, 1, \"{read:?}\"); }", true),
        ("std::fs::read", "pub fn g(read: usize) -> Vec<usize> { println!(\"{:read$}\", vec![read; 2].len()); vec![read] }", true),
        ("std::fmt", "pub fn g(fmt: u8) -> u8 { fmt }", true),
        ("std::fmt", "pub fn g(fmt: u8) -> u8 { let _: Option<fmt::Error> = None; fmt }", false),
        ("self::x::read", "pub fn g(read: fn() -> u8) -> u8 { read() }", true),
        ("self::x::read", "pub fn g(a: u8) -> u8 { match a { read @ 1..=3 => read, _ => 0 } }", true),
        ("self::x::read", "pub fn g() -> u8 { use super::x::E::*; let _ = A; let read = 1; read }", true),
        ("self::x::read", "pub fn g() -> u8 { fn read() -> u8 { 1 } fn h() -> u8 { read() } h() }", true),
        ("self::x::read", "pub fn g() -> u8 { const read: u8 = 1; read }", true),
        ("self::x::E", "pub fn g() { struct E; let _: Option<E> = None; }", true),
        ("self::x::E", "pub fn g(_: E) { struct E; let _: Option<E> = None; }", false),
        ("self::x::read", "pub fn g() -> u8 { struct read { _a: u8 } read() }", false),
        ("self::x::read", "pub fn g() -> u8 { let read = read(); read }", false),
        ("self::x::read", "pub fn g() -> u8 { let a = read(); let read = a; read }", false),
        ("self::x::read", "pub fn g() -> u8 { { let read = 1; let _ = read; } read() }", false),
        ("self::x::read", "pub fn g(a: Option<u8>) -> u8 { match a { Some(read) => read, None => read() } }", false),
        ("self::x::read", "pub fn g(a: Option<u8>) -> u8 { if let Some(read) = a { read } else { read() } }", false),
        ("self::x::read", "pub fn g(a: Option<u8>) -> u8 { if let Some(read) = a.or(Some(read())) { read } else { 0 } }", false),
        ("self::x::read", "pub fn g(a: Option<u8>) -> u8 { let Some(read) = a else { return read() }; read }", false),
        ("self::x::read", "pub fn g(mut a: Option<u8>) -> u8 { while let Some(read) = a { a = None; let _ = read; } read() }", false),
        ("self::x::read", "pub fn g() -> u8 { for read in 0..read() { let _ = read; } 1 }", false),
        ("self::x::read", "pub fn g() -> u8 { let f = |read: u8| read; f(read()) }", false),
        ("self::x::read", "pub fn g(a: u8) -> u8 { println!(\"{a} {}\", { let read = read(); read }); a }", false),
        ("self::x::read", "macro_rules! m { () => { read() } } pub fn g() -> u8 { let read = 1; m!() + read }", false),
        // A glob in a body is nearer than what is around that.
        ("self::x::read", "mod m { use super::*; pub fn g(read: u8) -> u8 { use super::*; read() } }", false),
        ("self::x::read", "pub fn g(read: u8) -> u8 { mod m { pub use super::*; } { use m::*; read() } }", false),
        ("self::x::read", "pub mod m { pub fn g() -> u8 { let read = 1; { use super::*; read() } } }", false),
        ("self::x::read", "pub mod m { pub fn g() -> u8 { use super::*; let read = 1; read } }", true),
        ("self::x::read", "macro_rules! w { () => { use super::*; } } pub mod m { pub fn g(read: u8) -> u8 { w!(); read() } }", false),
        (
            "self::x::read",
            "macro_rules! w { () => { use super::*; } } pub mod m { pub fn g(read: u8) -> u8 { println!(\"{}\", { w!(); read() }); 1 } }",
            false,
        ),
        (
            "self::x::read",
            "macro_rules! w { ($($t:tt)*) => { $($t)* } } pub mod m { pub fn g(read: u8) -> u8 { w! { use super::*; } read() } }",
            false,
        ),
        ("self::x::read", "macro_rules! w { () => { let _ = 1; } } pub mod m { pub fn g(read: u8) -> u8 { w!(); read } }", true),
        // What a macro of std's is given may be a type.
        ("self::x::stat", "pub fn g(stat: u8) { println!(\"{} {}\", stat, std::mem::size_of::<(u8, stat)>()); }", false),
        ("self::x::stat", "pub fn g(stat: u8) { println!(\"{} {}\", stat, std::mem::size_of::<[stat; 2]>()); }", false),
        ("self::x::stat", "pub fn g(stat: u8) { println!(\"{:?}\", std::ptr::null::<u8>() as *const stat); }", false),
        ("self::x::stat", "pub fn g(stat: u8) { println!(\"{:?}\", std::ptr::null::<u8>() as *const (u8, stat)); }", false),
        ("self::x::stat", "pub fn g(stat: u8) { println!(\"{:?}\", std::ptr::null_mut::<u8>() as *mut stat); }", false),
        ("self::x::stat", "pub fn g(stat: u8) { println!(\"{}\", std::mem::size_of::<&stat>()); }", false),
        ("self::x::stat", "pub fn g(stat: u8) { println!(\"{}\", std::mem::size_of::<&dyn Fn(u8) -> stat>()); }", false),
        ("self::x::stat", "pub fn g(stat: u8) { println!(\"{}\", std::mem::size_of::<&dyn Fn() -> (u8, stat)>()); }", false),
        ("self::x::stat", "pub fn g(stat: u8) { println!(\"{}\", Ok::<&dyn Fn() -> u8, stat>(&|| 1).is_ok()); }", false),
        ("self::x::stat", "pub fn g(stat: u8) { println!(\"{} {}\", stat, stat { a: 1 }.a); }", false),
        ("self::x::stat", "pub fn g(stat: u8) { println!(\"{} {}\", std::mem::size_of::<&dyn Fn() -> u8>(), stat); }", true),
        ("self::x::stat", "pub fn g(stat: u8) { println!(\"{} {}\", std::mem::size_of::<(u8, u8)>(), (stat, 1).0); }", true),
        ("self::x::cap", "pub fn g(a: u8) -> u8 { match a { cap => 1, _ => 0 } }", false),
        ("self::x::cap", "pub fn g(r: u8) -> u8 { const K: u8 = cap; K + r }", false),
    ];
    let top = "#![allow(clippy::all, dead_code, unused_variables, non_camel_case_types, non_upper_case_globals)]\n#![warn(unused_imports)]\n\
               pub mod x { pub fn read() -> u8 { 1 } pub const cap: u8 = 1; pub enum E { A } pub struct stat { pub a: u64 } }\n";
    let mut files = vec![("Cargo.toml".to_string(), format!("{MANIFEST_2021}[workspace]\n")), ("src/lib.rs".to_string(), String::new())];
    for (n, (import, code, _)) in cases.iter().enumerate() {
        // The same path from the root of the crate, which the module `c` isn't.
        let own = code.replace("super::x", "self::x");
        files.push((format!("examples/e{n}.rs"), format!("{top}use {import};\n{own}\nfn main() {{}}\n")));
        files.push((format!("examples/d{n}/main.rs"), format!("{top}use {import};\npub mod b;\nfn main() {{}}\n")));
        files.push((format!("examples/d{n}/b.rs"), format!("pub use super::*;\n{code}\n")));
    }
    let (theirs, ours) = compare(&files.into_iter().collect()).unwrap_or_else(|e| panic!("it doesn't compile:\n{e}"));
    for (n, (import, code, is_unused)) in cases.iter().enumerate() {
        for file in [format!("examples/e{n}.rs"), format!("examples/d{n}/main.rs")] {
            let is_found = |all: &BTreeSet<Found>| all.iter().any(|f| f.0 == file && f.1 == 4 && f.2 == "unused_imports");
            assert_eq!((is_found(&theirs), is_found(&ours)), (*is_unused, *is_unused), "{file}: use {import}; {code}");
        }
    }
}

/// #42: clippy has a loop that a macro's call gives whole by the function or the closure around it, which may be around the call, or written by the
/// definition. The macros are the file's own, and those of another file.
#[test]
fn a_loop_that_a_call_gives_is_found_by_what_is_around_the_call() {
    // The code, and how many of its loops are found.
    let cases = [
        ("pub fn f() { id!(loop {}) }", 1),
        ("pub fn f() -> ! { id!(loop {}) }", 0),
        ("pub fn f() { tt! { let _a = 1; loop { g(); } } }", 1),
        ("pub fn f() { id!(loop { return; }) }", 0),
        ("pub fn f() { id!(loop { break; }) }", 0),
        ("pub fn f() { id!(loop { h(); }) }", 0),
        // A function of std's that returns `!`, by an import in the body.
        ("pub fn f() { use std::process::abort as quit; loop { quit(); } }", 0),
        ("pub fn f() { use std::process::abort as quit; id!(loop { quit(); }) }", 0),
        ("pub fn f() { fn quit() {} tt! { { use std::process::abort as quit; loop { quit(); } } } }", 0),
        ("pub fn f() { fn quit() {} tt! { loop { quit(); } } }", 1),
        ("pub fn f() { { use std::process::abort as quit; } fn quit() {} loop { quit(); } }", 1),
        // One of the crate's own with a name of std's.
        ("pub mod m { pub fn exit() {} } pub fn f() { use self::m::exit as quit; loop { quit(); } }", 1),
        ("pub mod m { pub fn exit() {} } pub fn f() { use self::m::exit as quit; id!(loop { quit(); }) }", 1),
        ("pub fn f() { let _c = || id!(loop {}); }", 1),
        ("pub fn f() { let _c = || -> ! { id!(loop {}) }; }", 0),
        ("pub fn f() -> ! { let c = || { id!(loop {}) }; c(); h() }", 1),
        ("pub fn f() { let _c = async { id!(loop {}) }; }", 0),
        ("pub async fn f() { async { id!(loop {}) }.await; }", 1),
        ("pub async fn f() { id!(loop {}) }", 1),
        ("pub fn f() { let _c = async || { id!(loop {}) }; }", 0),
        ("pub fn f() { let _c = id!(async { loop {} }); }", 0),
        ("pub fn f() { let _ = closes!(loop {}); }", 1),
        ("pub fn f() -> ! { let _ = closes!(loop {}); h() }", 1),
        ("pub fn f() { let _ = never_closes!(loop {}); }", 0),
        ("pub fn f() { let _ = asy!(loop {}); }", 0),
        ("func!(loop {});", 1),
        ("funcn!(loop {});", 0),
        ("pub fn f() { id!(id!(loop {})) }", 1),
        ("pub fn f() -> ! { id!(id!(loop {})) }", 0),
        ("pub fn f() -> ! { let _ = id!(|| id!(loop {})); h() }", 1),
        ("pub fn f() { letv!(loop { g(); }); }", 1),
        ("pub fn f() { twice!(loop { g(); }) }", 1),
        ("pub fn f() { outer!(loop { g(); }) }", 1),
        ("pub struct S; impl S { pub fn f(&self) { id!(loop {}) } pub fn i(&self) -> ! { id!(loop {}) } }", 1),
        ("pub trait T { fn f() { tt!(loop {}) } }", 1),
        ("pub const C: fn() = { fn q() { id!(loop {}) } q };", 1),
        ("pub fn f() { tt! { 'a: loop { 'b: loop { continue 'a; } } } }", 1),
        ("pub fn f() { 'a: loop { id!(loop { break 'a; }) } }", 0),
        ("pub fn f() { tt! { println!(\"{:?}\", loop { g(); }) } }", 1),
        ("pub fn f() -> ! { tt! { println!(\"{:?}\", loop { g(); }); } h() }", 0),
        ("pub fn f() { tt!(loop { #[cfg(test)] return; }) }", 1),
        ("pub fn f() { tt!(loop { #[cfg(unix)] return; }) }", 0),
        ("#[cfg(any())] pub fn f() { id!(loop {}) }", 0),
        ("pub fn f() { #[allow(clippy::infinite_loop)] { id!(loop {}) } }", 0),
        // A loop that the definition has a part in.
        ("pub fn f() { own!(g()) }", 0),
        ("pub fn f() { body!({ g(); }) }", 0),
        ("pub fn f() { kw!(loop { g(); }) }", 0),
        ("pub fn f() { two!(loop { g(); }) }", 1),
        ("pub fn f() { blk!({ loop { g(); } }) }", 1),
    ];
    let allowed = "#![allow(unused, clippy::all)]\n#![warn(clippy::infinite_loop)]\n";
    let macros = [
        "id { ($e:expr) => { $e }; }",
        "tt { ($($t:tt)*) => { $($t)* }; }",
        "two { ($l:tt $b:tt) => { $l $b }; }",
        "kw { ($l:tt $b:block) => { $l $b }; }",
        "blk { ($b:block) => { $b }; }",
        "own { ($e:expr) => { loop { $e; } }; }",
        "body { ($b:block) => { loop $b }; }",
        "closes { ($e:expr) => { || $e }; }",
        "never_closes { ($e:expr) => { || -> ! { $e } }; }",
        "asy { ($e:expr) => { async { $e } }; }",
        "func { ($e:expr) => { pub fn f() { $e } }; }",
        "funcn { ($e:expr) => { pub fn f() -> ! { $e } }; }",
        "letv { ($e:expr) => { let _v = $e; }; }",
        "twice { ($e:expr) => { if g() { $e } else { $e } }; }",
        "outer { ($e:expr) => { id!($e) }; }",
    ];
    let macros: String = macros.iter().map(|m| format!("macro_rules! {m}\n")).collect();
    let functions = "fn g() -> bool { true }\nfn h() -> ! { panic!() }";
    let mut files = vec![
        ("Cargo.toml".to_string(), format!("{MANIFEST_2021}[workspace]\n")),
        (
            "src/lib.rs".to_string(),
            format!("{allowed}#[macro_use]\nmod macros;\n{}", (0..cases.len()).map(|n| format!("mod m{n};\n")).collect::<String>()),
        ),
        ("src/macros.rs".to_string(), macros.clone()),
    ];
    for (n, (code, _)) in cases.iter().enumerate() {
        files.push((format!("src/m{n}.rs"), format!("{code}\n{functions}\n")));
        files.push((format!("examples/e{n}.rs"), format!("{allowed}{macros}{code}\n{functions}\nfn main() {{}}\n")));
    }
    let (theirs, ours) = compare(&files.into_iter().collect()).unwrap_or_else(|e| panic!("it doesn't compile:\n{e}"));
    for (n, (code, want)) in cases.iter().enumerate() {
        for file in [format!("src/m{n}.rs"), format!("examples/e{n}.rs")] {
            let count = |all: &BTreeSet<Found>| all.iter().filter(|f| f.0 == file && f.2 == "clippy::infinite_loop").count();
            assert_eq!((count(&theirs), count(&ours)), (*want, *want), "{file}: {code}");
        }
    }
}

/// #42: seed 610001 at 100 cases. A glob gives no other `String` where the macros that its module calls are seen to write no type and no `use`.
#[test]
fn a_macro_that_writes_no_type_leaves_what_a_glob_gives() {
    // What the module of the glob has, and whether the `String` beside the glob is std's.
    let cases = [
        ("macro_rules! m { () => { pub unsafe fn g() {} }; } m!();", true),
        ("macro_rules! m { ($n:ident, $t:ty) => { pub const $n: $t = 1; }; } m!(A, u8); m! { B, u16 }", true),
        ("pub struct T; macro_rules! m { ($t:ty) => { impl Clone for $t { fn clone(&self) -> Self { T } } }; } m!(T);", true),
        ("macro_rules! m { ($($t:tt)*) => { $($t)* }; } m! { pub fn g() {} }", true),
        ("macro_rules! m { () => { pub struct String; }; } m!();", false),
        ("macro_rules! m { ($($t:tt)*) => { $($t)* }; } m! { pub type String = u8; }", false),
        ("macro_rules! m { ($($t:tt)*) => { $($t)* }; } m! { pub use super::other::*; }", false),
        ("macro_rules! m { () => { pub fn g() {} }; } mod c { macro_rules! m { () => { pub fn h() {} }; } m!(); } m!();", true),
        ("macro_rules! n { () => { pub struct String; }; } macro_rules! m { () => { n!(); }; } m!();", false),
    ];
    let levels = "#![allow(clippy::all)]\n#![warn(clippy::inherent_to_string)]\n";
    let mut files = vec![("Cargo.toml".to_string(), format!("{MANIFEST_2021}[workspace]\n")), ("src/lib.rs".to_string(), String::new())];
    for (n, (module, is_std)) in cases.iter().enumerate() {
        let value = if *is_std { "String::new()" } else { "todo!()" };
        let code = format!(
            "{levels}pub mod other {{ pub struct String; }}\npub mod a {{ {module} }}\npub use self::a::*;\npub struct S;\nimpl S {{\n    \
             pub fn to_string(&self) -> String {{ {value} }}\n}}\nfn main() {{}}\n"
        );
        files.push((format!("examples/e{n}.rs"), code));
    }
    let (theirs, ours) = compare(&files.into_iter().collect()).unwrap_or_else(|e| panic!("it doesn't compile:\n{e}"));
    for (n, (module, is_std)) in cases.iter().enumerate() {
        let is_found =
            |all: &BTreeSet<Found>| all.iter().any(|f| f.0 == format!("examples/e{n}.rs") && f.2 == "clippy::inherent_to_string");
        assert_eq!((is_found(&theirs), is_found(&ours)), (*is_std, *is_std), "{module}");
    }
}

/// #42: seed 81042 of the weekly run. clippy leaves a pattern to `ref_patterns` where that isn't allowed, and what is above a file
/// says so as much as what is in it.
#[test]
fn a_pattern_is_left_to_ref_patterns_by_the_levels_above_its_file() {
    let code = "pub fn f(ref a: u8) -> u8 {\n    *a\n}\npub fn g() -> u8 {\n    let ref x = 1;\n    *x\n}\n";
    let (own, group) = ("clippy::ref_patterns", "clippy::restriction");
    // The manifest's level, the root's attributes, those on the `mod`, and whether `toplevel_ref_arg` has the two.
    for (manifest, root, on_mod, found) in [
        ("", String::new(), String::new(), true),
        ("", format!("#![warn({own})]"), String::new(), false),
        ("", String::new(), format!("#[expect({own})]"), false),
        ("", format!("#![warn({group})]"), format!("#[allow({own})]"), true),
        ("", format!("#![cfg_attr(any(unix, windows), warn({own}))]"), String::new(), false),
        ("", format!("#![cfg_attr(all(unix, windows), warn({own}))]"), String::new(), true),
        ("", String::new(), format!("#[cfg_attr(test, warn({own}))]"), true),
        ("ref_patterns = \"warn\"\n", String::new(), String::new(), false),
        ("ref_patterns = \"warn\"\n", String::new(), format!("#[allow({group})]"), true),
        ("restriction = \"warn\"\n", String::new(), format!("#[allow({group})]"), true),
        ("restriction = \"warn\"\n", format!("#![allow({own})]"), format!("#[deny({own})]"), false),
    ] {
        let files = [
            ("Cargo.toml", format!("{MANIFEST_2021}[lints.clippy]\n{manifest}[workspace]\n")),
            ("src/lib.rs", format!("{root}\n{on_mod}\npub mod a;\n")),
            ("src/a.rs", code.to_string()),
        ];
        let what = format!("{manifest}{root}{on_mod}");
        let files = files.into_iter().map(|(path, text)| (path.to_string(), text)).collect();
        let (theirs, ours) = compare(&files).unwrap_or_else(|e| panic!("{what}: it doesn't compile:\n{e}"));
        let of_it = |all: &BTreeSet<Found>| all.iter().filter(|f| f.2 == "clippy::toplevel_ref_arg").cloned().collect::<BTreeSet<_>>();
        assert_eq!(of_it(&ours), of_it(&theirs), "{what}");
        assert_eq!(of_it(&theirs).len(), if found { 2 } else { 0 }, "{what}: {theirs:?}");
    }
}

/// #42: `core::todo!()` is the crate's own macro where the module has a `core` of the crate's, and std's in the others.
#[test]
fn a_macro_in_the_crate_s_own_core_is_not_std_s() {
    let names = ["unimplemented", "todo", "panic", "print_stdout", "panic_in_result_fn", "disallowed_macros"];
    let lints: String = names.map(|l| format!("{l} = \"warn\"\n")).concat();
    let calls = |core: &str| {
        format!(
            "pub fn a() {{\n    {core}::todo!();\n}}\npub fn b() {{\n    let _ = vec![Some({core}::unimplemented!())];\n}}\n\
             pub fn c() -> Result<(), u8> {{\n    let _ = vec![Some({core}::panic!(\"c\"))];\n    Ok(())\n}}\n\
             pub fn d() -> Result<(), u8> {{\n    {core}::panic!(\"d\");\n}}\npub fn e() {{\n    let _ = {core}::matches!(1, 1);\n}}\n"
        )
    };
    let own = "macro_rules! mine {\n    (\"d\") => {\n        return Ok(())\n    };\n    ($($t:tt)*) => {\n        ()\n    };\n}\n\
               pub(crate) use {mine as matches, mine as panic, mine as println, mine as todo, mine as unimplemented};\n";
    let files = [
        ("Cargo.toml", format!("{MANIFEST_2021}[lints.clippy]\n{lints}[workspace]\n")),
        ("clippy.toml", "disallowed-macros = [\"core::matches\"]\n".to_string()),
        // The root has it, and an inline module of it doesn't.
        (
            "src/lib.rs",
            format!(
                "pub mod core;\npub mod by_use;\npub mod renamed;\npub mod std_s;\npub mod no_std_s;\n{}pub mod inner {{\n{}}}\n",
                calls("core"),
                calls("core")
            ),
        ),
        ("src/core.rs", format!("{own}{}", calls("core"))),
        ("src/by_use.rs", format!("use crate::core;\n{}", calls("core"))),
        (
            "src/renamed.rs",
            "use crate::core as std;\npub fn f() {\n    std::println!(\"a\");\n    ::std::println!(\"a\");\n}\n".to_string(),
        ),
        ("src/std_s.rs", format!("use core;\nextern crate core as alloc;\n{}{}", calls("core").replace("d()", "f()"), "pub fn d() {}\n")),
        ("src/no_std_s.rs", calls("::core")),
    ];
    let files = files.into_iter().map(|(path, text)| (path.to_string(), text)).collect();
    let (theirs, ours) = compare(&files).unwrap_or_else(|e| panic!("it doesn't compile:\n{e}"));
    let of_them = |all: &BTreeSet<Found>| {
        all.iter().filter(|f| names.iter().any(|n| f.2.strip_prefix("clippy::") == Some(n))).cloned().collect::<BTreeSet<_>>()
    };
    assert_eq!(of_them(&ours), of_them(&theirs));
    let count = |file: &str| of_them(&theirs).iter().filter(|f| f.0 == file).count();
    assert_eq!((count("src/by_use.rs"), count("src/renamed.rs")), (0, 1), "{theirs:?}");
    assert!(count("src/lib.rs") >= 5 && count("src/core.rs") >= 5 && count("src/std_s.rs") >= 5, "{theirs:?}");
}

/// Since 1.101.0 clippy finds a panic that a macro of std's is given as a whole value, as it does a `dbg!`. Its
/// `panic_in_result_fn` doesn't find an assertion that is one, and does find one in an expression there.
#[test]
fn a_panic_that_is_a_macro_s_whole_value_is_found() {
    let whole = ["vec![@]", "vec![1, @]", "vec![(@)]", "dbg!(@)", "matches!(@, 1)", "format!(\"{:?}\", @)", "format!(\"{x:?}\", x = @)"];
    let part = ["@", "vec![Some::<u8>(@)]", "vec![&@]", "vec![{ @ }]", "matches!(Some::<u8>(@), None)", "format!(\"{:?}\", Some::<u8>(@))"];
    let calls = [
        ("todo!()", "clippy::todo"),
        ("unimplemented!()", "clippy::unimplemented"),
        ("unreachable!()", "clippy::unreachable"),
        ("panic!(\"a\")", "clippy::panic"),
        ("dbg!(1)", "clippy::dbg_macro"),
    ];
    let mut lines = vec!["#![allow(unused, unreachable_code)]".to_string()];
    let mut want = BTreeSet::new();
    for form in whole.iter().chain(&part) {
        for (call, lint) in calls {
            lines.push(format!("pub fn f{}() {{ let _ = {}; }}", lines.len(), form.replace('@', call)));
            let line = u32::try_from(lines.len()).expect("a small number");
            want.insert(("src/lib.rs".to_string(), line, lint.to_string()));
            // What `dbg!` is given is a finding of its own, and so is the `dbg!`.
            if form.starts_with("dbg!") {
                want.insert(("src/lib.rs".to_string(), line, "clippy::dbg_macro".to_string()));
            }
        }
    }
    let result = "clippy::panic_in_result_fn";
    for (value, found) in [("vec![assert!(true)]", false), ("vec![{ assert!(true); 1 }]", true)] {
        lines.push(format!("pub fn f{}() -> Result<(), u8> {{ let _ = {value}; Ok(()) }}", lines.len()));
        if found {
            want.insert(("src/lib.rs".to_string(), u32::try_from(lines.len()).expect("a small number"), result.to_string()));
        }
    }
    let names: Vec<&str> = calls.iter().map(|(_, lint)| *lint).chain([result]).collect();
    let levels: String = names.iter().map(|l| format!("{} = \"warn\"\n", l.trim_start_matches("clippy::"))).collect();
    let manifest = format!("{MANIFEST_2021}[lints.clippy]\n{levels}[workspace]\n");
    let files = [("Cargo.toml".to_string(), manifest), ("src/lib.rs".to_string(), lines.join("\n") + "\n")].into_iter().collect();
    let (theirs, ours) = compare(&files).unwrap_or_else(|e| panic!("it doesn't compile:\n{e}"));
    let of_them = |all: &BTreeSet<Found>| all.iter().filter(|f| names.contains(&f.2.as_str())).cloned().collect::<BTreeSet<_>>();
    assert_eq!(of_them(&theirs), want);
    assert_eq!(of_them(&ours), want);
}

/// A lint that says nothing for a glob of the crate's own says so.
#[test]
fn a_gap_that_a_glob_makes_names_it() {
    let of_globs = KNOWN.iter().find(|k| k.tag == "glob-in-module").expect("an entry");
    let silent = |lint: &&&str| !Lint::ALL.iter().any(|l| l.name() == **lint && l.gap().contains("glob"));
    assert_eq!(of_globs.lints.iter().filter(silent).collect::<Vec<_>>(), Vec::<&&str>::new());
}

/// #42: seed 420001 at 250 cases. `checked_conversions` goes by the names of the types, and only std's module of the one whose `MAX` is
/// read hides it.
#[test]
fn a_checked_cast_is_found_beside_a_module_with_the_name_of_an_integer() {
    let code = "pub fn f(x: u32) -> bool {\n    x <= i32::MAX as u32\n}\npub fn g() -> i32 {\n    i32::max_value()\n}\n";
    let uses = ["std::fmt as u8", "std::fmt as i32", "std::u32", "std::i32", "std::{i32, u32}"];
    let modules = uses.iter().enumerate().map(|(n, of)| format!("pub mod m{n} {{\nuse {of};\n{code}}}\n"));
    // `i32::max_value()` is deprecated too, which nagz says of the crate's own items alone.
    let lib = format!("#![allow(unused_imports, deprecated)]\n{}", modules.collect::<String>());
    let manifest = format!("{MANIFEST_2021}[lints.clippy]\nchecked_conversions = \"warn\"\n[workspace]\n");
    let files = [("Cargo.toml".to_string(), manifest), ("src/lib.rs".to_string(), lib)].into_iter().collect();
    let (theirs, ours) = compare(&files).unwrap_or_else(|e| panic!("it doesn't compile:\n{e}"));
    assert_eq!(ours, theirs);
    let found = |lint: &str| theirs.iter().filter(|f| f.2 == lint).count();
    assert_eq!((found("clippy::checked_conversions"), found("clippy::legacy_numeric_constants") > 0), (3, true), "{theirs:?}");
}

/// #42: seed 9211. A name that stands alone in another file is an import's only where a glob there leads to the import's module.
#[test]
fn a_glob_that_leads_elsewhere_gives_no_name_of_another_module() {
    let word = "pub fn f(x: u32) -> u32 {\n    x\n}\n";
    // What the module's file has beside the word, and whether the import is unused.
    let cases = [
        ("pub use self::inner::*;\npub mod inner {\n    pub fn g() {}\n}\n", true),
        ("pub use std::cmp::*;\npub fn g(a: u8) -> u8 {\n    min(a, 1)\n}\n", true),
        ("pub enum E {\n    A,\n}\npub use self::E::*;\n", true),
        (
            "pub use self::inner::*;\npub mod inner {\n    pub use std::cmp::*;\n    pub use self::deeper::*;\n    pub mod deeper {\n        pub fn g() {}\n    }\n}\n",
            true,
        ),
        // The glob gives the name of the root, by itself or through another module.
        ("use super as up;\nuse self::up::*;\npub fn g() -> u32::Error {\n    u32::Error\n}\n", false),
        (
            "macro_rules! m {\n    () => {\n        use super::*;\n    };\n}\nm!();\npub use std::cmp::*;\npub fn g() -> u32::Error {\n    u32::Error\n}\n",
            false,
        ),
        (
            "#[cfg(windows)]\nmod up {}\n#[cfg(not(windows))]\nuse super as up;\nuse self::up::*;\npub fn g() -> u32::Error {\n    u32::Error\n}\n",
            false,
        ),
        ("use super::*;\npub fn g() -> u32::Error {\n    u32::Error\n}\n", false),
        ("use self::inner::*;\nmod inner {\n    pub use crate::*;\n}\npub fn g() -> u32::Error {\n    u32::Error\n}\n", false),
        (
            "pub use self::inner::*;\npub mod inner {\n    pub fn g() {}\n}\npub fn h() {\n    use crate::*;\n    let _ = u32::Error;\n}\n",
            false,
        ),
    ];
    for (n, (rest, is_unused)) in cases.into_iter().enumerate() {
        let manifest = format!("{MANIFEST_2021}[workspace]\n");
        let text = if is_unused { format!("{rest}{word}") } else { rest.to_string() };
        let lib = "mod a;\nuse std::fmt as u32;\npub fn top() {}\n".to_string();
        let files = [("Cargo.toml", manifest), ("src/lib.rs", lib), ("src/a.rs", text)];
        let files = files.into_iter().map(|(path, text)| (path.to_string(), text)).collect();
        let (theirs, ours) = compare(&files).unwrap_or_else(|e| panic!("{n}: it doesn't compile:\n{e}"));
        let of = |found: BTreeSet<Found>| found.into_iter().filter(|f| f.2 == "unused_imports" && f.0 == "src/lib.rs").count();
        assert_eq!((of(theirs), of(ours)), (usize::from(is_unused), usize::from(is_unused)), "{n}: {rest}");
    }
}

/// #42: the same in one file. A name in another module in braces is the import's, or the item's, only where a glob there leads to its module.
#[test]
fn a_glob_of_a_module_in_braces_that_leads_elsewhere_gives_no_name_of_the_file() {
    // What is in the root, what is in `mod a`, and whether the import and the function of the root are unused.
    let word = "pub fn f(x: u32) -> u32 {\n    let helper = x;\n    helper\n}\n";
    let uses = "pub fn g() -> u32::Error {\n    helper();\n    u32::Error\n}\n";
    let cases = [
        ("", format!("pub use self::inner::*;\npub mod inner {{\n    pub fn g() {{}}\n}}\n{word}"), true),
        ("", format!("pub use std::cmp::*;\n{word}pub fn g(a: u8) -> u8 {{\n    min(a, 1)\n}}\n"), true),
        ("", format!("pub enum E {{\n    A,\n}}\npub use self::E::*;\n{word}"), true),
        ("pub mod other {\n    pub fn o() {}\n}\n", format!("pub use super::other::*;\n{word}"), true),
        ("", format!("pub mod b {{\n    pub use super::*;\n    {word}}}\n"), true),
        // The glob gives the names of the root: by itself, by another path, through another module, and in a body.
        ("", format!("use super::*;\n{uses}"), false),
        ("", format!("use crate::*;\n{uses}"), false),
        ("", format!("use super::{{*}};\n{uses}"), false),
        ("pub mod other {\n    pub(crate) use super::*;\n}\n", format!("use super::other::*;\n{uses}"), false),
        ("", format!("pub mod b {{\n    use super::super::*;\n    {uses}}}\n"), false),
        ("", "pub use std::cmp::*;\npub fn g() {\n    use crate::*;\n    helper();\n    let _ = u32::Error;\n}\n".to_string(), false),
        ("macro_rules! m {\n    () => {\n        use crate::*;\n    };\n}\n", format!("m!();\npub use std::cmp::*;\n{uses}"), false),
        (
            "macro_rules! m {\n    () => {\n        use crate::*;\n    };\n}\n",
            "pub use std::cmp::*;\npub fn g() {\n    m!();\n    helper();\n    let _ = u32::Error;\n}\n".to_string(),
            false,
        ),
    ];
    for (n, (root, of_a, is_unused)) in cases.into_iter().enumerate() {
        let lib = format!("use std::fmt as u32;\nfn helper() {{}}\n{root}pub mod a {{\n{of_a}}}\n");
        let files = [("Cargo.toml", format!("{MANIFEST_2021}[workspace]\n")), ("src/lib.rs", lib)];
        let files = files.into_iter().map(|(path, text)| (path.to_string(), text)).collect();
        let (theirs, ours) = compare(&files).unwrap_or_else(|e| panic!("{n}: it doesn't compile:\n{e}"));
        let of = |found: BTreeSet<Found>| {
            let is_one = |f: &Found| (f.1, f.2.as_str()) == (1, "unused_imports") || (f.1, f.2.as_str()) == (2, "dead_code");
            found.into_iter().filter(is_one).count()
        };
        let want = if is_unused { 2 } else { 0 };
        assert_eq!((of(theirs), of(ours)), (want, want), "{n}: {root}{of_a}");
    }
}

/// #42: seed 9825. A type that an item has as a parameter is none of the module's, whatever an import there is called.
#[test]
fn a_parameter_hides_the_import_of_its_name() {
    // What is beside the import, and how many of the imports are unused.
    let cases = [
        ("pub fn f<short>(a: short) -> short {\n    a\n}\n", 1),
        (
            "pub struct S<short>(pub Vec<short>);\nimpl<short: Clone> S<short> {\n    pub fn g(&self) -> Vec<short> {\n        self.0.clone()\n    }\n}\n",
            1,
        ),
        ("pub trait T<short> {\n    fn g(&self) -> short;\n}\n", 1),
        ("pub fn f<short: Iterator>(a: short) -> Option<short::Item> {\n    a.last()\n}\n", 1),
        // Another item, a value of the name, a path in an expression and one that names the module beside the parameter.
        ("pub fn f<short>(a: short) -> short {\n    a\n}\npub fn g() -> short::Result {\n    Ok(())\n}\n", 0),
        ("pub fn f<T>(a: T) -> (T, short::Error) {\n    (a, short::Error)\n}\n", 0),
        (
            "pub mod m {\n    pub fn f<short>(a: short) -> short {\n        a\n    }\n    pub fn g() -> super::short::Result {\n        Ok(())\n    }\n}\n",
            0,
        ),
        // An import in the item is nearer than its parameter, which hides the one outside. The parameter of an item beside it is nearer still.
        ("pub fn f<short>(a: short) -> short {\n    use std::fmt as short;\n    let _x: short::Result = Ok(());\n    a\n}\n", 1),
        (
            "pub struct S<T>(pub T);\nimpl<short> S<short> {\n    pub fn g(&self) {\n        use std::fmt as short;\n        let _x: short::Result = Ok(());\n    }\n}\n",
            1,
        ),
        ("pub fn f() -> u8 {\n    use std::fmt as short;\n    fn g<short>(a: short) -> short {\n        a\n    }\n    g(1)\n}\n", 2),
    ];
    for (n, (rest, unused)) in cases.into_iter().enumerate() {
        let lib = format!("#![allow(non_camel_case_types)]\nuse std::fmt as short;\n{rest}");
        let files = [("Cargo.toml", format!("{MANIFEST_2021}[workspace]\n")), ("src/lib.rs", lib)];
        let files = files.into_iter().map(|(path, text)| (path.to_string(), text)).collect();
        let (theirs, ours) = compare(&files).unwrap_or_else(|e| panic!("{n}: it doesn't compile:\n{e}"));
        let of = |found: BTreeSet<Found>| found.into_iter().filter(|f| f.2 == "unused_imports").count();
        assert_eq!((of(theirs), of(ours)), (unused, unused), "{n}: {rest}");
    }
}

/// #42: a macro of another file may write a glob beside a name, in a body or among the items of a module.
#[test]
fn a_glob_that_a_macro_writes_may_give_a_name() {
    let none = "macro_rules! none {\n    () => {\n        let _ = 1;\n    };\n}\n";
    let up = "macro_rules! up {\n    () => {\n        use super::*;\n    };\n}\n";
    // The `use` after a bracket, and after a variable.
    let in_brackets = "macro_rules! up {\n    () => (use super::*;);\n}\n";
    let of_a_list = "macro_rules! up {\n    () => { up!(super); };\n    ($($m:ident)*) => { $(use $m::*;)* };\n}\n";
    let after_a_variable = "macro_rules! up {\n    () => { up!(pub(self)); };\n    ($v:vis) => { $v use super::*; };\n}\n";
    // What is in the module beside the function, and whether it is one in braces.
    let of_body = "pub fn g() {\n    up!();\n    none!();\n    helper();\n}\n";
    let of_items = "up!();\npub fn g() {\n    none!();\n    helper();\n}\n";
    let beside_another = format!("pub use std::cmp::*;\n{of_body}");
    let cases = [
        (up, of_body),
        (up, of_items),
        (up, &beside_another),
        (in_brackets, &beside_another),
        (of_a_list, &beside_another),
        (after_a_variable, &beside_another),
    ];
    for (up, rest) in cases {
        for is_a_file in [false, true] {
            let x =
                if is_a_file { "fn helper() {}\npub mod a;\n".to_string() } else { format!("fn helper() {{}}\npub mod a {{\n{rest}}}\n") };
            let mut files = vec![
                ("Cargo.toml", format!("{MANIFEST_2021}[workspace]\n")),
                ("src/lib.rs", "#[macro_use]\nmod m;\npub mod x;\n".to_string()),
                ("src/m.rs", format!("{up}{none}")),
                ("src/x.rs", x),
            ];
            files.extend(is_a_file.then(|| ("src/x/a.rs", rest.to_string())));
            let files = files.into_iter().map(|(path, text)| (path.to_string(), text)).collect();
            let (theirs, ours) = compare(&files).unwrap_or_else(|e| panic!("it doesn't compile:\n{e}\n{up}{rest}"));
            let of = |found: BTreeSet<Found>| found.into_iter().filter(|f| f.2 == "dead_code" || f.2 == "unused_imports").count();
            assert_eq!((of(theirs), of(ours)), (0, 0), "in a file: {is_a_file}\n{up}{rest}");
        }
    }
}

/// #42: seeds 9431 and 9448. Clippy asks what is around a struct or a function whether it is test code: its own `#[cfg(test)]` doesn't count.
#[test]
fn the_cfg_test_of_an_item_itself_makes_it_no_test_code() {
    let array = "struct S { x: u8, y: [u8; 0] }";
    let param = "fn f(_: impl Clone) {}";
    let test = "#[cfg(test)]";
    let mut lib = "#![allow(dead_code)]\n#![warn(clippy::trailing_empty_array, clippy::impl_trait_in_params)]\npub struct T;\n".to_string();
    let mut found = 0;
    for (n, (text, count)) in [
        (format!("{test}\npub {array}\n{test}\npub {param}"), 2),
        (format!("pub mod a {{\n{test}\npub {array}\n{test}\npub {param}\n}}"), 2),
        (format!("{test}\npub mod a {{\n{test}\npub {array}\npub {param}\n}}"), 0),
        (format!("pub fn g() {{\n{test}\n{array}\n}}"), 1),
        (format!("{test}\npub fn g() {{\n{array}\n}}"), 0),
        (format!("#[test]\nfn g() {{\n{array}\n}}"), 0),
        (format!("impl super::T {{\n{test}\npub fn a(_: impl Clone) {{}}\n}}"), 1),
        (format!("{test}\nimpl super::T {{\npub fn b(_: impl Clone) {{}}\n}}"), 0),
    ]
    .into_iter()
    .enumerate()
    {
        lib += &format!("pub mod m{n} {{\n{text}\n}}\n");
        found += count;
    }
    let files = [("Cargo.toml", format!("{MANIFEST_2021}[workspace]\n")), ("src/lib.rs", lib)];
    let files = files.into_iter().map(|(path, text)| (path.to_string(), text)).collect();
    let (theirs, ours) = compare(&files).unwrap_or_else(|e| panic!("it doesn't compile:\n{e}"));
    let of = |lint: &str| theirs.iter().filter(|f| f.2 == lint).count();
    assert_eq!((of("clippy::trailing_empty_array") + of("clippy::impl_trait_in_params"), &ours), (found, &theirs));
}

/// #42: seeds 9501 and 9510. The sum of `a = a + b` is one of `string_add` where `string_add_assign` is allowed there, whatever it is elsewhere.
#[test]
fn a_sum_that_is_assigned_goes_by_the_level_of_the_other_lint_there() {
    let body = "x = x + \"a\"; x";
    let assign = |level: &str| format!("#[{level}(clippy::string_add_assign)]");
    let mut lib = "#![warn(clippy::string_add)]\n".to_string();
    for (n, (attr, body)) in [
        (String::new(), body.to_string()),
        (assign("warn"), body.to_string()),
        (assign("allow"), body.to_string()),
        (assign("expect"), body.to_string()),
        (assign("warn"), format!("{} {{ x = x + \"a\"; }} x", assign("allow"))),
        (format!("{}\n#[allow(clippy::string_add)]", assign("warn")), body.to_string()),
        ("#[cfg_attr(test, warn(clippy::string_add_assign))]".to_string(), body.to_string()),
        (assign("warn"), "x = (x + \"a\") + \"b\"; x".to_string()),
        (assign("allow"), "x = (x + \"a\"); x".to_string()),
    ]
    .into_iter()
    .enumerate()
    {
        lib += &format!("{attr}\npub fn f{n}(mut x: String) -> String {{\n{body}\n}}\n");
    }
    let files = [("Cargo.toml", format!("{MANIFEST_2021}[workspace]\n")), ("src/lib.rs", lib)];
    let files = files.into_iter().map(|(path, text)| (path.to_string(), text)).collect();
    let (theirs, ours) = compare(&files).unwrap_or_else(|e| panic!("it doesn't compile:\n{e}"));
    let of = |found: &BTreeSet<Found>| found.iter().filter(|f| f.2.starts_with("clippy::string_add")).cloned().collect::<BTreeSet<_>>();
    assert_eq!(of(&ours), of(&theirs));
    let count = |lint: &str| theirs.iter().filter(|f| f.2 == lint).count();
    assert!(count("clippy::string_add") > 4 && count("clippy::string_add_assign") > 2, "{theirs:?}");
}

/// #42: seed 9459. A call of a macro that the file has, and that writes no module, loads no file, whatever another crate beside it loads.
#[test]
fn a_macro_that_writes_no_module_hides_no_unused_import() {
    let files = [
        ("Cargo.toml", format!("{MANIFEST_2021}[workspace]\n")),
        ("src/lib.rs", "use std::fmt as u21;\nmacro_rules! m {\n    () => {\n        pub fn g() {}\n    };\n}\nm!();\n".to_string()),
        ("src/bin/tool/main.rs", "#[path = \"b.rs\"]\nmod a;\nfn main() {\n    a::f();\n}\n".to_string()),
        ("src/bin/tool/b.rs", "pub fn f() {}\n".to_string()),
    ];
    let files = files.into_iter().map(|(path, text)| (path.to_string(), text)).collect();
    let (theirs, ours) = compare(&files).unwrap_or_else(|e| panic!("it doesn't compile:\n{e}"));
    assert_eq!((theirs.iter().filter(|f| f.2 == "unused_imports").count(), &ours), (1, &theirs));
}

/// #42: the attributes on a `mod` and those in its file are one list to rustc, in each build.
#[test]
fn a_level_on_a_mod_and_in_its_file_is_a_duplicated_attribute() {
    let allow = "allow(dead_code)";
    let of_test = "cfg_attr(test, allow(dead_code))";
    let cases = [
        (allow, allow, true),
        ("allow(dead_code, unused_mut)", "allow(\n    unused_variables,\n    unused_mut, dead_code\n)", true),
        (allow, "allow(dead_code)]\n#![allow(dead_code)", true),
        ("allow(dead_code, reason = \"a\")", "allow(dead_code, reason = \"b\")", true),
        ("allow(dead_code)]\n#[allow(dead_code)", allow, true),
        ("cfg(test)]\n#[allow(dead_code)", allow, true),
        (of_test, allow, true),
        (allow, of_test, true),
        ("cfg_attr(feature = \"off\", allow(dead_code))", allow, false),
        (of_test, "cfg_attr(not(test), allow(dead_code))", false),
        ("warn(dead_code)", allow, false),
        ("allow(unused_mut)", allow, false),
        ("allow(dead_code, clippy::duplicated_attributes)", allow, false),
        (allow, "allow(dead_code, clippy::duplicated_attributes)", false),
        ("allow(clippy::all)", "allow(clippy::all)", false),
    ];
    let mut files = std::collections::BTreeMap::new();
    let mut lib = String::new();
    for (n, (on_mod, in_file, _)) in cases.iter().enumerate() {
        lib += &format!("#[{on_mod}]\nmod m{n};\n");
        files.insert(format!("src/m{n}.rs"), format!("//! Docs.\n#![{in_file}]\npub fn f() {{}}\n"));
    }
    // One around the `mod` isn't on it.
    lib += "#[allow(dead_code)]\nmod outer {\n    mod nested;\n}\n";
    files.insert("src/outer/nested.rs".to_string(), "#![allow(dead_code)]\npub fn f() {}\n".to_string());
    files.insert("src/lib.rs".to_string(), lib);
    files.insert("Cargo.toml".to_string(), format!("{MANIFEST_2021}[features]\noff = []\n[workspace]\n"));
    let (theirs, ours) = compare(&files).unwrap_or_else(|e| panic!("it doesn't compile:\n{e}"));
    let of = |found: BTreeSet<Found>| found.into_iter().filter(|f| f.2 == "clippy::duplicated_attributes").collect::<BTreeSet<_>>();
    let (theirs, ours) = (of(theirs), of(ours));
    assert_eq!(ours, theirs);
    let has = |name: &str| theirs.iter().any(|(file, _, _)| *file == format!("src/{name}.rs"));
    for (n, (on_mod, in_file, found)) in cases.iter().enumerate() {
        assert_eq!(has(&format!("m{n}")), *found, "{on_mod}, {in_file}");
    }
    assert!(!has("outer/nested"));
}

/// What the macros of a file write for the crate to export, in each place that a call may be in.
const EXPORTED_BY_MACROS: &str = r#"#![allow(dead_code, unused, clippy::all)]
#![warn(clippy::missing_inline_in_public_items, clippy::exhaustive_enums, clippy::exhaustive_structs)]
macro_rules! plain {
    () => {
        pub fn p1() {}
        pub enum PE { A }
        pub struct PS;
        #[inline]
        pub fn p2() {}
        fn p3() {}
        #[non_exhaustive]
        pub enum PF { A }
    };
}
plain!();
macro_rules! named {
    ($n:ident, $s:ident, $e:ident) => {
        pub fn $n() {}
        pub struct $s;
        pub enum $e { A }
    };
}
named!(n1, N2, N3);
named!(n4, N5, N6);
macro_rules! given {
    ($i:item) => { $i };
}
given!(pub fn g1() {});
given! {
    pub enum G2 { A }
}
given! { pub struct G3; }
macro_rules! tokens {
    ($($t:tt)*) => { $($t)* };
}
tokens! {
    pub fn t1() {}
    pub struct T2;
    impl T2 {
        pub fn t3() {}
    }
}
macro_rules! attrs {
    ($(#[$m:meta])* $n:ident) => { $(#[$m])* pub fn $n() {} };
}
attrs!(a1);
attrs!(#[inline] a2);
attrs!(#[doc = "x"] a3);
#[allow(clippy::missing_inline_in_public_items)]
mod quiet { macro_rules! q { () => { pub fn q1() {} }; } q!(); }
pub use quiet::*;
mod hidden { macro_rules! h { ($n:ident) => {
    pub fn $n() {}
}; } h!(h1); h!(h2); }
pub use hidden::h1;
mod private { macro_rules! h { ($n:ident) => {
    pub fn $n() {}
}; } h!(h1); }
macro_rules! ty {
    ($n:ident) => {
        pub struct $n(pub u8);
        impl $n {
            pub fn new() {}
        }
        impl Clone for $n {
            fn clone(&self) -> Self { $n(0) }
        }
        pub trait Tr {
            fn tr() {}
        }
        impl Tr for $n {
            fn tr() {}
        }
    };
}
ty!(Ty);
pub struct Own(u8);
struct Priv(u8);
macro_rules! methods {
    ($($t:ty),*) => { $(impl Tr for $t {
        fn tr() {}
    })* };
}
methods!(Own, Priv);
macro_rules! inside {
    () => {
        pub fn inside() {}
    };
}
impl Own { inside!(); }
impl Priv { inside!(); }
macro_rules! outer {
    () => { inner_one!(); };
}
macro_rules! inner_one {
    () => {
        pub fn i1() {}
    };
}
outer!();
macro_rules! module {
    ($n:ident) => {
        pub mod $n {
            pub fn m1() {}
            pub struct M2;
        }
    };
}
module!(mm);
macro_rules! gated {
    () => {
        #[cfg(any())]
        pub fn c1() {}
        #[cfg(test)]
        pub fn c2() {}
        #[cfg_attr(all(), inline)]
        pub fn c3() {}
        #[allow(clippy::missing_inline_in_public_items)]
        pub fn c4() {}
    };
}
gated!();
#[cfg(any())]
plain!();
macro_rules! asyncs {
    ($q:tt $n:ident) => {
        pub $q fn $n() {}
    };
}
asyncs!(async as1);
asyncs!(const as2);
"#;

/// Imports that nothing uses, by whether the crate exports them, and globs of a module in the same file.
const EXPORTED_IMPORTS: &str = "#![allow(dead_code, unused_macros, clippy::all)]
mod a01 { mod b { pub fn f01() {} } pub use self::b::f01; }
mod a02 { pub mod b { pub fn f02() {} } pub use self::b::*; }
pub mod a03 { mod b { pub fn f03() {} } pub use self::b::f03; }
pub mod a04 { mod b { pub fn f04() {} } pub use self::b::*; }
pub mod a05 { pub mod b { } pub use self::b::*; }
mod a06 { mod b { pub fn f06() {} } pub use self::b::f06; } pub use a06::*;
mod a07 { mod b { pub fn f07() {} } pub use self::b::*; } pub use a07::*;
mod a08 { mod b { pub fn f08() {} } pub use self::b::*; } pub mod c08 { pub fn g() { crate::a08::f08(); } }
mod a09 { mod b { pub fn f09() {} } pub use self::b::*; }
mod a10 { pub mod b { pub use std::fmt as f10; } } pub use a10::b as b10;
mod a11 { mod b { fn f11() {} } pub use self::b::*; }
mod a12 { mod b { pub enum E12 { A } } use b::*; }
mod a13 { mod b { pub(super) fn f13() {} } use b::*; pub fn g() { f13() } }
pub fn a14() { pub use std::fmt as f14; }
mod a15 { mod b { pub fn f15() {} pub mod c { pub fn h15() {} } } use b::{f15, c::*}; }
mod a16 { mod b { pub fn f16() {} } pub(crate) use b::*; }
mod a17 { mod b { pub fn f17() {} } pub use b::f17 as g17; } use a17::g17 as h17;
mod a18 { mod b { pub fn f18() {} } pub use b::*; #[cfg(test)] mod t { #[test] fn t() { super::f18(); } } }
mod a19 { mod b { pub fn f19() {} } pub use b::*; } mod c19 { pub use crate::a19::*; } pub use c19::*;
mod a20 { mod b { pub fn f20() {} } pub use b::*; } pub fn d20() { use crate::a20::*; f20() }
mod a21 { mod b { pub fn f21() {} } pub use b::*; mod t { use super::*; pub fn g() { f21() } } }
mod a22 { mod b { #[derive(Debug, Clone)] pub enum E22 { A } } use b::*; pub fn g() { let _ = format!(\"{:?}\", E22::A); } }
mod a23 { mod b { pub const F23: u8 = 1; } use b::*; pub fn g() { println!(\"{F23}\"); } }
mod a24 { mod b { pub const F24: u8 = 1; } use b::*; macro_rules! m { () => { F24 } } pub fn g() -> u8 { m!() } }
mod a25 { mod b { pub mod f25 { pub fn q() {} } } pub use b::*; } pub fn d25() { a25::f25::q() }
mod a26 { pub mod b { mod i { pub fn f26() {} } pub use self::i::*; } } pub use a26::b as b26;
mod a27 { mod b { pub fn f27() {} } mod c { pub fn g27() {} } use {b::*, c::*}; pub fn g() { f27() } }
mod a28 { mod b { pub fn f28() {} } pub use b::*; } mod e28 { pub use crate::a28::f28 as m28; } pub fn d28() { e28::m28() }
mod a29 { mod b { pub fn f29() {} } #[allow(unused_imports)] pub use b::*; }
mod a30 { mod b { pub fn f30() {} } #[cfg(any())] use b::*; #[cfg(test)] use b::*; }
mod a31 { mod b { pub type F31 = u8; } use b::*; pub fn g<T: Into<F31>>(_: T) {} }
mod a32 { mod b { pub(crate) mod k { pub(crate) fn f32() {} } } pub(crate) use b::k::*; } pub fn d32() { a32::f32() }
mod a33 { pub use std::{}; }
pub mod a34 { pub use std::{}; }
mod a35 { pub use std::fmt as f35; pub mod inner { pub fn g(_: super::f35::Error) {} } }
mod a36 { mod b { pub fn f36() {} pub fn g36() { f36() } } use b::*; }
";

/// #42: seeds 910042 and 77123. rustc says nothing of an import that other crates can name, and whether it is `pub` isn't the question.
#[test]
fn an_import_is_unused_unless_the_crate_exports_it() {
    let files = [("Cargo.toml", format!("{MANIFEST_2021}[workspace]\n")), ("src/lib.rs", EXPORTED_IMPORTS.to_string())];
    let files = files.into_iter().map(|(path, text)| (path.to_string(), text)).collect();
    let (theirs, ours) = compare(&files).unwrap_or_else(|e| panic!("it doesn't compile:\n{e}"));
    assert_eq!(ours, theirs);
    let lines: Vec<u32> = theirs.iter().filter(|f| f.2 == "unused_imports").map(|f| f.1).collect();
    assert_eq!(lines, [2, 3, 6, 10, 12, 13, 15, 16, 17, 18, 19, 28, 31, 34, 35, 37]);
}

/// Two globs of one module: rustc has the item by the first of them, which the second may export.
const GLOBS_OF_ONE_MODULE: &str = "pub mod b1 { use self::a::*; pub use self::a::*; mod a { pub fn f() {} } }
pub mod b2 { pub use self::a::*; use self::a::*; mod a { pub fn f() {} } }
pub mod b3 { use self::a::*; use self::a::*; pub use self::a::*; mod a { pub fn f() {} } }
pub mod b4 { use self::a::*; pub(crate) use self::a::*; mod a { pub fn f() {} } }
pub mod b5 { pub(crate) use self::a::*; pub use self::a::*; mod a { pub fn f() {} } }
pub mod b6 { use self::a::*; pub use crate::b6::a::*; mod a { pub fn f() {} } }
pub mod b7 { use self::a::*; mod b { pub use super::a::f; } pub use self::b::*; mod a { pub fn f() {} } }
pub mod b8 { use self::a::*; mod b { pub fn g() {} } pub use self::b::*; mod a { pub fn f() {} } }
pub mod b9 { use self::a::*; pub use std::fmt::*; mod a { pub fn f() {} } }
pub mod b10 { use self::a::*; pub mod n { pub use super::a::*; } mod a { pub fn f() {} } }
pub mod b11 { use self::a::*; pub use self::a::f; mod a { pub fn f() {} } }
pub mod b12 { use self::{a::*}; pub use self::{a::{*}}; mod a { pub fn f() {} pub fn g() {} } }
mod b13 { use self::a::*; pub use self::a::*; mod a { pub fn f() {} } }
mod b14 { use self::a::*; pub use self::a::*; pub mod a { pub fn f() {} } } pub use b14::*;
pub mod b15 { use a::*; pub use self::a::*; mod a { pub fn f() {} } }
pub mod b16 { use self::a::*; pub use self::a::*; mod a { pub fn f() {} } pub fn g() { f() } }
";

/// #42, seed 18002: of the modules that a module's globs name, the one of the first glob gives a name that two have, and other crates have it
/// where any glob of that module is `pub`. Every order of up to three globs of two modules, for the crate or not, in both builds or in one.
#[test]
fn the_first_glob_gives_a_name_however_often_a_module_is_named() {
    let globs: Vec<(&str, &str, &str)> = ["a", "b"]
        .into_iter()
        .flat_map(|of| ["", "pub "].map(|vis| (of, vis)))
        .flat_map(|(of, vis)| ["", "#[cfg(test)] ", "#[cfg(not(test))] "].map(|cfg| (of, vis, cfg)))
        .collect();
    let mut orders: Vec<Vec<(&str, &str, &str)>> = vec![Vec::new()];
    let mut from = 0;
    for _ in 0..3 {
        let to = orders.len();
        for order in from..to {
            orders.extend(globs.iter().map(|glob| orders[order].iter().copied().chain([*glob]).collect::<Vec<_>>()).collect::<Vec<_>>());
        }
        from = to;
    }
    let (mut lib, mut of_line) = (String::new(), Vec::new());
    for (n, order) in orders.iter().enumerate() {
        let uses: Vec<String> = order.iter().map(|(of, vis, cfg)| format!("{cfg}{vis}use self::{of}::*;")).collect();
        lib += &format!("pub mod m{n} {{ mod a {{ pub fn f() {{}} }}\nmod b {{ pub fn f() {{}} }}\n{} }}\n", uses.join(" "));
        let has_a_cfg = order.iter().any(|(.., cfg)| !cfg.is_empty());
        of_line.extend([(format!("a of {uses:?}"), has_a_cfg), (format!("b of {uses:?}"), has_a_cfg), (String::new(), false)]);
    }
    let manifest = format!("{MANIFEST_2021}[lints.clippy]\nmissing_inline_in_public_items = \"warn\"\n[workspace]\n");
    let files = [("Cargo.toml", manifest), ("src/lib.rs", lib)];
    let files = files.into_iter().map(|(path, text)| (path.to_string(), text)).collect();
    let (theirs, ours) = compare(&files).unwrap_or_else(|e| panic!("it doesn't compile:\n{e}"));
    let of = |found: BTreeSet<Found>| {
        let lines = found.into_iter().filter(|f| f.2 == "clippy::missing_inline_in_public_items").map(|f| f.1);
        lines.map(|line| &of_line[line as usize - 1]).collect::<BTreeSet<_>>()
    };
    let (theirs, ours) = (of(theirs), of(ours));
    let missed: Vec<_> = theirs.difference(&ours).collect();
    let extra: Vec<_> = ours.difference(&theirs).collect();
    assert!(missed.is_empty(), "clippy alone: {missed:#?}");
    // Also what two globs hide between them, each in one build.
    assert!(extra.is_empty(), "nagz alone: {extra:#?}");
    assert!(theirs.len() > 1000, "{} of clippy", theirs.len());
}

/// #42: seed 1002, which had a finding of nagz alone.
#[test]
fn a_glob_is_exported_by_a_pub_one_after_it() {
    let files = [("Cargo.toml", format!("{MANIFEST_2021}[workspace]\n")), ("src/lib.rs", GLOBS_OF_ONE_MODULE.to_string())];
    let files = files.into_iter().map(|(path, text)| (path.to_string(), text)).collect();
    let (theirs, ours) = compare(&files).unwrap_or_else(|e| panic!("it doesn't compile:\n{e}"));
    assert_eq!(ours, theirs);
    let lines: Vec<u32> = theirs.iter().filter(|f| f.2 == "unused_imports").map(|f| f.1).collect();
    assert_eq!(lines, [2, 3, 4, 8, 9, 10, 11, 13]);
}

/// The same with one of them under a `cfg`: `on` is a feature that is on, and `off` one that isn't.
const GLOBS_UNDER_A_CFG: &str = "#![allow(clippy::all)]
pub mod a1 { use self::a::*; #[cfg(feature = \"off\")] pub use self::a::*; mod a { pub fn f() {} } }
pub mod a2 { use self::a::*; #[cfg(feature = \"on\")] pub use self::a::*; mod a { pub fn f() {} } }
pub mod a3 { use self::a::*; #[cfg(any())] pub use self::a::*; #[cfg(feature = \"on\")] pub use self::a::*; mod a { pub fn f() {} } }
pub mod a4 { use self::a::*; #[cfg(feature = \"off\")] pub use self::a::*; #[cfg(any())] pub use self::a::*; mod a { pub fn f() {} } }
pub mod a5 { #[cfg(feature = \"on\")] use self::a::*; #[cfg(feature = \"on\")] pub use self::a::*; mod a { pub fn f() {} } }
#[cfg(feature = \"on\")] pub mod a6 { use self::a::*; pub use self::a::*; mod a { pub fn f() {} } }
pub mod a7 { use self::a::*; #[cfg_attr(all(), cfg(feature = \"off\"))] pub use self::a::*; mod a { pub fn f() {} } }
pub mod a8 { use self::a::*; #[cfg(test)] pub use self::a::*; mod a { pub fn f() {} } }
pub mod a9 { use self::a::*; #[cfg(all(test, feature = \"off\"))] pub use self::a::*; mod a { pub fn f() {} } }
pub mod b1 { #[cfg(feature = \"off\")] use self::a::*; use self::a::*; pub use self::a::*; mod a { pub fn f() {} } }
pub mod b2 { #[cfg(feature = \"on\")] use self::a::*; use self::a::*; pub use self::a::*; mod a { pub fn f() {} } }
pub mod b3 { #[cfg(feature = \"off\")] use self::a::*; use self::a::*; mod a { pub fn f() {} pub fn g() {} } #[cfg(feature = \"off\")] pub use self::a::*; }
pub mod b4 { #[cfg(feature = \"off\")] pub use self::a::*; use self::a::*; mod a { pub fn f() {} } }
";

/// #42: a build here exports a glob only by one that it has.
#[test]
fn a_glob_is_not_exported_by_one_under_a_cfg_that_is_off() {
    let manifest = format!("{MANIFEST_2021}[features]\ndefault = [\"on\"]\non = []\noff = []\n[workspace]\n");
    let files = [("Cargo.toml".to_string(), manifest), ("src/lib.rs".to_string(), GLOBS_UNDER_A_CFG.to_string())].into_iter().collect();
    let (theirs, ours) = compare(&files).unwrap_or_else(|e| panic!("it doesn't compile:\n{e}"));
    assert_eq!(ours, theirs);
    let lines: Vec<u32> = theirs.iter().filter(|f| f.2 == "unused_imports").map(|f| f.1).collect();
    assert_eq!(lines, [2, 5, 8, 9, 10, 12, 13, 14]);
}

/// Each line has what its own code under a `cfg` names; `on` is a feature that is on, and `off` one that isn't.
const NAMED_UNDER_A_CFG: &str = "#![allow(clippy::all)]
pub mod a1 { macro_rules! m1 { () => {}; } #[cfg(feature = \"off\")] pub fn g() { m1!(); } }
pub mod a2 { macro_rules! m2 { () => {}; } #[cfg(feature = \"on\")] pub fn g() { m2!(); } }
pub mod a3 { macro_rules! m3 { () => {}; } #[cfg(any())] pub fn g() { m3!(); } }
pub mod a4 { macro_rules! m4 { () => {}; } #[cfg(not(feature = \"off\"))] #[cfg(feature = \"off\")] pub fn g() { m4!(); } }
pub mod a5 { macro_rules! m5 { () => {}; } #[cfg(all(test, feature = \"off\"))] pub fn g() { m5!(); } }
pub mod a6 { macro_rules! m6 { () => {}; } #[cfg(all(test, feature = \"on\"))] pub fn g() { m6!(); } }
pub mod a7 { macro_rules! m7 { () => {}; } #[cfg(not(test))] pub fn g() { m7!(); } #[cfg(test)] pub fn g() { m7!(); } }
pub mod a8 { macro_rules! m8 { () => {}; } pub fn g() { #[cfg(feature = \"off\")] m8!(); } }
pub mod a9 { macro_rules! m9 { () => {}; } pub fn g() { #[cfg(feature = \"off\")] { m9!(); } } }
pub mod a10 { macro_rules! m10 { () => {}; } pub mod n { #![cfg(feature = \"off\")] pub fn g() { m10!(); } } }
pub mod a11 { macro_rules! m11 { () => {}; } #[cfg(feature = \"off\")] pub fn g() { m11!(); } pub fn h() { m11!(); } }
pub mod a12 { macro_rules! m12 { () => {}; } #[cfg(feature = \"off\")] pub fn g() { m12!(); } #[cfg(feature = \"on\")] pub fn h() { m12!(); } }
#[cfg(feature = \"off\")] pub mod a13 { macro_rules! m13 { () => {}; } pub fn g() { m13!(); } }
#[cfg(feature = \"on\")] pub mod a14 { macro_rules! m14 { () => {}; } pub fn g() { m14!(); } }
pub mod a15 { macro_rules! m15 { () => {}; } #[cfg_attr(all(), cfg(feature = \"off\"))] pub fn g() { m15!(); } }
pub mod a16 { macro_rules! m16 { () => {}; } #[cfg_attr(feature = \"off\", cfg(any()))] pub fn g() { m16!(); } }
pub mod a17 { macro_rules! m17 { () => {}; } #[cfg(feature = \"off\")] macro_rules! n { () => { m17!() }; } }
pub mod b1 { use std::fmt; #[cfg(feature = \"off\")] pub fn g(_: fmt::Error) {} }
pub mod b2 { use std::fmt; #[cfg(feature = \"on\")] pub fn g(_: fmt::Error) {} }
pub mod b3 { use std::fmt; pub struct S { #[cfg(feature = \"off\")] pub a: fmt::Error } }
pub mod b4 { use std::fmt; pub fn g(a: u8) { match a { #[cfg(feature = \"off\")] 0 => drop(fmt::Error), _ => {} } } }
pub mod b5 { #[cfg(feature = \"on\")] use std::fmt; #[cfg(feature = \"on\")] pub fn g(_: fmt::Error) {} }
pub mod b6 { use std::{fmt, rc}; #[cfg(feature = \"off\")] pub fn g(_: fmt::Error) {} pub fn h(_: rc::Rc<u8>) {} }
pub mod b7 { use self::a::*; mod a { pub fn f() {} pub fn h() {} } #[cfg(feature = \"off\")] pub fn g() { f() } }
pub mod b8 { use self::a::*; mod a { pub fn f() {} pub fn h() {} } #[cfg(feature = \"off\")] pub fn g() { f() } pub fn i() { h() } }
pub mod c1 { fn f() {} #[cfg(feature = \"off\")] pub fn g() { f() } }
pub mod c2 { fn f() {} #[cfg(feature = \"on\")] pub fn g() { f() } }
pub mod c3 { struct S; #[cfg(feature = \"off\")] impl Drop for S { fn drop(&mut self) {} } pub fn g() { let _ = S; } }
pub mod c4 { const N: u8 = 1; pub fn g() -> u8 { #[cfg(feature = \"off\")] return N; #[cfg(not(feature = \"off\"))] 2 } }
";

/// #42: seeds 31337 and 1001. What no build here has names nothing.
#[test]
fn what_only_code_under_a_cfg_that_is_off_names_is_unused() {
    let manifest = format!("{MANIFEST_2021}[features]\ndefault = [\"on\"]\non = []\noff = []\n[workspace]\n");
    let files = [("Cargo.toml".to_string(), manifest), ("src/lib.rs".to_string(), NAMED_UNDER_A_CFG.to_string())].into_iter().collect();
    let (theirs, ours) = compare(&files).unwrap_or_else(|e| panic!("it doesn't compile:\n{e}"));
    assert_eq!(ours, theirs);
    let lines = |lint: &str| -> Vec<u32> { theirs.iter().filter(|f| f.2 == lint).map(|f| f.1).collect() };
    assert_eq!(lines("unused_macros"), [2, 4, 5, 6, 7, 9, 10, 11, 16, 18]);
    assert_eq!(lines("unused_imports"), [19, 21, 22, 24, 25]);
    assert_eq!(lines("dead_code"), [27, 30]);
}

/// Each line has what its own code under a `cfg` about tests names.
const NAMED_UNDER_TEST: &str = "#![allow(clippy::all)]
pub mod a1 { macro_rules! m1 { () => {}; } #[cfg(not(test))] pub fn g() { m1!(); } }
pub mod a2 { macro_rules! m2 { () => {}; } #[cfg(test)] pub fn g() { m2!(); } }
pub mod a3 { macro_rules! m3 { () => {}; } #[cfg(any(test, not(test)))] pub fn g() { m3!(); } }
pub mod a4 { macro_rules! m4 { () => {}; } #[cfg(not(test))] pub fn g() { m4!(); } #[cfg(test)] pub fn g() { m4!(); } }
#[cfg(not(test))] pub mod a5 { macro_rules! m5 { () => {}; } }
#[cfg(test)] pub mod a6 { macro_rules! m6 { () => {}; } }
pub mod b1 { use std::fmt; #[cfg(not(test))] pub fn g(_: fmt::Error) {} }
pub mod b2 { use std::fmt; #[cfg(test)] pub fn g(_: fmt::Error) {} }
pub mod b3 { #[cfg(not(test))] use std::fmt; #[cfg(not(test))] pub fn g(_: fmt::Error) {} }
pub mod c1 { fn f() {} #[cfg(not(test))] pub fn g() { f() } }
pub mod c2 { fn f() {} #[cfg(test)] pub fn g() { f() } }
";

/// #42: seed 9104. An integration test has no build without `cfg(test)`, an example none with it, and a library both.
#[test]
fn what_only_a_build_that_a_target_lacks_names_is_unused() {
    let main = format!("{NAMED_UNDER_TEST}fn main() {{}}\n");
    let files = [
        ("Cargo.toml", format!("{MANIFEST_2021}[workspace]\n")),
        ("src/lib.rs", NAMED_UNDER_TEST.to_string()),
        ("tests/it.rs", NAMED_UNDER_TEST.to_string()),
        ("examples/ex.rs", main),
    ];
    let files = files.into_iter().map(|(path, text)| (path.to_string(), text)).collect();
    let (theirs, ours) = compare(&files).unwrap_or_else(|e| panic!("it doesn't compile:\n{e}"));
    assert_eq!(ours, theirs);
    let lines = |file: &str, lint: &str| -> Vec<u32> { theirs.iter().filter(|f| f.0 == file && f.2 == lint).map(|f| f.1).collect() };
    let of = |file: &str| ["unused_macros", "unused_imports", "dead_code"].map(|lint| lines(file, lint));
    assert_eq!(of("src/lib.rs"), [vec![2, 3, 6, 7], vec![8, 9], vec![11, 12]]);
    assert_eq!(of("tests/it.rs"), [vec![2, 7], vec![8], vec![11]]);
    assert_eq!(of("examples/ex.rs"), [vec![3, 6], vec![9], vec![12]]);
}

/// Each line has what only tests name, under another `cfg` too.
const NAMED_BY_TESTS_UNDER_A_CFG: &str = "#![allow(clippy::all)]
pub mod a1 { macro_rules! m1 { () => {}; } #[cfg(feature = \"off\")] #[cfg(test)] pub fn g() { m1!(); } }
pub mod a2 { macro_rules! m2 { () => {}; } #[cfg(feature = \"on\")] #[cfg(test)] pub fn g() { m2!(); } }
pub mod a3 { macro_rules! m3 { () => {}; } #[cfg(feature = \"off\")] #[test] fn g() { m3!(); } }
pub mod a4 { macro_rules! m4 { () => {}; } #[cfg(feature = \"on\")] #[test] fn g() { m4!(); } }
pub mod a5 { macro_rules! m5 { () => {}; } #[cfg(all(test, feature = \"off\"))] pub fn g() { m5!(); } }
pub mod a6 { macro_rules! m6 { () => {}; } #[cfg(all(test, feature = \"on\"))] pub fn g() { m6!(); } }
pub mod a7 { macro_rules! m7 { () => {}; } #[cfg(feature = \"off\")] mod n { #[test] fn g() { m7!(); } } }
pub mod a8 { macro_rules! m8 { () => {}; } #[cfg(feature = \"off\")] #[cfg(test)] pub fn g() { m8!(); } #[cfg(test)] pub fn h() { m8!(); } }
#[cfg(test)] pub mod a9 { macro_rules! m9 { () => {}; } #[cfg(feature = \"off\")] pub fn g() { m9!(); } }
#[cfg(test)] pub mod a10 { macro_rules! m10 { () => {}; } #[test] fn g() { m10!(); } }
#[cfg(test)] pub mod a11 { #[cfg(feature = \"on\")] macro_rules! m11 { () => {}; } #[cfg(feature = \"on\")] #[test] fn g() { m11!(); } }
pub mod b1 { use std::fmt; #[cfg(feature = \"off\")] #[cfg(test)] pub fn g(_: fmt::Error) {} }
pub mod b2 { use std::fmt; #[cfg(feature = \"on\")] #[cfg(test)] pub fn g(_: fmt::Error) {} }
pub mod b3 { use crate::c1::f as u8; #[cfg(feature = \"off\")] #[cfg(test)] pub fn g(_: u8) {} }
pub mod c1 { pub fn f() {} }
pub mod c2 { fn f() {} #[cfg(feature = \"off\")] #[test] fn g() { f() } }
pub mod c3 { fn f() {} #[cfg(feature = \"on\")] #[test] fn g() { f() } }
";

/// #42: seed 990101. A name that only tests have is none either where another `cfg` around it is off, which shows in a target that has no
/// build without `cfg(test)`.
#[test]
fn what_only_tests_under_a_cfg_that_is_off_name_is_unused() {
    let files = [
        ("Cargo.toml", format!("{MANIFEST_2021}[features]\ndefault = [\"on\"]\non = []\noff = []\n[workspace]\n")),
        ("src/lib.rs", NAMED_BY_TESTS_UNDER_A_CFG.to_string()),
        ("tests/it.rs", NAMED_BY_TESTS_UNDER_A_CFG.to_string()),
    ];
    let files = files.into_iter().map(|(path, text)| (path.to_string(), text)).collect();
    let (theirs, ours) = compare(&files).unwrap_or_else(|e| panic!("it doesn't compile:\n{e}"));
    assert_eq!(ours, theirs);
    let lines = |file: &str, lint: &str| -> Vec<u32> { theirs.iter().filter(|f| f.0 == file && f.2 == lint).map(|f| f.1).collect() };
    let of = |file: &str| ["unused_macros", "unused_imports", "dead_code"].map(|lint| lines(file, lint));
    assert_eq!(of("src/lib.rs"), [vec![2, 3, 4, 5, 6, 7, 8, 9, 10], vec![13, 14, 15], vec![17, 18]]);
    assert_eq!(of("tests/it.rs"), [vec![2, 4, 6, 8, 10], vec![13, 15], vec![17]]);
}

/// What is around a use in another file than what it uses: on the `mod` of that file, in the file, and whether the library and an
/// integration test have the finding then.
const USED_IN_ANOTHER_FILE: &[(&str, &str, bool, bool)] = &[
    ("", "", false, false),
    ("", "#[cfg(feature = \"off\")]", true, true),
    ("", "#![cfg(feature = \"off\")]", true, true),
    ("#[cfg(feature = \"off\")]", "", true, true),
    ("", "#[cfg_attr(all(), cfg(feature = \"off\"))]", true, true),
    ("", "#[cfg(windows)]", true, true),
    ("", "#[cfg(not(debug_assertions))]", true, true),
    ("", "#[cfg(feature = \"on\")]", false, false),
    ("#[cfg(feature = \"on\")]", "", false, false),
    ("", "#[cfg(unix)]", false, false),
    // The one before the use is about something else.
    ("", "#[cfg(feature = \"off\")] pub fn z() {}", false, false),
    // What one of the two builds has.
    ("", "#[cfg(test)]", true, false),
    ("", "#[cfg(not(test))]", true, true),
    ("#[cfg(not(test))]", "", true, true),
    ("#[cfg(not(test))]", "#[cfg(test)]", true, true),
    ("", "#[cfg(all(test, feature = \"on\"))]", true, false),
    ("", "#[cfg(all(test, feature = \"off\"))]", true, true),
    ("", "#[cfg(any(test, feature = \"off\"))]", true, false),
    ("#[cfg(test)]", "#[cfg(feature = \"off\")]", true, true),
    // A file that two `mod`s load, one of which is off.
    ("#[cfg(feature = \"off\")] #[path = \"b.rs\"] pub mod c; #[path = \"b.rs\"]", "", false, false),
];

/// #42: what only code of another file names is unused where no build here has that code.
#[test]
fn what_only_code_of_another_file_under_a_cfg_that_is_off_names_is_unused() {
    let mut files =
        vec![("Cargo.toml".to_string(), format!("{MANIFEST_2021}[features]\ndefault = [\"on\"]\non = []\noff = []\n[workspace]\n"))];
    let (mut root, mut expected) = ("#![allow(clippy::all)]\n".to_string(), BTreeSet::new());
    for (i, (on_mod, in_file, in_lib, in_test)) in USED_IN_ANOTHER_FILE.iter().enumerate() {
        for (lint, of, by) in [
            ("unused_imports", "use std::fmt;".to_string(), "pub fn g(_: super::fmt::Error) {}".to_string()),
            ("unused_macros", format!("macro_rules! m{i} {{ () => {{}}; }}"), format!("pub fn g() {{ m{i}!(); }}")),
            ("dead_code", "fn f() {}".to_string(), "pub fn g() { super::f() }".to_string()),
        ] {
            let name = format!("{lint}_{i}");
            root += &format!("pub mod {name};\n");
            for (dir, is_found) in [("src", in_lib), ("tests/it", in_test)] {
                files.push((format!("{dir}/{name}/mod.rs"), format!("{of}\n{on_mod} pub mod b;\n")));
                files.push((format!("{dir}/{name}/b.rs"), format!("{in_file}\n{by}\n")));
                if *is_found {
                    expected.insert((format!("{dir}/{name}/mod.rs"), 1, lint.to_string()));
                }
            }
        }
    }
    files.extend(["src/lib.rs", "tests/it/main.rs"].map(|path| (path.to_string(), root.clone())));
    let (theirs, ours) = compare(&files.into_iter().collect()).unwrap_or_else(|e| panic!("it doesn't compile:\n{e}"));
    assert_eq!(ours, theirs);
    let of = |found: BTreeSet<Found>| -> BTreeSet<Found> { found.into_iter().filter(|f| f.0.ends_with("/mod.rs")).collect() };
    // In an integration test all that only `g` names is dead, as nothing calls that: `compare` leaves out what nagz doesn't say of it.
    assert_eq!(of(theirs), expected);
}

/// Two globs of a module in edition 2015 whose modules `a` and `b` have a function of one name each, and whose function others can name. `@` is the
/// path of the module that has them, from the crate's root.
const GLOBS_OF_2015: &[(&str, &[char])] = &[
    ("use self::b::*; pub use self::a::*;", &[]),
    ("pub use self::a::*; use self::b::*;", &['a']),
    ("use @::b::*; pub use @::a::*;", &[]),
    ("pub use @::a::*; use ::@::b::*;", &['a']),
    ("use ::@::b::*; pub use self::a::*;", &[]),
    ("use crate::@::b::*; pub use @::a::*;", &[]),
    ("pub use @::b::*; pub use self::a::*;", &['b']),
    // A glob that goes through an import comes after the other.
    ("use @::b as c; use self::c::*; pub use @::a::*;", &['a']),
    ("use @::a as c; pub use @::c::*; use @::b::*;", &[]),
];

/// #42: seed 993003. In edition 2015 too rustc takes the name of the first glob, and the path of one may start at the crate's root.
#[test]
fn the_first_glob_of_edition_2015_hides_the_name_of_the_next() {
    let lint = "clippy::missing_docs_in_private_items";
    let manifest = "[package]\nname = \"p\"\nversion = \"0.0.0\"\nedition = \"2015\"\n[lints.clippy]\nmissing_docs_in_private_items = \"warn\"\n[workspace]\n";
    let mut files = vec![("Cargo.toml".to_string(), manifest.to_string())];
    // Of a glob whose path starts at the root there `unused_imports` says nothing yet.
    let (mut root, mut expected) = ("//! Docs.\n#![allow(unused_imports)]\n".to_string(), BTreeSet::new());
    for (i, (globs, exported)) in GLOBS_OF_2015.iter().enumerate() {
        root += &format!("pub mod n{i};\n");
        let text = format!(
            "//! Docs.\n{}\n/// A.\nmod a {{\npub fn f() {{}}\n}}\n/// B.\nmod b {{\npub fn f() {{}}\n}}\n",
            globs.replace('@', &format!("n{i}"))
        );
        for dir in ["src", "examples/ex"] {
            files.push((format!("{dir}/n{i}/mod.rs"), text.clone()));
            let hidden = [('a', 5), ('b', 9)].into_iter().filter(|(of, _)| !exported.contains(of));
            expected.extend(hidden.map(|(_, line)| (format!("{dir}/n{i}/mod.rs"), line, lint.to_string())));
        }
    }
    files.push(("src/lib.rs".to_string(), root.clone()));
    files.push(("examples/ex/main.rs".to_string(), root + "fn main() {}\n"));
    let (theirs, ours) = compare(&files.into_iter().collect()).unwrap_or_else(|e| panic!("it doesn't compile:\n{e}"));
    assert_eq!(ours, theirs);
    assert_eq!(theirs.into_iter().filter(|f| f.2 == lint).collect::<BTreeSet<_>>(), expected);
}

/// A module `b` and a glob of it, where `b` has another `b` in it, which the glob gives: whether nagz knows that `String` is the prelude's there.
const MODULES_IN_ONE_OF_THEIR_NAME: &[(&str, bool)] = &[
    ("#[cfg(test)] pub mod b { pub mod b {} } #[cfg(test)] pub use self::b::*;", true),
    ("#[cfg(not(test))] pub mod b { pub mod b {} } #[cfg(not(test))] pub use self::b::*;", true),
    ("#[cfg(test)] pub mod b { pub mod b {} } #[cfg(all(test, unix))] pub use self::b::*;", true),
    ("pub mod b { pub mod b {} } #[cfg(test)] pub use self::b::*;", true),
    // The inner one gives a `String` of its own.
    ("pub mod b { pub mod b { pub struct String; } pub use self::b::*; } pub use self::b::*;", false),
];

/// #42: seed 431004. The path of a glob names nothing in a build that lacks the glob.
#[test]
fn a_glob_of_a_module_with_one_of_its_name_hides_no_name_of_the_prelude() {
    let lint = "clippy::inherent_to_string";
    let manifest = format!("{MANIFEST_2021}[lints.clippy]\ninherent_to_string = \"warn\"\n[workspace]\n");
    let mut files = BTreeMap::from([("Cargo.toml".to_string(), manifest)]);
    let (mut root, mut expected) = (String::new(), BTreeSet::new());
    for (i, (modules, is_found)) in MODULES_IN_ONE_OF_THEIR_NAME.iter().enumerate() {
        root += &format!("pub mod n{i};\n");
        let given = if *is_found { "String::new()" } else { "todo!()" };
        let text = format!("{modules}\npub struct S;\nimpl S {{\npub fn to_string(&self) -> String {{ {given} }}\n}}\n");
        files.insert(format!("src/n{i}.rs"), text);
        expected.extend(is_found.then(|| (format!("src/n{i}.rs"), 4, lint.to_string())));
    }
    files.insert("src/lib.rs".to_string(), root);
    let (theirs, ours) = compare(&files).unwrap_or_else(|e| panic!("it doesn't compile:\n{e}"));
    let of = |found: BTreeSet<Found>| found.into_iter().filter(|f| f.2 == lint).collect::<BTreeSet<_>>();
    assert_eq!((of(ours), of(theirs)), (expected.clone(), expected));
}

/// #42: seed 9105. A macro's call that no build here has loads no file, so one beside the crate with a `#[path]` leaves nothing open.
#[test]
fn a_call_under_a_cfg_that_is_off_may_load_no_file() {
    let of = |calls: &str| {
        let a = format!("macro_rules! m {{ () => {{ pub fn g() {{}} }}; }}\n{calls}\n");
        let files = [
            ("Cargo.toml", format!("{MANIFEST_2021}[features]\ndefault = [\"on\"]\non = []\noff = []\n[workspace]\n")),
            ("src/lib.rs", "pub mod a;\n".to_string()),
            ("src/a.rs", a),
            ("src/bin/tool/main.rs", "#[path = \"b.rs\"]\npub mod a;\nfn main() {}\n".to_string()),
            ("src/bin/tool/b.rs", "pub fn h() {}\n".to_string()),
        ];
        let files = files.into_iter().map(|(path, text)| (path.to_string(), text)).collect();
        let (theirs, ours) = compare(&files).unwrap_or_else(|e| panic!("it doesn't compile:\n{e}"));
        assert_eq!(ours, theirs, "{calls}");
        theirs.iter().filter(|f| f.2 == "unused_macros").count()
    };
    for (calls, found) in [
        ("#[cfg(feature = \"off\")]\nm!();", 1),
        ("#[cfg_attr(all(), cfg(feature = \"off\"))]\nm!();", 1),
        ("#[cfg(any())]\nm!();", 1),
        ("#[cfg(feature = \"on\")]\nm!();", 0),
        ("#[cfg(test)]\nm!();", 1),
        ("#[cfg(not(test))]\nm!();", 1),
        ("#[cfg(test)]\nm!();\n#[cfg(not(test))]\nm!();", 0),
        ("#[cfg(feature = \"off\")]\nm!();\n#[cfg(feature = \"on\")]\nm!();", 0),
    ] {
        assert_eq!(of(calls), found, "{calls}");
    }
}

/// #42: a file that no known build has, and that a macro may load in another, is looked at with all that it has.
#[test]
fn what_a_file_outside_of_the_build_names_under_a_cfg_is_used() {
    let lib = "macro_rules! mods {\n    ($($n:ident)*) => { $(mod $n;)* };\n}\nmods!(b);\n\
               #[cfg(any(feature = \"off\", feature = \"too\"))]\npub mod a;\n";
    let a = "use std::fmt;\n#[cfg(feature = \"off\")]\npub fn g(_: fmt::Error) {}\n#[cfg(feature = \"too\")]\npub fn h(_: fmt::Error) {}\n";
    let manifest = format!("{MANIFEST_2021}[features]\noff = []\ntoo = []\n[workspace]\n");
    let files = [("Cargo.toml", manifest.as_str()), ("src/lib.rs", lib), ("src/a.rs", a), ("src/b.rs", "pub fn b() {}\n")];
    let files = files.into_iter().map(|(path, text)| (path.to_string(), text.to_string())).collect();
    let (theirs, ours) = compare(&files).unwrap_or_else(|e| panic!("it doesn't compile:\n{e}"));
    let of = |found: BTreeSet<Found>| found.into_iter().filter(|f| f.2 == "unused_imports").collect::<Vec<_>>();
    assert_eq!((of(theirs), of(ours)), (Vec::new(), Vec::new()));
}

/// The levels on a call aren't those of what it writes, and those around it are.
const LEVELS_ON_CALLS: &str = "#![allow(dead_code)]
macro_rules! a { () => {
    pub fn a1() {}
}; }
#[warn(clippy::missing_inline_in_public_items)]
a!();
#[warn(clippy::missing_inline_in_public_items)]
mod x {
    macro_rules! b { () => {
        pub fn b1() {}
    }; }
    #[allow(clippy::missing_inline_in_public_items)]
    b!();
    pub struct S;
    macro_rules! c { () => {
        pub fn c1() {}
    }; }
    impl S { #[allow(clippy::missing_inline_in_public_items)] c!(); }
    macro_rules! d { () => {
        pub fn d1() {}
    }; }
    #[cfg_attr(all(), allow(clippy::missing_inline_in_public_items))]
    d!();
    macro_rules! outer { () => { #[allow(clippy::missing_inline_in_public_items)] inner!(); } }
    macro_rules! inner { () => {
        pub fn e1() {}
    }; }
    outer!();
    macro_rules! f { () => {
        pub fn f1() {}
    }; }
    #[cfg(any())]
    f!();
}
pub use x::*;
macro_rules! s { () => { pub struct St { pub a: u8 } } }
#[warn(clippy::exhaustive_structs)]
s!();
";

/// #42: seed 4242, which had a finding of nagz alone.
#[test]
fn a_level_on_a_call_is_not_one_of_what_it_writes() {
    let files = [("Cargo.toml", format!("{MANIFEST_2021}[workspace]\n")), ("src/lib.rs", LEVELS_ON_CALLS.to_string())];
    let files = files.into_iter().map(|(path, text)| (path.to_string(), text)).collect();
    let (theirs, ours) = compare(&files).unwrap_or_else(|e| panic!("it doesn't compile:\n{e}"));
    let of = |found: BTreeSet<Found>| -> Vec<u32> { found.into_iter().filter(|f| f.2.starts_with("clippy::")).map(|f| f.1).collect() };
    let (theirs, ours) = (of(theirs), of(ours));
    assert_eq!(ours, theirs);
    assert_eq!(theirs, [10, 16, 20, 26]);
}

/// #42: seeds 5150 and 910042. What a macro of the file writes is exported like any other item.
#[test]
fn what_a_macro_writes_is_exported_as_clippy_has_it() {
    let files = [("Cargo.toml", format!("{MANIFEST_2021}[workspace]\n")), ("src/lib.rs", EXPORTED_BY_MACROS.to_string())];
    let files = files.into_iter().map(|(path, text)| (path.to_string(), text)).collect();
    let (theirs, ours) = compare(&files).unwrap_or_else(|e| panic!("it doesn't compile:\n{e}"));
    assert_eq!(ours, theirs);
    let found = |lint: &str| theirs.iter().filter(|f| f.2 == lint).count();
    let counts = ["missing_inline_in_public_items", "exhaustive_enums", "exhaustive_structs"].map(|l| found(&format!("clippy::{l}")));
    assert!(counts.iter().all(|&n| n > 2), "{counts:?}: {theirs:?}");
}

/// #42: a module is one of tests where a `cfg_attr` gives it its `cfg(test)`, in each build by itself.
#[test]
fn a_module_that_a_cfg_attr_makes_one_of_tests_is_no_inline_module() {
    let given = ["unix", "windows", "all()", "any()", "test", "not(test)", "feature = \"on\"", "feature = \"off\""];
    let mut lib = String::from("#![allow(dead_code)]\n#![warn(clippy::inline_modules)]\n");
    for (n, when) in given.iter().enumerate() {
        for (m, cfg) in ["test", "all(test, any(unix, windows))", "any(test, unix)"].iter().enumerate() {
            lib += &format!("#[cfg_attr({when}, cfg({cfg}))]\nmod m{n}_{m} {{\n    mod inside {{}}\n}}\n");
        }
    }
    lib += "#[cfg(any(not(unix), test))]\nmod plain {}\n";
    let manifest = format!("{MANIFEST_2021}[features]\ndefault = [\"on\"]\non = []\noff = []\n[workspace]\n");
    let files = [("Cargo.toml".to_string(), manifest), ("src/lib.rs".to_string(), lib)].into_iter().collect();
    let (theirs, ours) = compare(&files).unwrap_or_else(|e| panic!("it doesn't compile:\n{e}"));
    assert_eq!(ours, theirs);
    assert!(theirs.len() > 10, "{theirs:?}");
}

/// #42: an attribute that silences a lint does so from a `cfg_attr` too, and one that may be there leaves nothing sure to report.
#[test]
fn an_attribute_that_a_cfg_attr_may_give_silences_what_it_would() {
    // The predicate, and whether clippy and nagz report what is under it. nagz says less where it can't tell whether that is on here.
    let cases = [
        ("all()", false, false),
        ("any()", true, true),
        ("test", true, true),
        ("not(test)", true, true),
        ("any(unix, windows)", false, false),
        ("all(unix, windows)", true, true),
        ("feature = \"on\"", false, false),
        ("feature = \"off\"", true, true),
        ("debug_assertions", false, false),
        ("not(debug_assertions)", true, true),
        ("target_feature = \"avx512f\"", true, false),
        ("all(test, any(unix, windows))", true, true),
        ("any(test, unix, windows)", false, false),
    ];
    let lints =
        ["clippy::inline_trait_bounds", "clippy::partialeq_ne_impl", "clippy::repr_packed_without_abi", "clippy::useless_attribute"];
    let (mut lib, mut lines) = (String::from("#![allow(unused_imports)]\n"), Vec::new());
    for (n, (when, _, _)) in cases.iter().enumerate() {
        let from = lib.lines().count();
        lib += &format!(
            "#[cfg_attr({when}, allow(clippy::enum_glob_use))]\n#[allow(clippy::todo)]\nuse std::fmt as u{n};\n\
             #[repr(packed)]\n#[cfg_attr({when}, repr(C))]\npub struct S{n}(u8);\n\
             #[cfg_attr({when}, automatically_derived)]\nimpl PartialEq for S{n} {{\n    fn eq(&self, _: &Self) -> bool {{\n        true\n    }}\n    \
             fn ne(&self, _: &Self) -> bool {{\n        false\n    }}\n}}\n\
             #[cfg_attr({when}, automatically_derived)]\nimpl S{n} {{\n    pub fn f<T: Copy>(_: T) {{}}\n}}\n"
        );
        lines.push(from + 1..=lib.lines().count());
    }
    let manifest = format!(
        "{MANIFEST_2021}[features]\ndefault = [\"on\"]\non = []\noff = []\n[lints.clippy]\ninline_trait_bounds = \"warn\"\n\
         partialeq_ne_impl = \"warn\"\nrepr_packed_without_abi = \"warn\"\n[workspace]\n"
    );
    let files = [("Cargo.toml".to_string(), manifest), ("src/lib.rs".to_string(), lib)].into();
    let (theirs, ours) = compare(&files).unwrap_or_else(|e| panic!("it doesn't compile:\n{e}"));
    for ((when, clippy, nagz), at) in cases.into_iter().zip(lines) {
        let of = |found: &BTreeSet<Found>| -> Vec<String> {
            let found = found.iter().filter(|(_, line, _)| at.contains(&(*line as usize))).map(|(_, _, lint)| lint.clone());
            found.filter(|lint| lints.contains(&lint.as_str())).collect::<BTreeSet<_>>().into_iter().collect()
        };
        let want = |is_found: bool| if is_found { lints.map(str::to_string).to_vec() } else { Vec::new() };
        assert_eq!((of(&theirs), of(&ours)), (want(clippy), want(nagz)), "{when}");
    }
}

/// #42: a `return` ends a closure and an `async` block as it does a function. One that keeps a guard from outliving the locals it
/// borrows from is left alone.
#[test]
fn a_return_that_ends_a_closure_or_uses_a_guard() {
    let mut lib =
        "#![allow(unused, clippy::all)]\n#![warn(clippy::needless_return)]\nuse std::cell::RefCell;\nuse std::sync::Mutex;\n".to_string();
    for (n, body) in [
        "let c = || { return 1; };",
        "let c = || return 1;",
        "let c = |x: bool| if x { return 1 } else { return 2 };",
        "let c = || async { return 1; };",
        "let c = async move { return 1; };",
        "let c = || || return 1;",
        "let c = || (return 1);",
        "let c = || unsafe { return 1; };",
        "let c = || { #[cfg(all())] return 1; #[cfg(any())] return 2; };",
        "let c = || { loop { return 1; } };",
        "let c = async { if true { return 1; } 2 };",
        "let c = vec![|| { return 1; }];",
        "println!(\"{:?}\", Some(1).map(|x| { return x + 1; }).filter(|x| return *x == 1));",
        "assert!([1].iter().any(|x| { return *x > 1; }) || [1].iter().any(|x| { if *x == 1 { return true; } false }));",
    ]
    .iter()
    .enumerate()
    {
        lib += &format!("pub fn c{n}() {{ {body} }}\n");
    }
    for (n, (of, value)) in [
        ("usize", "m.lock().unwrap().len()"),
        ("bool", "m.lock().is_ok()"),
        ("usize", "m.lock().map(|g| g.len()).unwrap_or(0)"),
        ("usize", "match m.lock() { Ok(g) => g.len(), _ => 0 }"),
        ("bool", "matches!(m.lock().unwrap().first(), Some(1))"),
        ("Vec<u8>", "r.borrow().clone()"),
        ("usize", "h(&r.borrow())"),
        ("usize", "{ let n = r.borrow().len(); n }"),
        ("Option<u8>", "v.drain(..).next()"),
        ("Option<u8>", "v.drain(..).map(|x| x + 1).next()"),
        ("Vec<u8>", "v.drain(..).collect()"),
        ("Vec<u8>", "o.drain(..).flatten().collect()"),
        ("Option<u8>", "o.drain(..).flatten().next()"),
        ("Option<u8>", "v.drain(..).reduce(|a, b| a + b)"),
        ("Vec<u8>", "v.drain(..).map_while(Some).collect()"),
        ("Vec<u8>", "v.drain(..).scan(1, |_, x| Some(x)).collect()"),
        ("bool", "v.drain(..).eq([1])"),
        ("bool", "v.drain(..).any(|x| x == 1)"),
        ("u8", "c.borrow().unwrap()"),
        ("Option<u8>", "c.borrow().map(|x| x + 1)"),
        ("bool", "matches!(p, Perm { read: true, .. })"),
        ("bool", "matches!(p.write, Some(1))"),
        ("bool", "matches!(p.lock, Some(ref l) if l.lock().is_ok())"),
        ("usize", "loop { if m.lock().unwrap().is_empty() { break 1; } }"),
        ("usize", "v.iter().count()"),
        ("Option<u8>", "b.peek_mut().map(std::collections::binary_heap::PeekMut::pop)"),
        ("Option<u8>", "b.peek_mut().map(|x| *x)"),
        ("bool", "b.peek_mut().is_some()"),
        ("u8", "*b.peek_mut().unwrap()"),
        ("Result<u8, u8>", "b.peek_mut().ok_or(1).map(std::collections::binary_heap::PeekMut::pop)"),
        ("Result<u8, u8>", "b.peek_mut().ok_or_else(|| 1).map(std::collections::binary_heap::PeekMut::pop)"),
        ("Option<u8>", "b.peek_mut().filter(|x| **x > 1).map(std::collections::binary_heap::PeekMut::pop)"),
        ("bool", "b.peek_mut().filter(|x| **x > 1).is_some()"),
    ]
    .iter()
    .enumerate()
    {
        lib += &format!(
            "pub fn g{n}(m: &Mutex<Vec<u8>>, r: &RefCell<Vec<u8>>, v: &mut Vec<u8>, o: &mut Vec<Option<u8>>, c: &RefCell<Option<u8>>, p: &Perm, b: &mut std::collections::BinaryHeap<u8>) -> {of} {{ return {value}; }}\n"
        );
    }
    lib += "fn h(v: &Vec<u8>) -> usize { v.len() }\npub struct Perm { read: bool, write: Option<u8>, lock: Option<Mutex<u8>> }\n";
    let files = [("Cargo.toml".to_string(), format!("{MANIFEST_2021}[workspace]\n")), ("src/lib.rs".to_string(), lib)];
    let (theirs, ours) = compare(&files.into_iter().collect()).unwrap_or_else(|e| panic!("it doesn't compile:\n{e}"));
    assert_eq!(ours, theirs);
    let of = |lines: std::ops::Range<u32>| theirs.iter().filter(|f| lines.contains(&f.1)).count();
    // By line: the closures, then the values.
    assert_eq!((of(5..19), of(19..52)), (11, 18), "{theirs:?}");
}

/// #42: whether a `pub` method of a `pub` type is exported is for the crate to say, from all of its files.
#[test]
fn unused_self_is_silent_on_what_the_crate_exports_alone() {
    let method = |ty: &str| format!("pub struct {ty};\nimpl {ty} {{\n    pub fn m(&self) {{}}\n}}\n");
    let lib = "mod private;\npub mod public;\nmod handed_on;\npub use handed_on::*;\nmod named;\npub use named::Named as Other;\nmod aliased;\n\
               pub type Alias = aliased::Aliased;\nimpl private::Private {\n    pub fn elsewhere(&self) {}\n}\nuse public::Public;\n\
               mod other {\n    struct Public;\n}\nimpl Public {\n    pub fn elsewhere(&self) {}\n}\n\
               pub fn f() {\n    pub struct Local;\n    impl Local {\n        pub fn m(&self) {}\n    }\n}\n";
    for (option, want) in [("", 4), ("avoid-breaking-exported-api = false\n", 8)] {
        let mut files = vec![
            ("Cargo.toml".to_string(), format!("{MANIFEST_2021}[lints.clippy]\nunused_self = \"warn\"\n[workspace]\n")),
            ("clippy.toml".to_string(), option.to_string()),
            ("src/lib.rs".to_string(), lib.to_string()),
        ];
        for (name, ty) in
            [("private", "Private"), ("public", "Public"), ("handed_on", "HandedOn"), ("named", "Named"), ("aliased", "Aliased")]
        {
            files.push((format!("src/{name}.rs"), method(ty)));
        }
        let (theirs, ours) = compare(&files.into_iter().collect()).unwrap_or_else(|e| panic!("it doesn't compile:\n{e}"));
        assert_eq!(ours, theirs, "{option}");
        assert_eq!(theirs.iter().filter(|f| f.2 == "clippy::unused_self").count(), want, "{option}{theirs:?}");
    }
}

/// #286: what a macro writes a `pub use` of is unknown to the crate's pass, but no `pub use` hands on a type that isn't `pub`.
#[test]
fn unused_self_is_found_on_a_private_type_of_another_module_where_a_macro_writes_a_pub_use() {
    let method =
        |module: &str, import: &str| format!("mod {module} {{\n    {import}\n    impl Q {{\n        pub fn f(&self) {{}}\n    }}\n}}\n");
    let hand_on = "macro_rules! hand_on {\n    ($($m:ident)*) => { $(pub use $m::*;)* };\n}\nhand_on!(a b c d);\n";
    let files = [
        ("Cargo.toml", format!("{MANIFEST_2021}[lints.clippy]\nunused_self = \"warn\"\n[workspace]\n")),
        ("src/lib.rs", format!("mod a;\nmod b;\nmod c;\nmod d;\n{hand_on}")),
        ("src/a.rs", format!("struct Q;\npub struct P;\n{}", method("z", "use super::Q;"))),
        ("src/b.rs", format!("pub(crate) struct R;\npub struct T;\n{}", method("z", "use super::R as Q;"))),
        // The type is exported, and a private one of its name isn't what the `use` names.
        ("src/c.rs", format!("pub struct Q;\nmod other {{\n    struct Q;\n}}\n{}", method("z", "use super::Q;"))),
        ("src/d.rs", format!("struct Q;\npub struct S;\n{}", method("z", "use super::S as Q;"))),
    ];
    let files = files.into_iter().map(|(name, text)| (name.to_string(), text)).collect();
    let (theirs, ours) = compare(&files).unwrap_or_else(|e| panic!("it doesn't compile:\n{e}"));
    assert_eq!(ours, theirs);
    let at: Vec<_> = theirs.iter().filter(|f| f.2 == "clippy::unused_self").map(|f| f.0.as_str()).collect();
    assert_eq!(at, ["src/a.rs", "src/b.rs"], "{theirs:?}");
}

/// #306: what a `use` names, or a module on its path, may be left out of a build in which something else has the name, whose type the crate
/// exports. The build here has the private type, or the other one.
#[test]
fn unused_self_is_silent_where_another_build_has_another_type_by_the_path_of_a_use() {
    let b = "pub mod b {\n    pub struct Q;\n    pub mod m {\n        pub struct Q;\n    }\n}\n";
    let private = "mod m {\n    pub(super) struct Q;\n}";
    for (first, other, import, always) in [
        (private, "pub use b::*;", "super::m::Q", false),
        (private, "pub use b::m;", "super::m::Q", false),
        (private, "mod m {\n    pub use super::b::m::Q;\n}", "super::m::Q", false),
        (private, private, "super::m::Q", true),
        ("struct Q;", "pub use b::*;", "super::Q", false),
    ] {
        for (here, there, is_here) in [("windows", "not(windows)", cfg!(windows)), ("not(windows)", "windows", !cfg!(windows))] {
            let z = format!("mod z {{\n    use {import};\n    impl Q {{\n        pub fn f(&self) {{}}\n    }}\n}}\n");
            let lib = format!("#[cfg({here})]\n{first}\n#[cfg({there})]\n{other}\n{b}{z}");
            let files = [
                ("Cargo.toml".to_string(), format!("{MANIFEST_2021}[lints.clippy]\nunused_self = \"warn\"\n[workspace]\n")),
                ("src/lib.rs".to_string(), lib.clone()),
            ];
            let (theirs, ours) = compare(&files.into_iter().collect()).unwrap_or_else(|e| panic!("it doesn't compile:\n{e}"));
            assert_eq!(ours, theirs, "{lib}");
            let found = theirs.iter().any(|f| f.2 == "clippy::unused_self");
            assert_eq!(found, is_here || always, "{lib}{theirs:?}");
        }
    }
}

/// #359: the module of the path has its `cfg` inside its braces.
#[test]
fn unused_self_is_silent_where_a_cfg_in_the_braces_of_a_module_leaves_it_out() {
    for other in ["pub use b::*;", "pub use b::m;", "mod m {\n    pub use super::b::m::Q;\n}"] {
        for (here, there, is_here) in [("windows", "not(windows)", cfg!(windows)), ("not(windows)", "windows", !cfg!(windows))] {
            let m = format!("mod m {{\n    #![cfg({here})]\n    pub(super) struct Q;\n}}\n");
            let b = "pub mod b {\n    pub mod m {\n        pub struct Q;\n    }\n}\n";
            let z = "mod z {\n    use super::m::Q;\n    impl Q {\n        pub fn f(&self) {}\n    }\n}\n";
            let lib = format!("{m}#[cfg({there})]\n{other}\n{b}{z}");
            let files = [
                ("Cargo.toml".to_string(), format!("{MANIFEST_2021}[lints.clippy]\nunused_self = \"warn\"\n[workspace]\n")),
                ("src/lib.rs".to_string(), lib.clone()),
            ];
            let (theirs, ours) = compare(&files.into_iter().collect()).unwrap_or_else(|e| panic!("it doesn't compile:\n{e}"));
            assert_eq!(ours, theirs, "{lib}");
            assert_eq!(theirs.iter().any(|f| f.2 == "clippy::unused_self"), is_here, "{lib}{theirs:?}");
        }
    }
}

/// #42: seed 3 at 300 cases. No build of an example has `cfg(test)`, so rustc never loads the file; a library's has.
#[test]
fn a_file_that_only_a_test_build_would_load_is_left_alone_in_a_target_that_has_none() {
    for (root, main, want) in [("examples/ex/main.rs", "fn main() {}\n", 0), ("src/lib.rs", "", 1), ("tests/it/main.rs", "", 1)] {
        let file = root.rsplit_once('/').map(|(dir, _)| format!("{dir}/a.rs")).expect("a directory");
        let files = [
            ("Cargo.toml".to_string(), format!("{MANIFEST_2021}[workspace]\n")),
            (root.to_string(), format!("#[cfg(test)]\nmod a;\n{main}")),
            (file, "#[cfg(all())]\npub fn f() {}\n".to_string()),
        ];
        let (theirs, ours) = compare(&files.into_iter().collect()).unwrap_or_else(|e| panic!("{root}: it doesn't compile:\n{e}"));
        assert_eq!((theirs.len(), &ours), (want, &theirs), "{root}");
    }
}

/// #42: whether a `cfg` that this target or a feature decides is on is known here, in what loads a file twice, what a body ends in, and what
/// ends a loop.
#[test]
fn a_cfg_that_is_known_here_says_what_is_loaded_twice_ends_a_body_or_ends_a_loop() {
    let warned = "implicit_return = \"warn\"\ninfinite_loop = \"warn\"\n";
    let manifest = format!("{MANIFEST_2021}[features]\noff = []\n[lints.clippy]\n{warned}[workspace]\n");
    let cfgs = ["unix", "windows", "feature = \"off\"", "not(feature = \"off\")", "test", "not(test)", "any(test, windows)", "all()"];
    let (mut root, mut files) = (String::new(), vec![("Cargo.toml".to_string(), manifest)]);
    let mut n = 0;
    let mut pair = |a: &str, b: &str, files: &mut Vec<(String, String)>| {
        n += 1;
        files.push((format!("src/x{n}.rs"), "pub fn f() {}\n".into()));
        root += &format!("#[cfg({a})]\npub mod x{n};\n#[cfg({b})]\n#[path = \"x{n}.rs\"]\npub mod y{n};\n");
    };
    for a in cfgs {
        for b in cfgs {
            pair(a, b, &mut files);
        }
    }
    for (i, cfg) in cfgs.iter().enumerate() {
        let not = format!("not({cfg})");
        root += &format!(
            "pub fn a{i}(x: u8) -> u8 {{\n    #[cfg({cfg})]\n    {{\n        x\n    }}\n    #[cfg({not})]\n    {{\n        3\n    }}\n}}\n\
             pub fn b{i}(x: u8) -> u8 {{\n    #[cfg({cfg})]\n    return x;\n    #[cfg({not})]\n    x\n}}\n\
             pub fn c{i}(x: u8) -> u8 {{\n    loop {{\n        #[cfg({cfg})]\n        break x;\n        #[cfg({not})]\n        break 3;\n    }}\n}}\n\
             pub fn d{i}(x: bool) -> u8 {{\n    #[cfg({cfg})]\n    if x {{\n        1\n    }} else {{\n        2\n    }}\n    #[cfg({not})]\n    match x {{\n        true => 3,\n        false => 4,\n    }}\n}}\n\
             pub fn e{i}(x: u8) -> u8 {{\n    #[cfg({cfg})]\n    {{\n        x\n    }}\n    #[cfg({not})]\n    return 3;\n}}\n\
             pub fn h{i}(x: u8) -> u8 {{\n    #[cfg({not})]\n    return 3;\n    #[cfg({cfg})]\n    {{\n        x\n    }}\n    #[cfg({not})]\n    let _z = 1;\n}}\n"
        );
        root += &format!(
            "pub fn l{i}(x: u8) {{\n    loop {{\n        g(x);\n        #[cfg({cfg})]\n        if x == 1 {{\n            break;\n        }}\n    }}\n}}\n"
        );
    }
    root += "pub fn g(_: u8) {}\n";
    files.push(("src/lib.rs".to_string(), root));
    let (theirs, ours) = compare(&files.into_iter().collect()).unwrap_or_else(|e| panic!("it doesn't compile:\n{e}"));
    let of = |all: &BTreeSet<Found>, lint: &str| all.iter().filter(|f| f.2 == format!("clippy::{lint}")).cloned().collect::<Vec<_>>();
    for lint in ["duplicate_mod", "implicit_return", "infinite_loop"] {
        assert_eq!(of(&ours, lint), of(&theirs, lint), "{lint}");
        assert!(of(&theirs, lint).len() > 1, "{lint}: {theirs:?}");
    }
}

/// #42: clippy lints the build with `cfg(test)` and the one without it apart, so a loop that has no end or nothing in it, and a type and an `impl`
/// that don't agree, are found when one of the two has them so: at the level there, and in a target that has that build.
#[test]
fn what_one_build_alone_has_is_found_in_the_targets_and_at_the_levels_of_that_build() {
    let lints =
        ["infinite_loop", "empty_loop", "derived_hash_with_manual_eq", "derive_ord_xor_partial_ord", "impl_hash_borrow_with_str_and_bytes"];
    let mut code = "pub fn g(_: u8) {}\n".to_string();
    let eq = "impl PartialEq for A {\n        fn eq(&self, _: &Self) -> bool {\n            true\n        }\n    }\n";
    let borrow = |of: &str| {
        format!("impl std::borrow::Borrow<{of}> for A {{\n        fn borrow(&self) -> &{of} {{\n            todo!()\n        }}\n    }}\n")
    };
    let cfgs = ["unix", "windows", "feature = \"off\"", "test", "not(test)", "any(test, windows)"];
    for (i, cfg) in cfgs.iter().enumerate() {
        let not = format!("not({cfg})");
        for (n, body) in [
            format!("g(1);\n        #[cfg({cfg})]\n        break;"),
            format!("g(1);\n        #[cfg({cfg})]\n        {{\n            #[cfg({not})]\n            return;\n        }}"),
            format!("#[cfg({cfg})]\n        break;"),
            format!("#[cfg({cfg})]\n        println!();\n        #[cfg(windows)]\n        let _a = 1;"),
            format!("#[cfg({cfg})]\n        g(1);\n        #[cfg({not})]\n        g(2);"),
        ]
        .iter()
        .enumerate()
        {
            code += &format!("pub fn l{i}_{n}() {{\n    loop {{\n        {body}\n    }}\n}}\n");
            code += &format!("#[cfg({cfg})]\npub fn m{i}_{n}() {{\n    loop {{\n        {body}\n    }}\n}}\n");
        }
        code += &format!(
            "pub mod a{i} {{\n    #[cfg({cfg})]\n    #[derive(Hash)]\n    pub struct A;\n    #[cfg({not})]\n    #[derive(Hash)]\n    pub struct A(u8);\n    {eq}}}\n\
             pub mod b{i} {{\n    #[derive(Hash)]\n    pub struct A;\n    #[cfg({cfg})]\n    {eq}    #[cfg({not})]\n    {eq}}}\n\
             pub mod c{i} {{\n    #[cfg({cfg})]\n    #[derive(Hash)]\n    pub struct A;\n    #[cfg({not})]\n    pub struct A;\n    #[cfg({cfg})]\n    {eq}}}\n\
             pub mod d{i} {{\n    #[derive(PartialEq, Eq, PartialOrd)]\n    pub struct A;\n    #[cfg({cfg})]\n    impl Ord for A {{\n        \
             fn cmp(&self, _: &Self) -> std::cmp::Ordering {{\n            std::cmp::Ordering::Equal\n        }}\n    }}\n}}\n\
             pub mod e{i} {{\n    #[derive(Hash)]\n    pub struct A;\n    #[cfg({cfg})]\n    {}    {}}}\n",
            borrow("str"),
            borrow("[u8]")
        );
    }
    let of = |level: &str| format!("{level}({})", lints.map(|l| format!("clippy::{l}")).join(", "));
    let warned = format!("#![{}]\n", of("warn"));
    let main = "fn main() {}\n";
    let files = [
        ("Cargo.toml", format!("{MANIFEST_2021}[features]\noff = []\n[workspace]\n")),
        ("src/lib.rs", format!("{warned}pub mod by_tests;\npub mod by_others;\n{code}")),
        ("src/by_tests.rs", format!("#![cfg_attr(not(test), {})]\n{code}", of("allow"))),
        ("src/by_others.rs", format!("#![cfg_attr(test, {})]\n{code}", of("allow"))),
        ("src/main.rs", format!("{warned}{code}{main}")),
        ("tests/it.rs", format!("{warned}{code}")),
        ("examples/ex.rs", format!("{warned}{code}{main}")),
    ];
    let files = files.into_iter().map(|(path, text)| (path.to_string(), text)).collect();
    let (theirs, ours) = compare(&files).unwrap_or_else(|e| panic!("it doesn't compile:\n{e}"));
    for lint in lints {
        let of = |all: &BTreeSet<Found>| all.iter().filter(|f| f.2 == format!("clippy::{lint}")).cloned().collect::<Vec<_>>();
        assert_eq!(of(&ours), of(&theirs), "{lint}");
        for file in ["src/lib.rs", "src/by_tests.rs", "src/by_others.rs", "src/main.rs", "tests/it.rs", "examples/ex.rs"] {
            assert!(of(&theirs).iter().any(|f| f.0 == file), "{lint} in {file}");
        }
    }
}

/// #42: an attribute that a `cfg_attr` gives for a feature or a target is there where the run here is known to have it, in the build that has it.
#[test]
fn an_attribute_that_is_known_to_be_given_here_is_looked_at_as_any_other() {
    let lints = [
        "allow_attributes",
        "allow_attributes_without_reason",
        "blanket_clippy_restriction_lints",
        "deprecated_semver",
        "doc_link_code",
        "doc_paragraphs_missing_punctuation",
        "doc_suspicious_footnotes",
        "duplicated_attributes",
        "ignore_without_reason",
        "inline_always",
        "inline_fn_without_body",
        "mixed_attributes_style",
        "needless_doctest_main",
        "repr_packed_without_abi",
        "should_panic_without_expect",
        "suspicious_doc_comments",
        "test_attr_in_doctest",
        "useless_attribute",
    ];
    let cfgs = [
        "unix",
        "windows",
        "feature = \"on\"",
        "not(feature = \"off\")",
        "feature = \"off\"",
        "all(test, unix)",
        "all(not(test), unix)",
        "any(test, windows)",
    ];
    let (mut code, mut files) = (String::new(), Vec::new());
    for (i, cfg) in cfgs.iter().enumerate() {
        let not = format!("not({cfg})");
        code += &format!(
            "#[cfg_attr({cfg}, allow(dead_code))]\npub fn a{i}() {{}}\n\
             #[cfg({cfg})]\n#[cfg_attr({cfg}, expect(clippy::all))]\n#[cfg_attr({not}, allow(dead_code))]\npub fn b{i}() {{}}\n\
             #[cfg_attr({cfg}, cfg_attr(all(), allow(dead_code, reason = \"a\")))]\npub fn c{i}() {{}}\n\
             #[allow(dead_code)]\n#[cfg_attr({cfg}, allow(dead_code))]\n#[cfg_attr({not}, allow(dead_code))]\npub fn d{i}() {{}}\n\
             #[cfg_attr({cfg}, warn(clippy::restriction))]\npub struct E{i};\n\
             #[cfg_attr({cfg}, inline(always))]\npub fn f{i}() -> u8 {{\n    1 + 2\n}}\n\
             #[cfg_attr({cfg}, inline)]\n#[cfg_attr({not}, inline(always))]\npub fn g{i}() -> u8 {{\n    1 + 2\n}}\n\
             #[allow(dead_code)]\npub mod h{i} {{\n    #![cfg_attr({cfg}, allow(unused))]\n}}\n\
             #[cfg_attr({cfg}, allow(clippy::todo))]\npub use std::fmt as k{i};\n\
             #[cfg_attr({cfg}, allow(unused))]\n#[allow(clippy::todo)]\npub use std::fmt as l{i};\n\
             #[repr(packed)]\n#[cfg_attr({cfg}, repr(C))]\npub struct M{i}(pub u8);\n\
             #[cfg_attr({cfg}, repr(packed))]\npub struct N{i}(pub u8);\n\
             #[cfg_attr({cfg}, deprecated(since = \"1\"))]\npub fn o{i}() {{}}\n\
             pub trait P{i} {{\n    #[cfg_attr({cfg}, inline)]\n    fn p(&self);\n}}\n\
             #[cfg_attr({cfg}, doc = \"```\\nfn main() {{\\n    a();\\n}}\\n```\")]\npub fn q{i}() {{}}\n\
             #[cfg_attr({cfg}, doc = \"A note[^1].\")]\npub fn t{i}() {{}}\n\
             #[cfg_attr({cfg}, doc = \"```\\n#[test]\\nfn a() {{}}\\n```\")]\npub fn u{i}() {{}}\n\
             #[cfg_attr({cfg}, doc = \"a\")]\npub fn v{i}() {{}}\n\
             /// a\n#[cfg_attr({cfg}, doc = \"b.\")]\npub fn w{i}() {{}}\n\
             #[cfg_attr({cfg}, doc = \"[`Vec`]`<u8>` is a list.\")]\npub fn aa{i}() {{}}\n\
             /// A list, [`Vec`]\n#[cfg_attr({cfg}, doc = \"`<u8>`\")]\npub fn ab{i}() {{}}\n\
             #[cfg_attr({cfg}, doc = \"a.\")]\n///! b.\npub fn ac{i}() {{}}\n\
             #[test]\n#[cfg_attr({cfg}, ignore)]\n#[cfg_attr({cfg}, should_panic)]\nfn r{i}() {{\n    panic!();\n}}\n"
        );
        code += &format!("#[cfg({not})]\npub mod s{i} {{\n    #[cfg_attr({cfg}, allow(dead_code))]\n    pub fn s() {{}}\n}}\n");
    }
    let of = |level: &str| format!("{level}({})", lints.map(|l| format!("clippy::{l}")).join(", "));
    let warned = format!("#![{}]\n", of("warn"));
    let main = "fn main() {}\n";
    let mut root = format!("{warned}pub mod by_unix;\npub mod by_feature;\n");
    for (i, cfg) in cfgs.iter().enumerate() {
        root += &format!("#[allow(dead_code)]\npub mod x{i};\n#[cfg_attr({cfg}, allow(dead_code))]\npub mod y{i};\n");
        files.push((format!("src/x{i}.rs"), format!("#![cfg_attr({cfg}, allow(dead_code))]\n")));
        files.push((format!("src/y{i}.rs"), "#![allow(dead_code)]\n".into()));
    }
    let features = "[features]\ndefault = [\"on\"]\non = []\noff = []\n";
    files.extend([
        ("Cargo.toml".into(), format!("{MANIFEST_2021}{features}[workspace]\n")),
        ("src/lib.rs".into(), format!("{root}{code}")),
        ("src/by_unix.rs".into(), format!("#![cfg_attr(unix, {})]\n{code}", of("allow"))),
        ("src/by_feature.rs".into(), format!("#![cfg_attr(feature = \"off\", {})]\n{code}", of("allow"))),
        ("tests/it.rs".into(), format!("{warned}{code}")),
        ("examples/ex.rs".into(), format!("{warned}{code}{main}")),
    ]);
    let (theirs, ours) = compare(&files.into_iter().collect()).unwrap_or_else(|e| panic!("it doesn't compile:\n{e}"));
    for lint in lints {
        let of = |all: &BTreeSet<Found>| all.iter().filter(|f| f.2 == format!("clippy::{lint}")).cloned().collect::<BTreeSet<_>>();
        let (theirs, ours) = (of(&theirs), of(&ours));
        let (missed, extra): (Vec<_>, Vec<_>) = (theirs.difference(&ours).collect(), ours.difference(&theirs).collect());
        assert!(missed.is_empty() && extra.is_empty(), "{lint}: clippy only {missed:?}, nagz only {extra:?}");
        assert!(theirs.len() > 1, "{lint}: {theirs:?}");
    }
}

/// #42: whether a type has a `Display`, or an `impl<T> From<T>`, is another thing in each build, wherever in the crate the `impl` is.
#[test]
fn an_impl_under_a_cfg_takes_a_finding_away_in_the_builds_that_have_it() {
    let lints = ["inherent_to_string", "inherent_to_string_shadow_display", "from_over_into"];
    let to_string = "impl ZZ {\n    pub fn to_string(&self) -> String {\n        String::new()\n    }\n}\n";
    let display = "impl std::fmt::Display for ZZ {\n    fn fmt(&self, _: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {\n        Ok(())\n    }\n}\n";
    let from = "impl<T: Copy> From<T> for ZZ<T> {\n    fn from(_: T) -> Self {\n        todo!()\n    }\n}\n";
    let into = "impl Into<P> for ZZ<u8> {\n    fn into(self) -> P {\n        P\n    }\n}\n";
    let cfgs =
        ["unix", "windows", "feature = \"off\"", "not(feature = \"off\")", "test", "not(test)", "any(test, windows)", "debug_assertions"];
    // The code of a file, and what is apart from it. nagz goes by a type's last name, so each has one of its own, with `file` in it.
    let code_of = |file: &str| {
        let by_macro = format!("display{file}");
        let mut code = format!("macro_rules! {by_macro} {{\n($t:ident) => {{\n{}}};\n}}\n", display.replace("ZZ", "$t"));
        let mut apart = String::new();
        for (i, cfg) in cfgs.iter().enumerate() {
            let shapes = [
                format!("pub struct ZZ;\n{to_string}#[cfg({cfg})]\n{display}"),
                format!("pub struct ZZ;\n{to_string}#[cfg({cfg})]\npub mod m {{\nuse super::ZZ;\n{display}}}\n"),
                format!("pub struct ZZ;\n{to_string}pub fn f() {{\n#[cfg({cfg})]\n{display}}}\n"),
                format!("pub struct ZZ;\n#[cfg({cfg})]\n{to_string}#[cfg(not({cfg}))]\n{display}"),
                format!("pub struct ZZ;\n#[cfg({cfg})]\n{to_string}#[cfg(test)]\n{display}"),
                format!("#[cfg({cfg})]\npub struct ZZ;\n#[cfg(not({cfg}))]\npub struct ZZ(pub u8);\n{to_string}#[cfg({cfg})]\n{display}"),
                format!("pub struct ZZ;\n{to_string}#[cfg({cfg})]\n{display}#[cfg(not({cfg}))]\n{display}"),
                format!("pub fn f() {{\npub struct ZZ;\n{to_string}#[cfg({cfg})]\n{display}ZZ.to_string();\n}}\n"),
                format!("pub fn f() {{\npub struct ZZ;\n{to_string}#[cfg({cfg})]\nconst _: () = {{\n{display}}};\nZZ.to_string();\n}}\n"),
                format!("pub struct P;\npub struct ZZ<T>(pub T);\n{into}#[cfg({cfg})]\n{from}"),
                format!("pub struct P;\npub struct ZZ<T>(pub T);\n{into}pub fn f() {{\n#[cfg({cfg})]\n{from}}}\n"),
                format!(
                    "pub fn f() {{\npub struct P;\npub struct ZZ<T>(pub T);\n{into}#[cfg({cfg})]\n{from}let _: P = ZZ(1u8).into();\n}}\n"
                ),
                format!("pub fn f() {{\npub struct P;\npub struct ZZ<T>(pub T);\n#[cfg({cfg})]\n{into}#[cfg(test)]\n{from}}}\n"),
                format!("pub struct ZZ;\n{to_string}#[cfg({cfg})]\n{by_macro}!(ZZ);\n"),
                format!("pub struct ZZ;\n{to_string}pub fn f() {{\n#[cfg({cfg})]\n{by_macro}!(ZZ);\n}}\n"),
                format!(
                    "pub struct ZZ;\n{to_string}pub mod m {{\nuse super::ZZ as QZZ;\n#[cfg({cfg})]\n{}}}\n",
                    display.replace("ZZ", "QZZ")
                ),
                format!("pub struct ZZ;\n{to_string}#[cfg({cfg})]\npub mod m {{\npub fn f() {{\nuse super::ZZ;\n{display}}}\n}}\n"),
                format!("pub struct ZZ;\n{to_string}"),
            ];
            let name = |n: usize| format!("S{i}x{n}{file}");
            for (n, shape) in shapes.iter().enumerate() {
                code += &format!("pub mod m{i}_{n} {{\n{}}}\n", shape.replace("ZZ", &name(n)));
            }
            let last = shapes.len() - 1;
            apart += &format!("#[cfg({cfg})]\n{}", display.replace("ZZ", &format!("super::m{i}_{last}::{}", name(last))));
        }
        (code, apart)
    };
    let warned = format!("#![warn({})]\n", lints.map(|l| format!("clippy::{l}")).join(", "));
    let allowed = |when: &str| format!("#![cfg_attr({when}, allow({}))]\n", lints.map(|l| format!("clippy::{l}")).join(", "));
    let with_all = |file: &str| {
        let (code, apart) = code_of(file);
        format!("{code}pub mod apart {{\n{apart}}}\n")
    };
    let (code, apart) = code_of("A");
    let main = "fn main() {}\n";
    let files = [
        ("Cargo.toml", format!("{MANIFEST_2021}[features]\noff = []\n[workspace]\n")),
        ("src/lib.rs", format!("{warned}pub mod by_tests;\npub mod by_others;\npub mod apart;\n{code}")),
        ("src/apart.rs", apart.replace("super::", "crate::")),
        ("src/by_tests.rs", format!("{}{}", allowed("not(test)"), with_all("B"))),
        ("src/by_others.rs", format!("{}{}", allowed("test"), with_all("C"))),
        ("src/main.rs", format!("{warned}{}{main}", with_all("D"))),
        ("tests/it.rs", format!("{warned}{}", with_all("E"))),
        ("examples/ex.rs", format!("{warned}{}{main}", with_all("F"))),
    ];
    let files: std::collections::BTreeMap<String, String> = files.into_iter().map(|(path, text)| (path.to_string(), text)).collect();
    let (theirs, ours) = compare(&files).unwrap_or_else(|e| panic!("it doesn't compile:\n{e}"));
    // A `Display` in a body of another module, or that a macro writes, is a gap of the lint that asks for one (`Lint::gap`).
    let shape_of = |(file, line, _): &Found| {
        let text = &files[file];
        let above = text.lines().take(*line as usize).filter_map(|l| l.strip_prefix("pub mod m")?.strip_suffix(" {")?.split_once('_'));
        above.last().map_or(0, |(_, n)| n.parse::<usize>().expect("a shape's number"))
    };
    for lint in lints {
        let of = |all: &BTreeSet<Found>| all.iter().filter(|f| f.2 == format!("clippy::{lint}")).cloned().collect::<BTreeSet<_>>();
        let (theirs, ours) = (of(&theirs), of(&ours));
        assert_eq!(ours.difference(&theirs).collect::<Vec<_>>(), Vec::<&Found>::new(), "{lint}: nagz only");
        let missed: BTreeSet<usize> = theirs.difference(&ours).map(shape_of).collect();
        let gap = if lint == "inherent_to_string_shadow_display" { BTreeSet::from([13, 14, 16]) } else { BTreeSet::new() };
        assert_eq!(missed, gap, "{lint}: the shapes that clippy only finds");
        for file in ["src/lib.rs", "src/by_tests.rs", "src/by_others.rs", "src/main.rs", "tests/it.rs", "examples/ex.rs"] {
            assert!(ours.iter().any(|f| f.0 == file), "{lint} in {file}");
        }
    }
}

/// #42: an `impl` for a type of another module, by each way to name it, in each build: whether the type has a `Display` decides which of the two
/// lints it is.
#[test]
fn a_to_string_on_a_type_of_another_module_is_found_in_the_builds_that_clippy_finds_it_in() {
    let lints = ["inherent_to_string", "inherent_to_string_shadow_display"];
    let method = "pub fn to_string(&self) -> String { String::new() }";
    let display = |ty: &str| {
        format!("impl std::fmt::Display for {ty} {{ fn fmt(&self, _: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {{ Ok(()) }} }}\n")
    };
    let of_type = "pub mod b { pub struct ZZ; }\n";
    // What is beside the `impl`, and how it names the type.
    let heads = [
        ("", "b::ZZ"),
        ("", "(self::b::ZZ)"),
        ("use b::ZZ;\n", "ZZ"),
        ("use b::ZZ as QZZ;\n", "QZZ"),
        ("use b::*;\n", "ZZ"),
        ("type QZZ = b::ZZ;\n", "QZZ"),
        ("type RZZ = b::ZZ;\ntype QZZ = RZZ;\n", "QZZ"),
        ("pub mod c { pub type QZZ = super::b::ZZ; }\nuse c::QZZ;\n", "QZZ"),
        ("pub mod c { pub use super::b::ZZ; }\n", "c::ZZ"),
    ];
    let cfgs = ["all()", "test", "not(test)", "windows", "unix", "feature = \"off\""];
    let mut shapes = Vec::new();
    for (head, ty) in heads {
        let imp = format!("{head}impl {ty} {{\n{method}\n}}\n");
        shapes.push(format!("{of_type}{imp}"));
        shapes.push(format!("{of_type}{imp}pub mod d {{ {} }}\n", display("super::b::ZZ")));
        for cfg in cfgs {
            shapes.push(format!("{of_type}{imp}#[cfg({cfg})]\n{}", display(ty)));
            shapes.push(format!("{of_type}{head}#[cfg({cfg})]\nimpl {ty} {{\n{method}\n}}\n"));
            shapes.push(format!("pub mod b {{ pub struct ZZ;\n#[cfg({cfg})]\n{}}}\n{imp}", display("ZZ")));
        }
    }
    for cfg in &cfgs[1..] {
        let imp = |ty: &str| format!("impl {ty} {{\n{method}\n}}\n");
        let pick = |a: &str, b: &str| format!("#[cfg({cfg})]\n{a}#[cfg(not({cfg}))]\n{b}");
        let beside = format!("pub mod b {{ pub struct ZZ; {} }}\n", display("ZZ"));
        shapes.push(format!("{of_type}{}{}", pick("use b::ZZ;\n", "pub struct ZZ;\n"), imp("ZZ")));
        shapes.push(pick(of_type, &beside) + &imp("b::ZZ"));
        let two = format!("pub struct ZZ;\npub struct YZZ;\n{}", pick("type QZZ = ZZ;\n", "type QZZ = YZZ;\n"));
        shapes.push(format!("{two}{}", imp("QZZ")));
        shapes.push(format!("{two}{}{}", imp("QZZ"), display("ZZ")));
    }
    // What a glob gives by the name `String`, if it gives one.
    for (given, is_found) in [
        ("", true),
        ("struct String;", true),
        ("pub use std::fmt::*;", true),
        ("pub struct String;", false),
        ("pub type String = u8;", false),
    ] {
        let text = format!(
            "pub mod g {{ {given} }}\nuse g::*;\npub struct ZZ;\nimpl ZZ {{\npub fn to_string(&self) -> String {{ todo!() }}\n}}\n"
        );
        shapes.push(text.clone());
        // #394: whether it has parameters says nothing of the name.
        shapes.push(text.replace("struct ZZ;", "struct ZZ<T>(T);").replace("impl ZZ {", "impl<T> ZZ<T> {"));
        if is_found {
            shapes.push(text + &display("ZZ"));
        }
    }
    let code_of = |file: &str| {
        let modules =
            shapes.iter().enumerate().map(|(n, shape)| format!("pub mod m{n} {{\n{}}}\n", shape.replace("ZZ", &format!("S{n}{file}"))));
        modules.collect::<String>()
    };
    let apart = shapes.iter().enumerate().filter(|(_, shape)| shape.starts_with(of_type));
    let (mut types, mut impls) = (String::new(), String::new());
    for (n, shape) in apart {
        types += &format!("pub struct S{n}X;\n");
        let shape = shape.replace(of_type, "pub mod b { pub use crate::types::ZZ; }\n");
        impls += &format!("pub mod m{n} {{\n{}}}\n", shape.replace("ZZ", &format!("S{n}X")));
    }
    let levels = format!("#![allow(clippy::all)]\n#![warn({})]\n", lints.map(|l| format!("clippy::{l}")).join(", "));
    let files = [
        ("Cargo.toml", format!("{MANIFEST_2021}[features]\noff = []\n[workspace]\n")),
        ("src/lib.rs", format!("{levels}pub mod types;\npub mod impls;\n{}", code_of("A"))),
        ("src/types.rs", types),
        ("src/impls.rs", impls),
        ("examples/ex.rs", format!("{levels}{}fn main() {{}}\n", code_of("B"))),
    ];
    let files: std::collections::BTreeMap<String, String> = files.into_iter().map(|(path, text)| (path.to_string(), text)).collect();
    let (theirs, ours) = compare(&files).unwrap_or_else(|e| panic!("it doesn't compile:\n{e}"));
    for lint in lints {
        let of = |all: &BTreeSet<Found>| all.iter().filter(|f| f.2 == format!("clippy::{lint}")).cloned().collect::<BTreeSet<_>>();
        assert_eq!(of(&ours), of(&theirs), "{lint}");
        for file in ["src/lib.rs", "src/impls.rs", "examples/ex.rs"] {
            assert!(of(&theirs).iter().any(|f| f.0 == file), "{lint} in {file}");
        }
    }
}

/// #124: seed 81118 of the weekly run. The item that is off in clippy's build isn't on the line of the finding.
#[test]
fn an_item_that_is_off_after_a_test_module_is_a_known_difference() {
    if let Err(e) = check(&model::off_after_a_test_module()) {
        panic!("{e}");
    }
}

/// #74: the `#![..]`s of a module's file set levels for the attributes on its `mod` too, after those; where its `mod` finds the file, a
/// `cfg_attr` gives it and an inline module is around it.
#[test]
fn a_module_s_file_sets_the_levels_of_its_mod() {
    let manifest = format!("{MANIFEST_2021}[lints.clippy]\nallow_attributes = \"warn\"\n[workspace]\n");
    let blanket = "#[warn(clippy::restriction)]\n#[allow(clippy::pedantic, clippy::nursery)]\n";
    let quiet = "#![allow(clippy::restriction, clippy::blanket_clippy_restriction_lints)]\n";
    let allow = "#[allow(dead_code)]\n";
    let set = "clippy::allow_attributes";
    for (lib, path, inner, want) in [
        (format!("{blanket}mod a;\n"), "src/a.rs", quiet.to_string(), 0),
        (format!("{blanket}mod a;\n"), "src/a.rs", "#![allow(clippy::restriction)]\n".into(), 1),
        (format!("{allow}mod a;\n"), "src/a.rs", format!("#![allow({set})]\n"), 0),
        (format!("{allow}mod a;\n"), "src/a/mod.rs", format!("#![allow({set})]\n"), 0),
        (format!("{allow}mod a;\n"), "src/a.rs", String::new(), 1),
        (format!("{allow}mod a;\n"), "src/a.rs", format!("#![cfg_attr(test, allow({set}))]\n"), 1),
        (format!("{allow}mod a;\n"), "src/a.rs", format!("#![cfg_attr(all(), allow({set}))]\n"), 0),
        (format!("mod m {{\n{allow}pub mod a;\n}}\n"), "src/m/a.rs", format!("#![allow({set})]\n"), 0),
        (format!("{allow}#[path = \"b.rs\"]\nmod a;\n"), "src/b.rs", format!("#![allow({set})]\n"), 0),
        (format!("{allow}#[cfg_attr(all(), path = \"b.rs\")]\nmod a;\n"), "src/b.rs", format!("#![allow({set})]\n"), 0),
        (format!("#![allow({set})]\n{allow}mod a;\n"), "src/a.rs", format!("#![warn({set})]\n"), 1),
    ] {
        let shown = format!("{lib}--- {path}\n{inner}");
        let files = [("Cargo.toml", manifest.clone()), ("src/lib.rs", lib), (path, inner)];
        let files = files.map(|(path, text)| (path.to_string(), text)).into_iter().collect();
        let (theirs, ours) = compare(&files).unwrap_or_else(|e| panic!("it doesn't compile:\n{e}\n{shown}"));
        let on_mod = |all: &BTreeSet<Found>| {
            let of_them = |f: &&Found| f.0 == "src/lib.rs" && [set, "clippy::blanket_clippy_restriction_lints"].contains(&f.2.as_str());
            all.iter().filter(of_them).cloned().collect::<BTreeSet<_>>()
        };
        assert_eq!((on_mod(&theirs).len(), on_mod(&ours)), (want, on_mod(&theirs)), "{shown}");
    }
}

/// #74: a finding on the first line of a file is one of that file, and not of the crate.
#[test]
fn only_a_finding_with_no_place_of_its_own_is_the_crate_s() {
    let name = "clippy::blanket_clippy_restriction_lints";
    let of_crate = ("(the crate's root)".to_string(), 1, name.to_string());
    assert_eq!(place("clippy.toml", (1, 1), name), of_crate);
    assert_eq!(place("src/lib.rs", (1, 1), name), of_crate);
    assert_eq!(place("src/a.rs", (1, 9), name), ("src/a.rs".to_string(), 1, name.to_string()));
}

/// What clippy and nagz report on each pinned crate, as `(file, line, lint)`.
type Expected = &'static [(&'static str, u32, &'static str)];

#[rustfmt::skip]
const EXPECTED: &[(&str, Expected, Expected)] = &[
    ("legacy:constant", &[("src/lib.rs", 3, "deprecated")], &[]),
    ("unwrap:user-type", &[], &[("src/lib.rs", 8, "clippy::unwrap_used")]),
    ("map-unwrap-or:unsettled", &[("src/lib.rs", 2, "clippy::map_unwrap_or")], &[]),
    ("index:inferred", &[("src/lib.rs", 3, "clippy::indexing_slicing")], &[]),
    ("glob-in-module", &[("src/lib.rs", 3, "clippy::borrowed_box")], &[]),
    ("import", &[("src/lib.rs", 2, "clippy::wildcard_imports")], &[]),
    ("import:glob", &[("src/lib.rs", 2, "unused_imports")], &[]),
    ("std-path:level", &[("src/lib.rs", 2, "clippy::std_instead_of_alloc")], &[("src/lib.rs", 4, "clippy::std_instead_of_alloc")]),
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

/// The lints whose snippets are items that the crate has to export.
const EXPORTED: &[&str] =
    &["clippy::exhaustive_enums", "clippy::exhaustive_structs", "clippy::missing_errors_doc", "clippy::missing_panics_doc"];

/// Each snippet in a module of its own under `attr`, so that a name is only its own snippet's; and the line where each one's starts, with
/// its lint.
fn every_snippet(attr: &str) -> (String, Vec<(usize, &'static str)>) {
    let mut lib = String::new();
    let mut starts = Vec::new();
    for (ix, (lint, _)) in snippets::SNIPPETS.iter().enumerate() {
        let n = u32::try_from(ix).expect("a small number");
        starts.push((lib.lines().count() + 1, *lint));
        let text = snippets::items(u16::try_from(ix).expect("a small number"), n).concat().join("\n");
        // A lint on what a crate exports has nothing to find in a private module.
        let vis = if EXPORTED.contains(lint) { "pub " } else { "" };
        lib += &format!("{attr}{vis}mod n{n} {{\n{text}\n}}\n");
    }
    (lib, starts)
}

/// In code that a `cfg` is known to leave out of the build here, nagz finds what clippy finds: what the lints that clippy runs before it
/// applies a `cfg` say, in a file that is loaded. With the setting it finds what it finds in any code, and so it does where it can't
/// tell.
#[test]
fn code_that_is_off_has_the_findings_of_clippy_or_with_the_setting_all_of_them() {
    let groups = ["all", "pedantic", "nursery", "restriction"].map(|g| format!("{g} = {{ level = \"warn\", priority = -1 }}\n")).concat();
    // The module around each snippet is one of `inline_modules`, which needs a module to be in a build.
    let manifest = format!(
        "{MANIFEST_2021}[features]\nextra = []\n[lints.clippy]\n{groups}ref_patterns = \"allow\"\ninline_modules = \"allow\"\n[workspace]\n"
    );
    let off = if cfg!(windows) { "unix" } else { "windows" };
    let ours = |files: &std::collections::BTreeMap<String, String>, check_cfg_off: bool| {
        let dir = Scratch::new("cfg-off");
        dir.write(files);
        let mut config = Config::with_every_preview();
        config.check_cfg_off = check_cfg_off;
        let found = lint_tree(&dir.0, &config, &mut Cache::default(), 2).findings;
        found.iter().map(|(path, f)| place(path, (f.line, f.column), f.lint.name())).collect::<BTreeSet<Found>>()
    };
    let in_code =
        |found: &BTreeSet<Found>| found.iter().filter(|(path, ..)| path != "(the crate's root)").cloned().collect::<BTreeSet<_>>();
    let files = [("Cargo.toml", manifest.clone()), ("clippy.toml", String::new()), ("src/lib.rs", every_snippet("\n").0)];
    let mut all = in_code(&ours(&files.map(|(path, text)| (path.to_string(), text)).into_iter().collect(), false));
    // Most snippets have a function that ends in a value, and it is one of `NEED_A_BUILD`: the shares below would be its alone.
    // So it is with docs: each item in a private module lacks them, and an item that no build has is none of the crate's.
    all.retain(|(.., lint)| !matches!(lint.as_str(), "clippy::implicit_return" | "clippy::missing_docs_in_private_items"));
    for cfg in ["any()", off, &format!("{off},"), "feature = \"extra\"", "all(test, not(test),)", "not(debug_assertions)"] {
        let (lib, _) = every_snippet(&format!("#[cfg({cfg})]\n"));
        let files = [
            ("Cargo.toml", manifest.clone()),
            ("clippy.toml", String::new()),
            ("src/lib.rs", format!("{lib}#[cfg({cfg})]\nmod not_loaded;\nmod off_inside;\n")),
            ("src/not_loaded.rs", every_snippet("").0),
            ("src/off_inside.rs", format!("#![cfg({cfg})]\n{}", every_snippet("").0)),
        ];
        let files = files.map(|(path, text)| (path.to_string(), text)).into_iter().collect();
        let (theirs, found) = compare(&files).unwrap_or_else(|e| panic!("{cfg} doesn't compile:\n{e}"));
        assert_eq!(in_code(&found), in_code(&theirs), "{cfg}");
        let early = in_code(&theirs);
        assert!(early.iter().any(|(path, ..)| path == "src/off_inside.rs") && early.iter().all(|(path, ..)| path != "src/not_loaded.rs"));
        let with = in_code(&ours(&files, true));
        assert!(with.is_superset(&early) && with.len() > early.len() * 3, "{cfg}: {} with the setting", with.len());
        // Some lints need code to be in a build, whatever the setting: they aren't asked where no build has it.
        let missing: Vec<_> = all.iter().filter(|f| f.0 == "src/lib.rs" && !with.contains(f)).collect();
        assert!(missing.len() * 3 < all.len(), "{cfg}: {} of {} missing: {missing:?}", missing.len(), all.len());
    }
    // What a build script turns on has every finding, `docsrs` too, which is off without one.
    let script = "fn main() {\n    println!(\"cargo::rustc-cfg=feature=\\\"extra\\\"\");\n    println!(\"cargo::rustc-cfg=has_x\");\n    println!(\"cargo::rustc-cfg=docsrs\");\n}\n";
    for cfg in ["feature = \"extra\"", "has_x,", "docsrs"] {
        let lib = every_snippet(&format!("#[cfg({cfg})]\n")).0;
        let files = [("Cargo.toml", manifest.clone()), ("clippy.toml", String::new()), ("build.rs", script.into()), ("src/lib.rs", lib)];
        let files = files.map(|(path, text)| (path.to_string(), text)).into_iter().collect();
        let (theirs, found) = compare(&files).unwrap_or_else(|e| panic!("{cfg} with a build script doesn't compile:\n{e}"));
        let of_lib = |found: &BTreeSet<Found>| found.iter().filter(|(path, ..)| path == "src/lib.rs").cloned().collect::<BTreeSet<_>>();
        assert_eq!(of_lib(&found), of_lib(&ours(&files, true)), "{cfg} with a build script");
        let (more, less) = (of_lib(&found), of_lib(&theirs));
        let only = |a: &BTreeSet<Found>, b: &BTreeSet<Found>| a.difference(b).map(|f| f.2.clone()).collect::<BTreeSet<_>>();
        assert_eq!(only(&more, &less), BTreeSet::new(), "{cfg} with a build script");
        let new: Vec<String> = only(&less, &more).into_iter().filter(|lint| !NEED_A_BUILD.contains(&lint.as_str())).collect();
        // These wait for the whole crate, so they take another tool's name for off all the same (README, `any(test, has_x)`; #197).
        let silent: &[&str] = if cfg == "docsrs" {
            &[
                "clippy::exhaustive_enums",
                "clippy::exhaustive_structs",
                "clippy::macro_metavars_in_unsafe",
                "clippy::missing_docs_in_private_items",
                "clippy::missing_errors_doc",
                "clippy::missing_inline_in_public_items",
                "clippy::module_name_repetitions",
                "clippy::multiple_inherent_impl",
                "clippy::redundant_pub_crate",
                "deprecated",
                "unused_imports",
                "unused_macros",
            ]
        } else {
            &[]
        };
        assert_eq!(new, silent, "{cfg} with a build script");
        // Another tool's name takes what waits for the crate with it (`silent`), and what needs a build: the rest is counted, so that a new
        // lint that needs one doesn't change the share.
        let count = |found: &BTreeSet<Found>| found.iter().filter(|(.., lint)| !NEED_A_BUILD.contains(&lint.as_str())).count();
        let (some, every) = (count(&of_lib(&found)), count(&all));
        assert!(some * 2 > every, "{cfg}: {some} of {every}");
    }
    // Clippy's build may have the processor's feature or not, which nagz doesn't ask rustc.
    let lib = "#[cfg(target_feature = \"avx512f\")]\npub fn f() -> u8 {\n    return 1;\n}\n";
    let files =
        [("Cargo.toml", manifest), ("src/lib.rs", lib.to_string())].map(|(path, text)| (path.to_string(), text)).into_iter().collect();
    assert!(ours(&files, false).contains(&("src/lib.rs".into(), 3, "clippy::needless_return".into())));
}

/// #42: code under a `cfg` that is on for the target here has the findings of clippy, on an item, in a file and on a file's `mod`.
#[test]
fn code_that_is_on_for_this_target_has_the_findings_of_clippy() {
    let groups = ["all", "pedantic", "nursery", "restriction"].map(|g| format!("{g} = {{ level = \"warn\", priority = -1 }}\n")).concat();
    let manifest =
        format!("{MANIFEST_2021}[features]\ndefault = [\"on\"]\non = []\n[lints.clippy]\n{groups}ref_patterns = \"allow\"\n[workspace]\n");
    let without = format!("{manifest}[profile.dev]\ndebug-assertions = false\n");
    let (on, off) = if cfg!(windows) { ("windows", "unix") } else { ("unix", "windows") };
    let (os, arch) = (std::env::consts::OS, std::env::consts::ARCH);
    let script = "fn main() {\n    println!(\"cargo::rustc-check-cfg=cfg(has_x)\");\n}\n";
    for (cfg, script) in [
        (on.to_string(), None),
        (format!("not({off})"), None),
        (format!("all(target_os = \"{os}\", target_arch = \"{arch}\", not(test))"), None),
        (format!("any(test, {off})"), None),
        (format!("all({on}, feature = \"on\")"), Some(script)),
        (format!("any({on}, has_x)"), Some(script)),
        ("debug_assertions".to_string(), Some(script)),
        ("not(debug_assertions)".to_string(), None),
    ] {
        let manifest = if cfg == "not(debug_assertions)" { &without } else { &manifest };
        // One crate for each: a macro that is exported has one name in the whole crate.
        let on_items = [("src/lib.rs", every_snippet(&format!("#[cfg({cfg})]\n")).0), ("src/a.rs", String::new())];
        let on_the_mod = [("src/lib.rs", format!("#[cfg({cfg})]\npub mod a;\n")), ("src/a.rs", every_snippet("").0)];
        let in_the_file = [("src/lib.rs", "pub mod a;\n".into()), ("src/a.rs", format!("#![cfg({cfg})]\n{}", every_snippet("").0))];
        for (form, code) in [("items", on_items), ("the mod", on_the_mod), ("the file", in_the_file)] {
            let script = script.map(|text| ("build.rs", text.to_string()));
            let files = [("Cargo.toml", manifest.clone()), ("clippy.toml", String::new())].into_iter().chain(code).chain(script);
            let files = files.map(|(path, text)| (path.to_string(), text)).collect();
            let (theirs, ours) = compare(&files).unwrap_or_else(|e| panic!("{cfg} on {form} doesn't compile:\n{e}"));
            let only = |a: &BTreeSet<Found>, b: &BTreeSet<Found>| a.difference(b).map(|f| format!("  {f:?}\n")).collect::<String>();
            assert!(ours == theirs, "{cfg} on {form}: nagz only:\n{}clippy only:\n{}", only(&ours, &theirs), only(&theirs, &ours));
            assert!(theirs.len() > snippets::SNIPPETS.len(), "{cfg} on {form}: {}", theirs.len());
        }
    }
}

/// #340: a type and its `impl` under one `cfg` that the profile decides, and under one that nagz can't tell of.
#[test]
fn a_type_and_an_impl_under_debug_assertions_are_compared() {
    let both = |cfg: &str, name: &str| {
        format!(
            "#[cfg({cfg})]\npub mod {name} {{\n    #[derive(Hash)]\n    pub struct A;\n    impl PartialEq for A {{\n        \
             fn eq(&self, _: &Self) -> bool {{\n            true\n        }}\n    }}\n}}\n"
        )
    };
    let lib = both("debug_assertions", "a") + &both("not(debug_assertions)", "b");
    for (profile, line) in [("", 3), ("[profile.dev]\ndebug-assertions = false\n", 13)] {
        let files = [("Cargo.toml", format!("{MANIFEST_2021}[workspace]\n{profile}")), ("src/lib.rs", lib.clone())];
        let files = files.map(|(path, text)| (path.to_string(), text)).into_iter().collect();
        let (theirs, ours) = compare(&files).unwrap_or_else(|e| panic!("doesn't compile:\n{e}"));
        assert_eq!(ours, theirs, "{profile}");
        assert_eq!(theirs, BTreeSet::from([("src/lib.rs".into(), line, "clippy::derived_hash_with_manual_eq".into())]), "{profile}");
    }
}

/// #42: a block with nothing after it in a build gives its function the value there, and then `semicolon_outside_block` says nothing.
#[test]
fn a_block_that_ends_its_function_in_one_build_is_no_statement_there() {
    let (on, off) = if cfg!(windows) { ("windows", "unix") } else { ("unix", "windows") };
    let block = "    {\n        drop(1);\n    }\n";
    let mut lib = String::new();
    let cfgs = ["test", "not(test)", on, off, "debug_assertions", "not(debug_assertions)", "all()", "any()"];
    for (n, cfg) in cfgs.iter().enumerate() {
        // Before a statement, a value and an item under the `cfg`, before two, and one of a pair.
        for (kind, body) in [
            ("statement", format!("{block}    #[cfg({cfg})]\n    drop(2);\n")),
            ("value", format!("{block}    #[cfg({cfg})]\n    drop(2)\n")),
            ("item", format!("{block}    #[cfg({cfg})]\n    const _: u8 = 2;\n")),
            ("two", format!("{block}    #[cfg(any())]\n    drop(2);\n    #[cfg({cfg})]\n    drop(3);\n")),
            ("pair", format!("    #[cfg({cfg})]\n{block}    #[cfg(not({cfg}))]\n{block}")),
            ("more", format!("    #[cfg({cfg})]\n{block}    drop(2);\n")),
        ] {
            lib += &format!("pub fn {kind}_{n}() {{\n{body}}}\n");
        }
    }
    let manifest = format!("{MANIFEST_2021}[lints.clippy]\nsemicolon_outside_block = \"warn\"\n[workspace]\n");
    let files = [
        ("Cargo.toml", manifest),
        ("src/lib.rs", lib.clone()),
        ("examples/e.rs", format!("{lib}fn main() {{}}\n")),
        ("tests/t.rs", format!("#![cfg_attr(not(test), allow(clippy::semicolon_outside_block))]\n{lib}")),
    ];
    let files = files.map(|(path, text)| (path.to_string(), text)).into_iter().collect();
    let (theirs, ours) = compare(&files).unwrap_or_else(|e| panic!("doesn't compile:\n{e}"));
    let of = |found: &BTreeSet<Found>| found.iter().filter(|f| f.2 == "clippy::semicolon_outside_block").cloned().collect::<BTreeSet<_>>();
    assert_eq!(of(&ours), of(&theirs));
    let in_the = |path: &str| of(&theirs).iter().filter(|f| f.0 == path).count();
    assert!(in_the("src/lib.rs") > in_the("examples/e.rs") && in_the("examples/e.rs") > 10, "{theirs:?}");
}

/// #42: what a macro of the file writes is test code by the attributes that it has there, whatever else the definition has, and a `cfg(test)` on a
/// call is gone with it. `print_literal` isn't among these: `Lint::gap` has what a macro gives it.
#[test]
fn what_a_macro_writes_is_test_code_where_clippy_takes_it_for_that() {
    let lints = [
        "dbg_macro",
        "disallowed_names",
        "expect_used",
        "explicit_write",
        "impl_trait_in_params",
        "indexing_slicing",
        "missing_assert_message",
        "panic",
        "print_stderr",
        "print_stdout",
        "trailing_empty_array",
        "unwrap_used",
        "use_debug",
    ];
    let bodies = [
        "pub fn a(o: Option<u8>) -> u8 { o.unwrap() }",
        "pub fn b(o: Option<u8>) -> u8 { o.expect(\"a\") }",
        "pub fn c() { dbg!(1); }",
        "pub fn d() { panic!(\"a\") }",
        "pub fn e() { println!(\"a\"); eprintln!(\"{:?}\", 1); }",
        "pub fn f(v: &[u8], i: usize) -> u8 { v[i] }",
        "pub fn g(#[cfg(test)] _a: impl crate::T, #[cfg(not(test))] _b: impl crate::T) {}",
        "pub struct S { a: u8, b: [u8; 0] }",
        "pub fn h() { let foo = 1; }",
        "pub fn i() { use std::io::Write; write!(std::io::stdout(), \"a\").unwrap(); }",
        "pub fn j(a: bool) { assert!(a); }",
    ];
    let (mut code, mut n) = ("pub trait T {}\n".to_string(), 0);
    for before in ["", "#[test] fn t() {}", "#[cfg(test)] mod t {}"] {
        for around in [["", ""], ["#[cfg(test)] pub mod a {", "}"], ["#[cfg(not(test))] pub mod a {", "}"]] {
            for on_call in ["", "#[cfg(test)]", "#[cfg(not(test))]"] {
                for own in ["", "#[cfg(test)]", "#[cfg(not(test))]", "#[cfg(any(test, windows))]"] {
                    let items = bodies.map(|body| format!("{own} {body}\n")).concat();
                    let items = format!("{}\n{items}{}", around[0], around[1]);
                    code += &format!("pub mod w{n} {{\nmacro_rules! m {{ () => {{ {before} {items} }} }}\n{on_call}\nm!();\n}}\n");
                    code += &format!(
                        "pub mod g{n} {{\nmacro_rules! m {{ ($($t:tt)*) => {{ {before} $($t)* }} }}\n{on_call}\nm! {{ {items} }}\n}}\n"
                    );
                    n += 1;
                }
            }
        }
    }
    let warned = format!("#![warn({})]\n#![allow(dead_code, unused)]\n", lints.map(|l| format!("clippy::{l}")).join(", "));
    let options = ["dbg", "expect", "indexing-slicing", "panic", "print", "unwrap"].map(|l| format!("allow-{l}-in-tests = true\n"));
    let files = [
        ("Cargo.toml", format!("{MANIFEST_2021}[workspace]\n")),
        ("clippy.toml", options.concat()),
        ("src/lib.rs", format!("{warned}{code}")),
        ("examples/ex.rs", format!("{warned}{code}fn main() {{}}\n")),
    ];
    let files = files.map(|(path, text)| (path.to_string(), text)).into_iter().collect();
    let (theirs, ours) = compare(&files).unwrap_or_else(|e| panic!("it doesn't compile:\n{e}"));
    for lint in lints {
        let of = |all: &BTreeSet<Found>| all.iter().filter(|f| f.2 == format!("clippy::{lint}")).cloned().collect::<Vec<_>>();
        assert!(!of(&theirs).is_empty(), "{lint}");
        assert_eq!(of(&ours), of(&theirs), "{lint}");
    }
}

/// #42: a `cfg_attr` that gives no macro, or none in the build that has the `cfg`, leaves an item with its attributes.
#[test]
fn a_cfg_not_test_is_found_beside_what_a_cfg_attr_gives() {
    let mut code = String::new();
    let mut n = 0;
    for given in ["derive(Clone)", "derive(Clone, Debug), must_use", "repr(C)", "allow(unused)"] {
        for when in ["unix", "windows", "feature = \"off\"", "test", "not(test)", "any()"] {
            for cfg in ["cfg(not(test))", "cfg_attr(all(), cfg(not(test)))", "cfg(any(not(test), debug_assertions))"] {
                code += &format!("#[{cfg}]\n#[cfg_attr({when}, {given})]\npub struct S{n}(pub u8);\n");
                code += &format!("#[cfg_attr({when}, {given})]\n#[{cfg}]\npub struct R{n}(pub u8);\n");
                n += 1;
            }
        }
    }
    let warned = "#![warn(clippy::cfg_not_test)]\n";
    let files = [
        ("Cargo.toml", format!("{MANIFEST_2021}[features]\noff = []\n[workspace]\n")),
        ("src/lib.rs", format!("{warned}{code}")),
        ("tests/it.rs", format!("{warned}{code}")),
    ];
    let files = files.map(|(path, text)| (path.to_string(), text)).into_iter().collect();
    let (theirs, ours) = compare(&files).unwrap_or_else(|e| panic!("it doesn't compile:\n{e}"));
    let of = |all: &BTreeSet<Found>| all.iter().filter(|f| f.2 == "clippy::cfg_not_test").cloned().collect::<Vec<_>>();
    assert!(of(&theirs).len() > 2 * n, "{theirs:?}");
    assert_eq!(of(&ours), of(&theirs));
}

/// #42: seed 920003. Clippy looks for a safety comment above the first item of a crate, and above what rustc writes anew for a loop or an `.await`,
/// in the first file that it has loaded, which is the `clippy.toml` where there is one. The fixture `safety_comments_of_a_root` is a crate without.
#[test]
fn a_safety_comment_is_looked_for_in_the_first_file_that_clippy_loads() {
    let lints = ["undocumented_unsafe_blocks", "unnecessary_safety_comment"];
    let rest = "pub const unsafe fn h() -> u8 {\n    0\n}\npub struct S(pub *const u8);\npub fn k() {} // SAFETY: a\npub const B: u8 = unsafe { h() };\n\
                pub fn l() {\n    // SAFETY: a\n    while unsafe { h() } > 0 {}\n    // SAFETY: a\n    for _ in 0..1 {}\n}\n";
    let firsts = [
        "// SAFETY: a\npub fn f() {}\n",
        "/// Safety: a\npub unsafe fn f() {}\n",
        "unsafe impl Send for S {}\n",
        "// SAFETY: a\nunsafe impl Send for S {}\n",
        "pub const A: u8 = unsafe { h() };\n",
        "// SAFETY: a\npub const A: u8 = unsafe { h() };\n",
        "#[cfg(any())]\npub fn f() {}\nunsafe impl Send for S {}\n",
    ];
    let warned = lints.map(|l| format!("{l} = \"warn\"\n")).concat();
    let mut counts = BTreeSet::new();
    for (name, toml) in [("clippy.toml", ""), (".clippy.toml", ""), ("clippy.toml", "# a\n"), ("clippy.toml", "\u{feff}")] {
        let mut files = vec![
            ("Cargo.toml".to_string(), format!("{MANIFEST_2021}[lints.clippy]\n{warned}[workspace]\n")),
            (name.to_string(), toml.to_string()),
        ];
        let mut lib = String::new();
        for (n, first) in firsts.iter().enumerate() {
            lib += &format!("pub mod m{n};\n");
            files.push((format!("src/m{n}.rs"), format!("{first}{rest}")));
            for (kind, top) in [("plain", ""), ("attribute", "#![allow(unused)]\n"), ("comment", "// A.\n\n")] {
                files.push((format!("examples/{kind}{n}.rs"), format!("{top}{first}{rest}fn main() {{}}\n")));
            }
        }
        files.push(("src/lib.rs".to_string(), lib));
        let (theirs, ours) = compare(&files.into_iter().collect()).unwrap_or_else(|e| panic!("it doesn't compile:\n{e}"));
        let of =
            |all: &BTreeSet<Found>| all.iter().filter(|f| lints.iter().any(|l| f.2 == format!("clippy::{l}"))).cloned().collect::<Vec<_>>();
        assert_eq!(of(&ours), of(&theirs), "{name} {toml:?}");
        counts.insert(of(&theirs).len());
    }
    // An empty one, and one with text.
    assert_eq!(counts.len(), 2, "{counts:?}");
}

/// #331: a binding that is there with `cfg(test)` alone and one that is there without it are in no build together.
#[test]
fn bindings_of_two_builds_shadow_nothing_for_both() {
    let (on, off) = if cfg!(windows) { ("windows", "unix") } else { ("unix", "windows") };
    let lints = ["shadow_reuse", "shadow_same", "shadow_unrelated"].map(|l| format!("{l} = \"warn\"\n")).concat();
    let manifest = format!("{MANIFEST_2021}[lints.clippy]\n{lints}[workspace]\n");
    let mut lib = String::new();
    let pairs = [
        ("test".to_string(), "not(test)".to_string()),
        (format!("any(test, {off})"), format!("not(any(test, {off}))")),
        (format!("all({on}, test)"), format!("all({on}, not(test))")),
    ];
    for (n, (first, second)) in pairs.iter().enumerate() {
        let two = format!("    #[cfg({first})]\n    let b = 1;\n    #[cfg({second})]\n    let b = 2;\n");
        lib += &format!("pub fn apart_{n}() -> u8 {{\n{two}    b\n}}\n");
        lib += &format!("pub fn after_{n}() -> u8 {{\n{two}    let b = b + 1;\n    b\n}}\n");
    }
    let files = [("Cargo.toml", manifest), ("src/lib.rs", lib)].map(|(path, text)| (path.to_string(), text)).into_iter().collect();
    let (theirs, ours) = compare(&files).unwrap_or_else(|e| panic!("doesn't compile:\n{e}"));
    assert_eq!(ours, theirs);
    let shadows = theirs.iter().filter(|f| f.2.starts_with("clippy::shadow_")).count();
    assert_eq!(shadows, pairs.len(), "{theirs:?}");
}

/// #42: seed 12001. A module after the test module silences the lint only where the build here has it.
#[test]
fn a_module_that_a_feature_leaves_out_is_not_after_the_test_module() {
    let script = "fn main() {\n    println!(\"cargo::rustc-cfg=feature=\\\"off\\\"\");\n}\n";
    for (after, script, is_found) in [
        ("#[cfg(feature = \"off\")]\nmod a {}\n", None, true),
        ("#[cfg(all(any(unix, windows), feature = \"off\"))]\nmod a {}\n#[cfg(any())]\nmod b {}\n", None, true),
        ("#[cfg(feature = \"on\")]\nmod a {}\n", None, false),
        ("#[cfg(feature = \"off\")]\nmod a {}\nmod b {}\n", None, false),
        ("#[cfg(feature = \"off\")]\nmod a {}\n", Some(script), false),
    ] {
        let manifest = format!("{MANIFEST_2021}[features]\ndefault = [\"on\"]\non = []\noff = []\n[workspace]\n");
        let lib = format!("#[cfg(test)]\nmod tests {{}}\npub fn f() {{}}\n{after}");
        let files = [("Cargo.toml", manifest), ("src/lib.rs", lib)].into_iter().chain(script.map(|s| ("build.rs", s.to_string())));
        let files = files.map(|(path, text)| (path.to_string(), text)).collect();
        let (theirs, ours) = compare(&files).unwrap_or_else(|e| panic!("{after} doesn't compile:\n{e}"));
        assert_eq!(ours, theirs, "{after}");
        assert_eq!(theirs.iter().any(|f| f.2 == "clippy::items_after_test_module"), is_found, "{after}");
    }
}

/// Each snippet breaks the lint that it is there for, and nagz and clippy find the same in all of them, with every group on.
#[test]
fn each_snippet_breaks_its_lint_for_both() {
    let groups = ["all", "pedantic", "nursery", "restriction"].map(|g| format!("{g} = {{ level = \"warn\", priority = -1 }}\n")).concat();
    // Where `ref_patterns` is on, clippy doesn't look for `toplevel_ref_arg`: only its own snippet turns it on.
    let groups = format!("{groups}ref_patterns = \"allow\"\n");
    // Some lints are for some editions.
    let mut missing: BTreeSet<&str> = snippets::SNIPPETS.iter().map(|(lint, _)| *lint).collect();
    for edition in [2015, 2024] {
        let (lib, starts) = every_snippet("");
        let manifest =
            format!("[package]\nname = \"p\"\nversion = \"0.0.0\"\nedition = \"{edition}\"\n[lints.clippy]\n{groups}[workspace]\n");
        let files = [("Cargo.toml", manifest), ("clippy.toml", String::new()), ("src/lib.rs", lib.clone())];
        let files = files.into_iter().map(|(path, text)| (path.to_string(), text)).collect();
        let (theirs, ours) = compare(&files).unwrap_or_else(|e| panic!("edition {edition} doesn't compile:\n{e}"));
        let lines: Vec<&str> = lib.lines().collect();
        let shown = |(_, line, lint): &Found| format!("  {lint}: {line}: {}\n", lines.get(*line as usize - 1).unwrap_or(&""));
        let only = |a: &BTreeSet<Found>, b: &BTreeSet<Found>| a.difference(b).map(shown).collect::<String>();
        let ends = starts.iter().skip(1).map(|(line, _)| *line).chain([lines.len() + 1]);
        for ((from, lint), to) in starts.iter().zip(ends) {
            if theirs.iter().any(|(_, line, l)| l == lint && (*from..to).contains(&(*line as usize))) {
                missing.remove(lint);
            }
        }
        let (more, less) = (only(&ours, &theirs), only(&theirs, &ours));
        assert!(more.is_empty() && less.is_empty(), "edition {edition}: nagz only:\n{more}clippy only:\n{less}");
    }
    assert!(missing.is_empty(), "snippets without a finding of their lint: {missing:?}");
}

/// The lints on what `cargo metadata` says.
const OF_THE_PACKAGES: [&str; 4] =
    ["clippy::cargo_common_metadata", "clippy::negative_feature_names", "clippy::redundant_feature_names", "clippy::wildcard_dependencies"];

/// What clippy says of packages in the workspace at `root`, by its message: it gives no place.
fn said_of_packages(root: &Path) -> BTreeSet<(String, String)> {
    let out = std::process::Command::new("cargo")
        .args(["clippy", "--message-format=json", "--quiet", "--offline", "--workspace", "--all-targets"])
        .current_dir(root)
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("RUSTFLAGS")
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .env_remove("CLIPPY_CONF_DIR")
        .env("CARGO_INCREMENTAL", "0")
        .output()
        .expect("cargo clippy");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let messages = String::from_utf8_lossy(&out.stdout).into_owned();
    let messages = messages.lines().filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok());
    let text = |v: &serde_json::Value| v.as_str().unwrap_or_default().to_string();
    let found = messages.map(|m| (text(&m["message"]["code"]["code"]), text(&m["message"]["message"])));
    found.filter(|(lint, _)| OF_THE_PACKAGES.contains(&lint.as_str())).collect()
}

/// The lints on what `cargo metadata` says are about every member, whichever crate clippy compiles; `wildcard_dependencies` is about the
/// first alone, and a test that cargo resolves offline has none of a registry's: the fixture `cargo_metadata.toml.txt` has those.
#[test]
fn what_clippy_says_of_packages_is_about_all_members() {
    let package = |name: &str, more: &str| format!("[package]\nname = \"{name}\"\nedition = \"2021\"\n{more}");
    let whole =
        "version = \"0.1.0\"\ndescription = \"d\"\nlicense = \"MIT\"\nrepository = \"r\"\nkeywords = [\"k\"]\ncategories = [\"c\"]\n";
    let on = "#![warn(clippy::cargo)]\n";
    let workspace = "[workspace]\nmembers = [\"m*\", \"z\"]\nexclude = [\"out\"]\n[workspace.package]\nversion = \"0.1.0\"\npublish = false\nkeywords = [\"\"]\ncategories = [\"c\"]\n";
    // `out` is no member, `by-path` is one by the dependency on it.
    let members = || {
        vec![
            ("m1/Cargo.toml", package("m1", "version.workspace = true\nkeywords.workspace = true\n[features]\nno-std = []\n")),
            (
                "m2/Cargo.toml",
                package("m2", "version = \"0.1.0\"\npublish.workspace = true\ncategories.workspace = true\n[features]\nno-std = []\n"),
            ),
            (
                "z/Cargo.toml",
                package(
                    "z",
                    "[features]\nuse-z-support = []\n[dependencies]\nwith-path = { path = \"../by-path\", package = \"by-path\", version = \"*\", optional = true }\n",
                ),
            ),
            ("by-path/Cargo.toml", package("by-path", whole).replace("\"MIT\"", "\"\"")),
            ("out/Cargo.toml", package("out", "version = \"0.1.0\"\n[features]\nno-out = []\n")),
        ]
    };
    for (name, root, lib, options, found) in [
        ("virtual", String::new(), on, "", 10),
        ("unpublished too", String::new(), on, "cargo-ignore-publish = true\n", 19),
        ("a root with a package", package("root", "version = \"0.1.0\"\n"), on, "", 15),
        ("off", String::new(), "", "", 0),
        ("one on", String::new(), "#![warn(clippy::negative_feature_names)]\n", "", 1),
        ("one off", String::new(), "#![warn(clippy::cargo)]\n#![allow(clippy::cargo_common_metadata)]\n", "", 4),
    ] {
        let mut files: std::collections::BTreeMap<String, String> =
            members().into_iter().map(|(path, text)| (path.to_string(), text)).collect();
        for dir in ["m2", "z", "by-path", "out"] {
            files.insert(format!("{dir}/src/lib.rs"), String::new());
        }
        // One crate alone turns them on.
        files.insert("m1/src/lib.rs".into(), lib.into());
        if !root.is_empty() {
            files.insert("src/lib.rs".into(), String::new());
        }
        files.insert("Cargo.toml".into(), root + workspace);
        files.insert("clippy.toml".into(), options.into());
        let toolchain = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("rust-toolchain.toml")).expect("a file");
        files.insert("rust-toolchain.toml".into(), toolchain);
        let dir = Scratch::new("packages");
        dir.write(&files);
        let ours: BTreeSet<(String, String)> = lint_tree(&dir.0, &Config::with_every_preview(), &mut Cache::default(), 2)
            .findings
            .into_iter()
            .map(|(_, f)| (f.lint.name().to_string(), f.message))
            .filter(|(lint, _)| OF_THE_PACKAGES.contains(&lint.as_str()))
            .collect();
        let theirs = said_of_packages(&dir.0);
        assert_eq!(ours, theirs, "{name}");
        assert_eq!(theirs.len(), found, "{name}: {theirs:#?}");
    }
}

/// `lint_groups_priority` has the level that the attributes of each crate's root give it, or the command line.
#[test]
fn a_manifests_lint_has_the_level_of_the_root_and_of_the_command_line() {
    let lints = "[lints.rust]\nunused = \"warn\"\ndead_code = \"allow\"\n";
    let manifest =
        format!("{MANIFEST_2021}{lints}[workspace]\nmembers = [\"m\"]\n[workspace.lints.rust]\nunused = \"deny\"\ndead_code = \"allow\"\n");
    let member = format!("{MANIFEST_2021}{lints}").replace("\"p\"", "\"m\"");
    let name = "clippy::lint_groups_priority";
    for (attr, flag, found) in [
        ("", None, 2),
        ("", Some(("-A", Level::Allow, name)), 0),
        ("", Some(("-A", Level::Allow, "clippy::correctness")), 0),
        ("", Some(("-A", Level::Allow, "clippy::all")), 0),
        ("", Some(("-W", Level::Warn, "clippy::all")), 2),
        ("", Some(("-F", Level::Forbid, name)), 2),
        ("#![allow(clippy::all)]", None, 0),
        ("#![cfg_attr(not(test), expect(clippy::lint_groups_priority))]", None, 2),
        ("#![warn(clippy::lint_groups_priority)]", Some(("-A", Level::Allow, "clippy::all")), 2),
        ("#![cfg_attr(any(unix, windows), allow(clippy::all))]", None, 0),
        ("#![cfg_attr(all(unix, windows), allow(clippy::all))]", None, 2),
        ("#![cfg_attr(debug_assertions, allow(clippy::all))]", None, 0),
        ("#![cfg_attr(not(debug_assertions), allow(clippy::all))]", None, 2),
        // Predicates that nagz can't know: it says nothing, and so does clippy where they hold.
        ("#![cfg_attr(panic = \"unwind\", allow(clippy::all))]", None, 0),
        ("#![cfg_attr(mycfg, allow(clippy::all))]", None, 0),
        ("#![cfg(mycfg)]\n#![allow(clippy::all)]", None, 0),
        ("#![cfg(not(mycfg))]\n#![warn(clippy::lint_groups_priority)]", Some(("-A", Level::Allow, "clippy::all")), 0),
        ("#![cfg_attr(test, allow(clippy::all))]", None, 2),
        ("#![cfg_attr(not(test), allow(clippy::all))]", None, 2),
        ("#![cfg_attr(test, allow(clippy::all))]\n#![cfg_attr(not(test), allow(clippy::all))]", None, 0),
        // One that sets another level hides nothing.
        ("#![cfg_attr(not(debug_assertions), deny(warnings))]", None, 2),
        // A root that its own `cfg` turns off has no attributes.
        ("#![cfg(all(unix, windows))]\n#![allow(clippy::all)]", None, 2),
        ("#![cfg_attr(any(unix, windows), cfg(all(unix, windows)))]\n#![allow(clippy::all)]", None, 2),
        ("#![cfg(test)]\n#![allow(clippy::all)]", None, 2),
        ("#![cfg(any(unix, windows))]\n#![allow(clippy::all)]", None, 0),
    ] {
        let lib = format!("{attr}\npub fn f() {{}}\n");
        let sets = "#![allow(clippy::all)]\nfn main() {\n    println!(\"cargo::rustc-check-cfg=cfg(mycfg)\");\n    println!(\"cargo::rustc-cfg=mycfg\");\n}\n";
        let files = [
            ("Cargo.toml", &manifest),
            ("clippy.toml", &String::new()),
            ("src/lib.rs", &lib),
            ("m/Cargo.toml", &member),
            ("m/src/lib.rs", &lib),
        ];
        let dir = Scratch::new("manifest-lint");
        let mut files: std::collections::BTreeMap<String, String> =
            files.into_iter().map(|(path, text)| (path.to_string(), text.clone())).collect();
        if attr.contains("mycfg") {
            files.extend(["build.rs", "m/build.rs"].map(|path| (path.to_string(), sets.to_string())));
        }
        dir.write(&files);
        let toolchain = std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("rust-toolchain.toml")).expect("rust-toolchain.toml");
        std::fs::write(dir.0.join("rust-toolchain.toml"), toolchain).expect("a file");
        let mut config = Config::with_every_preview();
        let mut flags = Vec::new();
        if let Some((flag, level, lint)) = flag {
            config.set_on_command_line(lint, level);
            flags.extend([flag, lint]);
        }
        let ours: BTreeSet<Found> = lint_tree(&dir.0, &config, &mut Cache::default(), 2)
            .findings
            .iter()
            .map(|(path, f)| place(path, (f.line, f.column), f.lint.name()))
            .filter(|(.., lint)| lint == name)
            .collect();
        let theirs = clippy(&dir.0, &["--all-targets"], &flags).unwrap_or_else(|e| panic!("{attr} {flags:?}: {e}"));
        let theirs: BTreeSet<Found> = theirs.into_iter().filter(|(.., lint)| lint == name).collect();
        assert_eq!((theirs.len(), &ours), (found, &theirs), "{attr} {flags:?}");
    }
}

/// Which names a `cfg` may have is said by the manifest, the workspace's and the build script: nagz and rustc find the same in
/// each such package.
#[test]
fn the_names_that_a_package_declares_are_those_of_rustc() {
    let names = ["a", "b", "feature = \"listed\"", "feature = \"kept\"", "feature = \"hidden\"", "feature = \"nope\"", "docsrs"];
    // A name and its opposite: rustc looks into the one that is on alone.
    let one = |name: &&str| {
        format!(
            "#[cfg({name})]\npub mod n {{\n    #[cfg(inside)]\n    fn f() {{}}\n}}\n#[cfg(not({name}))]\npub mod n {{\n    #[cfg(inside)]\n    fn f() {{}}\n}}\n"
        )
    };
    let lib = names.iter().enumerate().map(|(n, name)| one(name).replace("mod n", &format!("mod n{n}"))).collect::<String>();
    // Whether one with a value is on, nagz can't tell.
    let lib = format!("{lib}#[cfg(a = \"x\")]\npub fn g() {{}}\n");
    let own = "[lints.rust]\nunexpected_cfgs = { level = \"warn\", check-cfg = ['cfg(a, values(\"x\"))'] }\n";
    let shared = "[lints]\nworkspace = true\n[workspace.lints.rust]\nunexpected_cfgs = { level = \"deny\", check-cfg = ['cfg(b)', 'cfg(inside)'] }\n";
    let features = "[features]\nlisted = [\"dep:hidden\"]\n[dependencies]\nkept = { path = \"kept\", optional = true }\nhidden = { path = \"hidden\", optional = true }\n";
    let script = |lines: &[&str]| {
        let lines: String = lines.iter().map(|line| format!("    println!(\"{line}\");\n")).collect();
        ("build.rs", format!("fn main() {{\n{lines}}}\n"))
    };
    let mut seen = BTreeSet::new();
    for (more, others) in [
        ("", vec![]),
        (own, vec![]),
        (shared, vec![]),
        (features, vec![]),
        ("", vec![script(&["cargo::rustc-check-cfg=cfg(a, b)", "cargo::rustc-cfg=a"])]),
        ("", vec![script(&["cargo::rustc-cfg=a", "cargo:rustc-check-cfg=cfg(feature, values(\\\"nope\\\"))"])]),
        ("", vec![script(&["cargo::rerun-if-changed=build.rs"])]),
    ] {
        let mut files = vec![("Cargo.toml", format!("{MANIFEST_2021}{more}[workspace]\n")), ("src/lib.rs", lib.clone())];
        // Which of the names that it declares a script sets, nagz can't tell either.
        if others.iter().any(|(path, _)| *path == "build.rs") {
            files[1].1 = lib.replace("#[cfg(inside)]", "");
        }
        files.extend(others);
        for name in ["kept", "hidden"].into_iter().filter(|_| more == features) {
            let of = |path: &str| if name == "kept" { format!("kept/{path}") } else { format!("hidden/{path}") };
            files.push((of("Cargo.toml").leak(), format!("[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"2021\"\n")));
            files.push((of("src/lib.rs").leak(), String::new()));
        }
        let files = files.into_iter().map(|(path, text)| (path.to_string(), text)).collect();
        let (theirs, ours) = compare(&files).unwrap_or_else(|e| panic!("it doesn't compile:\n{e}\n{files:#?}"));
        let of = |found: BTreeSet<Found>| found.into_iter().filter(|f| f.2 == "unexpected_cfgs").collect::<BTreeSet<_>>();
        let theirs = of(theirs);
        assert_eq!(of(ours), theirs, "{files:#?}");
        seen.insert(theirs);
    }
    assert!(seen.len() > 5 && seen.iter().all(|found| !found.is_empty()), "{seen:#?}");
}

/// Where an attribute may be, each with a line of its own for it, `@`.
const PLACES: &[(&str, &str)] = &[
    ("module", "@\nmod m {}"),
    ("use", "@\nuse std::io;"),
    ("static", "@\nstatic A: u8 = 1;"),
    ("const", "@\nconst A: u8 = 1;"),
    ("function", "@\nfn f() {}"),
    ("foreign module", "@\nextern \"C\" {}"),
    ("type", "@\ntype T = u8;"),
    ("enum", "@\nenum E { A }"),
    ("variant", "enum E {\n@\nA }"),
    ("struct", "@\nstruct S;"),
    ("field", "struct S {\n@\na: u8 }"),
    ("union", "@\nunion U { a: u8 }"),
    ("trait", "@\ntrait T {}"),
    ("impl", "struct S;\n@\nimpl S {}"),
    ("trait impl", "struct S;\ntrait T {}\n@\nimpl T for S {}"),
    ("associated const", "struct S;\nimpl S {\n@\nconst A: u8 = 1; }"),
    ("method", "struct S;\nimpl S {\n@\nfn f() {} }"),
    ("required method", "trait T {\n@\nfn f(); }"),
    ("provided method", "trait T {\n@\nfn f() {} }"),
    ("method of a trait", "struct S;\ntrait T { fn f(); }\nimpl T for S {\n@\nfn f() {} }"),
    ("associated type", "trait T {\n@\ntype A; }"),
    ("foreign function", "extern \"C\" {\n@\nfn f(); }"),
    ("foreign static", "extern \"C\" {\n@\nstatic A: u8; }"),
    ("macro", "@\nmacro_rules! m { () => {} }"),
    ("call", "macro_rules! m { () => {} }\n@\nm! {}"),
    ("call in a body", "fn f() {\n@\nprintln!(); }"),
    ("let", "fn f() {\n@\nlet a = 1; }"),
    ("expression", "fn f() {\n@\ng(); }\nfn g() {}"),
    ("closure", "fn f() {\n@\n|| 1; }"),
    ("loop", "fn f() {\n@\nloop { break; } }"),
    ("while", "fn f() {\n@\nwhile g() {} }\nfn g() -> bool { true }"),
    ("for", "fn f() {\n@\nfor _ in 0..1 {} }"),
    ("break", "fn f() { loop {\n@\nbreak; } }"),
    ("arm", "fn f() { match 1 {\n@\n_ => {} } }"),
    ("type parameter", "struct S<\n@\nT>(T);"),
    ("lifetime parameter", "struct S<\n@\n'a>(&'a u8);"),
    ("const parameter", "struct S<\n@\nconst N: usize>;"),
    ("field of a value", "struct S { a: u8 }\nfn f() { let s = S {\n@\na: 1 }; }"),
    ("field of a pattern", "struct S { a: u8 }\nfn f(S {\n@\na }: S) {}"),
];

/// What `unused_attributes` knows of where an attribute may be (`rule` in `src/syntax/unused_attributes.rs`) is what rustc knows: each of
/// them in each place that compiles.
#[test]
fn an_attribute_is_unused_where_rustc_says_so() {
    let everywhere = [
        "automatically_derived",
        "cold",
        "crate_name = \"a\"",
        "crate_type = \"lib\"",
        "feature()",
        "ignore",
        "link(name = \"a\")",
        "link_name = \"a\"",
        "link_section = \"__DATA,a\"",
        "macro_escape",
        "macro_export",
        "macro_use",
        "must_use",
        "no_builtins",
        "no_implicit_prelude",
        "no_main",
        "no_mangle",
        "no_std",
        "path = \"a.rs\"",
        "recursion_limit = \"128\"",
        "should_panic",
        "type_length_limit = \"128\"",
        "windows_subsystem = \"console\"",
        "allow()",
        "allow(non_ascii_idents)",
        "cfg_attr(all(),)",
    ];
    // Elsewhere these are an error, or of use.
    let calls: &[&str] = &["call", "call in a body"];
    let some: &[(&str, &[&str])] = &[
        ("deprecated", &["arm", "associated const", "call", "call in a body", "closure", "expression", "field", "function", "let"]),
        ("export_name = \"a\"", &["arm", "call", "call in a body", "field", "macro"]),
        (
            "inline",
            &["arm", "associated const", "call", "call in a body", "closure", "field", "foreign function", "function", "required method"],
        ),
        ("link_ordinal(1)", calls),
        ("no_link", &["arm", "field", "macro"]),
        ("non_exhaustive", &["arm", "call", "call in a body", "enum", "field", "macro", "struct", "variant"]),
        ("proc_macro", calls),
        ("proc_macro_attribute", calls),
        ("proc_macro_derive(A)", calls),
        ("repr(C, align(8))", &["call", "call in a body", "enum", "union"]),
        ("track_caller", &["arm", "call", "call in a body", "field", "function", "macro", "method", "required method"]),
        ("unsafe(naked)", calls),
        ("used", &["call", "call in a body", "static"]),
    ];
    let is_an_error = |attr: &str, place: &str| attr == "no_mangle" && matches!(place, "closure" | "const");
    let all = everywhere.iter().flat_map(|attr| PLACES.iter().map(move |(place, _)| (*attr, *place)));
    let cells = all.chain(some.iter().flat_map(|(attr, places)| places.iter().map(move |place| (*attr, *place))));
    let mut lib = String::from("#![allow(dead_code, unused, clippy::all)]\n#![warn(unused_attributes)]\n");
    let mut of_line = std::collections::BTreeMap::new();
    for (n, (attr, place)) in cells.filter(|(attr, place)| !is_an_error(attr, place)).enumerate() {
        let (_, text) = PLACES.iter().find(|(name, _)| *name == place).expect("a place");
        lib += &format!("mod c{n} {{\n");
        let before = text.split('@').next().unwrap_or("");
        let line = u32::try_from(lib.lines().count() + before.lines().count() + 1).expect("a line");
        of_line.insert(line, format!("#[{attr}] on a {place}"));
        lib += &format!("{}\n}}\n", text.replace('@', &format!("#[{attr}]")));
    }
    let files = [("Cargo.toml", format!("{MANIFEST_2021}[workspace]\n")), ("src/lib.rs", lib)];
    let files = files.into_iter().map(|(path, text)| (path.to_string(), text)).collect();
    let (theirs, ours) = compare(&files).unwrap_or_else(|e| panic!("it doesn't compile:\n{e}"));
    let of = |found: BTreeSet<Found>| {
        let lines = found.into_iter().filter(|f| f.2 == "unused_attributes").map(|f| f.1);
        lines.map(|line| of_line.get(&line).cloned().unwrap_or_else(|| format!("line {line}"))).collect::<BTreeSet<_>>()
    };
    let (theirs, ours) = (of(theirs), of(ours));
    let missed: Vec<_> = theirs.difference(&ours).collect();
    let extra: Vec<_> = ours.difference(&theirs).collect();
    assert!(missed.is_empty() && extra.is_empty(), "rustc alone: {missed:#?}\nnagz alone: {extra:#?}");
    assert!(theirs.len() > 800 && theirs.len() < of_line.len(), "{} of {}", theirs.len(), of_line.len());
}
