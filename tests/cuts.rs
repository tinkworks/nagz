//! A file that stops in the middle, as one that is being written or was cut off does: every lint runs on it, and none
//! panics. The fixtures are cut wherever a token may end, the cases here at every character.

use nagz::{Cache, Config, Level, Lint, Memory, items_at, lint_files, lint_source, summarize};
use std::panic::catch_unwind;
use std::path::{Path, PathBuf};

/// What the fixtures don't have: a pattern's macro as the last thing in a file, and what isn't ASCII beside a cut.
const MORE: &[&str] = &[
    "fn f() { for i in 0..3 { let _ = matches!(a[i], Some(b @ _) if ((c)), ); } }\n",
    "fn f() { assert!(matches!(a, \"\\033\"), \"{a:b$}\", c = 01); vec![matches!(a, _), dbg!(a =- 1)]; }\n",
    "/** é\n * # Safety\n *é */\npub unsafe fn f() {}\n//!é\n/*! é */ mod r#é; macro_rules! r#vec { () => {} }\n",
];

/// The fixtures, each in pieces that end where an item does: a cut costs a parse of its piece alone. The files are read
/// in the order of their paths, so every shard, in its own process, numbers the pieces the same way.
fn pieces() -> Vec<String> {
    let mut dirs = vec![Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures")];
    let mut files = Vec::new();
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir).expect("the fixtures") {
            let path = entry.expect("an entry").path();
            if path.is_dir() {
                dirs.push(path);
            } else if path.to_string_lossy().ends_with(".rs.txt") {
                files.push(path);
            }
        }
    }
    files.sort();
    let mut out: Vec<String> = MORE.iter().map(ToString::to_string).collect();
    for path in files {
        let text = std::fs::read_to_string(path).expect("a fixture");
        let items = text.split_inclusive("\n}\n").flat_map(|item| item.split_inclusive("\n\n"));
        out.extend(items.map(String::from));
    }
    out
}

/// How many tests the pieces are dealt to. nextest runs them side by side, one thread each, so a test's time grows with
/// the fixtures and the lints by a sixteenth of what one test for all of them took.
const SHARDS: usize = 16;

/// The pieces a shard cuts, by their place among all of them. A piece costs about the square of its length (a cut at each
/// token, each linted whole), so the costliest is dealt first, each to the shard that has the least so far: the shards
/// then take about as long, where dealing in turn left one at four times another.
fn dealt(pieces: &[String], shard: usize) -> Vec<usize> {
    let mut order: Vec<usize> = (0..pieces.len()).collect();
    order.sort_by_key(|&at| (std::cmp::Reverse(pieces[at].len().pow(2)), at));
    let mut load = [0; SHARDS];
    let mut mine = Vec::new();
    for at in order {
        let least = (0..SHARDS).min_by_key(|&s| (load[s], s)).expect("a shard");
        load[least] += pieces[at].len().pow(2);
        if least == shard {
            mine.push(at);
        }
    }
    mine
}

/// Every cut of every piece the shard is dealt, with every lint.
fn cut_shard(shard: usize) {
    let mut config = Config::default();
    for &lint in Lint::ALL {
        config.set(lint, Level::Warn);
    }
    // One lint is off without it.
    config.apply_clippy_toml("excessive-nesting-threshold = 1\nlint-commented-code = true\n").expect("valid");
    let pieces = pieces();
    assert!(pieces.len() > 300, "{} pieces", pieces.len());
    for at in dealt(&pieces, shard) {
        cut_everywhere(&pieces[at], &config);
    }
}

/// One test per shard, and the list of the shards there are tests for.
macro_rules! shards {
    ($($name:ident = $shard:literal,)*) => {
        /// The shards a test cuts.
        const TESTED: &[usize] = &[$($shard),*];
        mod no_file_that_is_cut_off_makes_a_lint_panic {
            $(#[test]
            fn $name() {
                super::cut_shard($shard);
            })*
        }
    };
}

shards! {
    shard_00 = 0,
    shard_01 = 1,
    shard_02 = 2,
    shard_03 = 3,
    shard_04 = 4,
    shard_05 = 5,
    shard_06 = 6,
    shard_07 = 7,
    shard_08 = 8,
    shard_09 = 9,
    shard_10 = 10,
    shard_11 = 11,
    shard_12 = 12,
    shard_13 = 13,
    shard_14 = 14,
    shard_15 = 15,
}

/// A piece no shard cuts would pass unseen: the shards with a test are dealt every piece exactly once, and none is
/// dealt nothing.
#[test]
fn the_shards_cut_every_piece_once() {
    let pieces = pieces();
    let mut times = vec![0; pieces.len()];
    for &shard in TESTED {
        let mine = dealt(&pieces, shard);
        assert!(!mine.is_empty(), "shard {shard} cuts nothing");
        for at in mine {
            times[at] += 1;
        }
    }
    let wrong: Vec<(usize, i32)> = times.into_iter().enumerate().filter(|&(_, n)| n != 1).collect();
    assert!(wrong.is_empty(), "pieces not cut exactly once (piece, times): {wrong:?}");
}

/// Where a token may end in `text`: before every character that isn't a letter, a digit or `_` and before every one that
/// follows such a character. A cut inside a word is a shorter word, which a cut between tokens has already.
fn token_ends(text: &str) -> impl Iterator<Item = usize> + '_ {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let mut before = None;
    text.char_indices().filter_map(move |(at, c)| {
        let end = !(word(c) && before.is_some_and(word));
        before = Some(c);
        end.then_some(at)
    })
}

/// Every cut of `text`: at each character of the hand-written cases, and where a token may end in the fixtures.
fn cut_everywhere(text: &str, config: &Config) {
    let ends: Vec<usize> = if MORE.contains(&text) { text.char_indices().map(|(at, _)| at).collect() } else { token_ends(text).collect() };
    for end in ends {
        let cut = &text[..end];
        let run = catch_unwind(|| {
            let _ = summarize(cut);
            let found = lint_source(cut, config);
            let _ = items_at(cut, &found.iter().map(|f| (f.line, f.column)).collect::<Vec<_>>());
        });
        assert!(run.is_ok(), "cut after {cut:?}");
    }
}

/// The lints for an older edition, on their fixtures: the package's manifest says which edition it is.
#[test]
fn no_file_of_an_older_edition_that_is_cut_off_makes_a_lint_panic() {
    let manifest = "[package]\nname = \"a\"\nedition = \"2021\"\n[lints.clippy]\nall = \"warn\"\n";
    let mut cuts = 0;
    for entry in std::fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/seeded/edition-2021")).expect("the fixtures") {
        let text = std::fs::read_to_string(entry.expect("an entry").path()).expect("a fixture");
        for item in text.split_inclusive("\n}\n") {
            for (end, _) in item.char_indices() {
                let files = [("Cargo.toml", manifest), ("src/lib.rs", &item[..end])];
                let files = Memory::new(files.map(|(p, t)| (PathBuf::from(p), t.as_bytes().to_vec())));
                let report = lint_files(&files, &Config::default(), &mut Cache::default(), 1);
                assert_eq!((report.files, report.unchecked()), (1, vec![]), "cut after {:?}", &item[..end]);
                cuts += 1;
            }
        }
    }
    assert!(cuts > 500, "{cuts} cuts");
}
