//! What a run allocates goes by the size of what it reads: what modules and `use`s have in common is kept once. The allocations are
//! counted, which a busy machine doesn't change.

use crate::{Cache, Config, Lint, Memory, Report, lint_files};
use allocation_counter::measure;
use std::path::{Path, PathBuf};

/// The bytes that a run over a crate with `lib` and `others` takes, at once and in all, and what it says.
fn run(lib: &str, others: &[(String, String)]) -> ([u64; 2], Report) {
    let manifest = ("Cargo.toml".to_string(), "[package]\nname = \"a\"\nedition = \"2024\"\n".to_string());
    let all = [manifest, ("src/lib.rs".to_string(), lib.to_string())];
    let files = Memory::new(all.iter().chain(others).map(|(path, text)| (PathBuf::from(path), text.as_bytes().to_vec())));
    let (config, mut cache, mut report) = (Config::with_every_preview(), Cache::default(), None);
    let took = measure(|| report = Some(lint_files(&files, &config, &mut cache, 1)));
    ([took.bytes_max, took.bytes_total], report.expect("it ran"))
}

fn is_cut(report: &Report) -> bool {
    report.unchecked().iter().any(|(_, why)| why.contains("not in every way"))
}

/// `n` of what `one` makes of a number.
fn many(n: usize, one: impl Fn(usize) -> String) -> String {
    (0..n).map(one).collect()
}

/// What a run takes goes by `n`.
fn assert_linear(text: impl Fn(usize) -> String, n: usize) {
    // What a process reads once isn't of the file.
    run(&text(2), &[]);
    let (one, two) = (run(&text(n), &[]).0, run(&text(2 * n), &[]).0);
    for (one, two) in one.into_iter().zip(two) {
        assert!(two < one * 3, "{one} bytes, then {two}");
    }
}

#[test]
fn attributes_are_shared() {
    assert_linear(
        |n| format!("#[allow({}clippy::todo)]\nmod a {{\n{}}}\n", "unused, ".repeat(n), many(n, |i| format!("mod b{i};\n"))),
        1_000,
    );
    assert_linear(|n| format!("#[cfg(any({}unix))]\nmod a {{\n{}}}\n", "miri, ".repeat(n), many(n, |i| format!("mod b{i} {{}}\n"))), 1_000);
}

#[test]
fn a_prefix_is_shared() {
    for head in ["use", "pub use", "use self::"] {
        let text = |n: usize| {
            let (path, names) = ("name::".repeat(n / 4), many(n, |i| format!("a{i}, ")));
            format!("unsafe fn f() {{}}\nmod name {{}}\n{head} {path}{{{names}}};\n")
        };
        assert_linear(text, 1_000);
    }
}

fn in_one_of_two(n: usize, within: &str) -> String {
    format!("{}{within}{}", many(n, |i| format!("#[cfg_attr(unix, path = \"x{i}\")]\nmod a{i} {{\n")), "}\n".repeat(n))
}

#[test]
fn the_paths_of_inline_modules_are_followed_up_to_a_limit() {
    run(&in_one_of_two(1, "mod b;\n"), &[]);
    let took = |n: usize| run(&in_one_of_two(n, "mod b;\n"), &[]);
    let ((_, whole), (few, cut), (many, _)) = (took(8), took(16), took(32));
    assert!(!is_cut(&whole) && is_cut(&cut), "{:?} {:?}", whole.unchecked(), cut.unchecked());
    assert!(many[0] < few[0] * 4 && many[1] < few[1] * 4, "{few:?} {many:?}");
    // One that loads no file is the same by each of its paths.
    assert!(!is_cut(&run(&in_one_of_two(16, "fn f() {}\n"), &[]).1));
}

/// Past the limit the run says so.
#[test]
fn the_ways_to_a_file_are_followed_up_to_a_limit() {
    let twice = |i: usize| format!("#[path = \"m{i}.rs\"]\nmod a;\n#[path = \"m{i}.rs\"]\nmod b;\n");
    let of = |depth: usize| {
        let mut files: Vec<(String, String)> = (0..depth).map(|i| (format!("src/m{i}.rs"), twice(i + 1))).collect();
        files
            .push((format!("src/m{depth}.rs"), many(50, |i| format!("#[cfg_attr(feature = \"f{i}\", path = \"lib.rs\")]\n")) + "mod x;\n"));
        run(&twice(0), &files)
    };
    of(1);
    let ((few, whole), (many, cut)) = (of(6), of(16));
    assert!(!is_cut(&whole) && is_cut(&cut), "{:?} {:?}", whole.unchecked(), cut.unchecked());
    assert!(many[0] < few[0] * 16 && many[1] < few[1] * 32, "{few:?} {many:?}");
}

/// A crate whose library loads `src/m.rs` in `n` ways, then has `after`.
fn loading(n: usize, m: String, after: &str) -> Report {
    let lib = many(n, |i| format!("#[path = \"m.rs\"]\nmod a{i};\n")) + after;
    let of_other = "#![deny(clippy::missing_safety_doc)]\npub unsafe fn g() {}\n".to_string();
    run(&lib, &[("src/m.rs".to_string(), m), ("src/other.rs".to_string(), of_other)]).1
}

/// The files with a finding of `missing_safety_doc`.
fn lacking_docs(report: &Report) -> Vec<&Path> {
    let has_one = report.findings.iter().filter(|(_, finding)| finding.lint == Lint::MissingSafetyDoc);
    has_one.map(|(path, _)| Path::new(path)).collect()
}

#[test]
fn every_file_is_read() {
    for n in [3, 250] {
        let report = loading(n, many(1_100, |i| format!("fn f{i}() {{}}\n")), "pub mod other;\n");
        assert_eq!((lacking_docs(&report), is_cut(&report)), (vec![Path::new("src/other.rs")], n == 250));
    }
}

#[test]
fn a_limit_is_said() {
    let report = loading(300, "/// A.\npub unsafe fn f() {}\n".to_string(), "#[path = \"m.rs\"]\npub mod last;\n");
    assert!(is_cut(&report), "{:?}", report.unchecked());
}

#[test]
fn a_cut_summary_is_not_kept() {
    let (whole, cut) = (crate::summarize(&in_one_of_two(2, "mod b;\n")), crate::summarize(&in_one_of_two(16, "mod b;\n")));
    assert!(!whole.cut && cut.cut);
    let mut cache = Cache::default();
    cache.insert_summary("whole".to_string(), whole.clone());
    cache.insert_summary("cut".to_string(), cut);
    assert_eq!((cache.summary("whole"), cache.summary("cut")), (Some(&whole), None));
}
