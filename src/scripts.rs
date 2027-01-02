//! `disallowed_script_idents` of clippy's `restriction` group: a name with a letter of a script that `allowed-scripts` hasn't.
//!
//! Ported from clippy's `disallowed_script_idents.rs` (rust-clippy at `rust-1.101.0`), an early pass that asks rustc for every name that it has read in
//! the crate. So a name is found once in a crate, where it is first read: a file is read whole before those that its `mod`s load. What is under a `cfg`
//! that is off is read too, and so is what a macro is given or defines. It looks at the level of the crate's root alone.

use crate::gated::{builds_of, levels_in};
use crate::krate::Crate;
use crate::nesting;
use crate::outline::Attrs;
use crate::source::LineIndex;
use crate::syntax::bare;
use crate::texts::Texts;
use crate::{Config, Finding, Lint};
use ra_ap_parser::LexedStr;
use ra_ap_syntax::{SyntaxKind, TextSize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use unicode_normalization::UnicodeNormalization as _;
use unicode_script::{Script, UnicodeScript as _};

const LINT: Lint = Lint::DisallowedScriptIdents;

/// What this gets wrong, for [`Lint::gap`].
pub(crate) const GAP: &str = "a name in a file that an `include!` or a macro's `mod` loads, and one that only such a file has before the place that is reported; where two files have the name and an attribute \
     macro on the `mod` of the first has rustc load it after the other, that one is clippy's";

/// Every finding in a crate, with its file.
pub(crate) fn check(krate: &Crate<'_>, config: &Config, texts: &Texts<'_>, out: &mut Vec<(PathBuf, Finding)>) {
    let Some(root) = krate.modules.first().filter(|_| config.on.has(LINT)) else { return };
    let none = Attrs::default();
    if levels_in(krate, config, LINT, root, &none, &|_| true).is_empty() {
        return;
    }
    let allowed: Vec<Script> = config.items.allowed_scripts.iter().filter_map(|name| Script::from_full_name(name)).collect();
    // A module is before those in it, as rustc reads them.
    let mut files: Vec<(usize, &Path)> = krate.loads.iter().map(|load| (load.module, load.file.as_path())).collect();
    files.push((0, root.file));
    files.sort_unstable();
    // Where each name is first read, in the build without `cfg(test)` and in the one with it, which may have other files.
    let mut known: [HashSet<String>; 2] = Default::default();
    let mut read: HashMap<&Path, Vec<Odd>> = HashMap::new();
    for (module, file) in files {
        let odd = read.entry(file).or_insert_with(|| texts.read(file).map_or_default(|text| names(&text, &allowed, config.edition)));
        if odd.is_empty() {
            continue;
        }
        let builds = builds_of(krate, config, &krate.modules[module], &none);
        let mut first: BTreeMap<usize, Vec<bool>> = BTreeMap::new();
        for (i, one) in odd.iter().enumerate() {
            for &test in &builds {
                if known[usize::from(test)].insert(one.name.clone()) {
                    first.entry(i).or_default().push(test);
                }
            }
        }
        for (i, builds) in first {
            let Odd { name, line, column, script } = &odd[i];
            let message = format!("identifier `{name}` has a Unicode script that is not allowed by configuration: {script}");
            for level in levels_in(krate, config, LINT, root, &none, &|test| builds.contains(&test)) {
                crate::work::found(LINT);
                let finding = Finding { lint: LINT, level, line: *line, column: *column, message: message.clone(), suggestion: None };
                out.push((file.to_path_buf(), finding));
            }
        }
    }
}

/// A name with a letter of another script.
struct Odd {
    name: String,
    line: u32,
    column: u32,
    script: &'static str,
}

/// Those of `text`, each at its first place.
fn names(text: &str, allowed: &[Script], year: u16) -> Vec<Odd> {
    // Most files have none, and the bytes say so.
    if text.is_ascii() {
        return Vec::new();
    }
    let lexed = LexedStr::new(nesting::edition(year), text);
    let lines = LineIndex::new(text);
    let (mut out, mut known) = (Vec::new(), HashSet::new());
    for i in (0..lexed.len()).filter(|&i| lexed.kind(i) == SyntaxKind::IDENT && !lexed.text(i).is_ascii()) {
        crate::work::step(1);
        let name: String = bare(lexed.text(i)).nfc().collect();
        let Some(script) = odd_script(&name, allowed) else { continue };
        if !known.insert(name.clone()) {
            continue;
        }
        let Ok(at) = u32::try_from(lexed.text_start(i)) else { break };
        let (line, column) = lines.position(text, TextSize::new(at));
        out.push(Odd { name, line, column, script });
    }
    out
}

/// The first script of a letter of `name` that isn't `allowed`.
fn odd_script(name: &str, allowed: &[Script]) -> Option<&'static str> {
    let letters = name.chars().filter(|c| !c.is_ascii());
    letters.flat_map(|c| c.script_extension().iter()).find(|script| !allowed.contains(script)).map(Script::full_name)
}

#[cfg(test)]
mod tests {
    use crate::Lint;
    use crate::crate_lints::tests::found_here;

    // The answers in these tests are clippy 1.101.0's (2027-01-02).

    fn found(files: &[(&str, &str)]) -> Vec<String> {
        found_here(files, Lint::DisallowedScriptIdents)
    }

    const NONE: [&str; 0] = [];

    const ON: &str = "#![warn(clippy::disallowed_script_idents)]\n";

    #[test]
    fn a_name_is_found_where_the_crate_reads_it_first() {
        // The root is read whole, then each module with those in it.
        let root = format!("{ON}mod a;\nmod b;\nfn раз() {{}}\n");
        let files = [
            ("src/lib.rs", root.as_str()),
            ("src/a.rs", "mod c;\nfn раз() {}\nfn два() {}\n"),
            ("src/a/c.rs", "fn два() {}\nfn три() {}\n"),
            ("src/b.rs", "fn три() {}\n\nfn пять() {}\n"),
        ];
        assert_eq!(found(&files), ["src/a/c.rs:2", "src/a.rs:3", "src/b.rs:3", "src/lib.rs:4"]);
    }

    #[test]
    fn a_build_without_the_first_file_has_it_in_the_next() {
        let root = format!("{ON}#[cfg(test)]\nmod a;\nmod b;\n#[cfg(any())]\nmod c;\n");
        let files =
            [("src/lib.rs", root.as_str()), ("src/a.rs", "fn раз() {}\n"), ("src/b.rs", "\nfn раз() {}\n"), ("src/c.rs", "fn два() {}\n")];
        assert_eq!(found(&files), ["src/a.rs:1", "src/b.rs:2"]);
    }

    #[test]
    fn only_the_root_of_the_crate_turns_it_on_or_off() {
        let files = [("src/lib.rs", "mod a;\n"), ("src/a.rs", "#![warn(clippy::disallowed_script_idents)]\nfn раз() {}\n")];
        assert_eq!(found(&files), NONE);
        let root = format!("{ON}mod a;\n");
        let files = [("src/lib.rs", root.as_str()), ("src/a.rs", "#![allow(clippy::disallowed_script_idents)]\nfn раз() {}\n")];
        assert_eq!(found(&files), ["src/a.rs:2"]);
    }

    #[test]
    fn the_scripts_that_clippy_toml_allows_are_read() {
        let of = |toml: &str| found(&[("src/lib.rs", &format!("{ON}fn раз() {{}}\nfn αβ() {{}}\nfn é() {{}}\n")), ("clippy.toml", toml)]);
        assert_eq!(of(""), ["src/lib.rs:2", "src/lib.rs:3"]);
        assert_eq!(of("allowed-scripts = [\"Greek\", \"Nonsense\", \"..\"]"), ["src/lib.rs:2", "src/lib.rs:4"]);
        assert_eq!(of("allowed-scripts = [\"Cyrillic\", \"Greek\", \"Latin\"]"), NONE);
    }
}
