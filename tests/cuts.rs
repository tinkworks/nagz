//! A file that stops in the middle, as one that is being written or was cut off does: every lint runs on it, and none
//! panics.

use nagz::{Config, Level, Lint, items_at, lint_source, summarize};
use std::panic::catch_unwind;
use std::path::Path;

/// What the fixtures don't have: a pattern's macro as the last thing in a file, and what isn't ASCII beside a cut.
const MORE: &[&str] = &[
    "fn f() { for i in 0..3 { let _ = matches!(a[i], Some(b @ _) if ((c)), ); } }\n",
    "fn f() { assert!(matches!(a, \"\\033\"), \"{a:b$}\", c = 01); vec![matches!(a, _), dbg!(a =- 1)]; }\n",
    "/** é\n * # Safety\n *é */\npub unsafe fn f() {}\n//!é\n/*! é */ mod r#é; macro_rules! r#vec { () => {} }\n",
];

/// The fixtures, each in pieces that end where an item does: a cut costs a parse of its piece alone.
fn pieces() -> Vec<String> {
    let mut dirs = vec![Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures")];
    let mut out: Vec<String> = MORE.iter().map(ToString::to_string).collect();
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir).expect("the fixtures") {
            let path = entry.expect("an entry").path();
            if path.is_dir() {
                dirs.push(path);
            } else if path.to_string_lossy().ends_with(".rs.txt") {
                let text = std::fs::read_to_string(path).expect("a fixture");
                let items = text.split_inclusive("\n}\n").flat_map(|item| item.split_inclusive("\n\n"));
                out.extend(items.map(String::from));
            }
        }
    }
    out
}

#[test]
fn no_file_that_is_cut_off_makes_a_lint_panic() {
    let mut config = Config::default();
    for &lint in Lint::ALL {
        config.set(lint, Level::Warn);
    }
    let pieces = pieces();
    assert!(pieces.len() > 300, "{} pieces", pieces.len());
    let threads = std::thread::available_parallelism().map_or(1, usize::from).min(4);
    std::thread::scope(|scope| {
        for first in 0..threads {
            let (pieces, config) = (&pieces, &config);
            scope.spawn(move || pieces.iter().skip(first).step_by(threads).for_each(|text| cut_everywhere(text, config)));
        }
    });
}

fn cut_everywhere(text: &str, config: &Config) {
    for (end, _) in text.char_indices() {
        let cut = &text[..end];
        let run = catch_unwind(|| {
            let _ = summarize(cut);
            let found = lint_source(cut, config);
            let _ = items_at(cut, &found.iter().map(|f| (f.line, f.column)).collect::<Vec<_>>());
        });
        assert!(run.is_ok(), "cut after {cut:?}");
    }
}
