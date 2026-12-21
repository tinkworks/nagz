//! A file that stops in the middle, as one that is being written or was cut off does: every lint runs on it, and none
//! panics. The fixtures are cut wherever a token may end, the cases here at every character. A pull request cuts within a
//! fixed budget, so the test takes as long however the fixtures grow; `NAGZ_PROPS=weekly` cuts at every place, weekly in
//! `scoreboard.yml`.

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

/// What a pull request may lint, in bytes: the sum of the lengths of its cuts. A cut costs about its length (each lints
/// it whole). On 2026-12-21 the fixtures (598 KB, 2,810 pieces) had 159 million bytes of cuts, 548 s of an M-series Mac's
/// cores in the `ci` build (`NAGZ_PROPS=weekly cargo test --profile ci --test cuts`); within this budget, a quarter of
/// that, the shards took 157 s in all (`cargo nextest run --cargo-profile ci --profile ci -E 'binary(cuts)'`), where main's
/// fixtures before batch 1 of #61 took 203 s.
const BUDGET: u64 = 40_000_000;

/// The fewest cuts of a long piece that the budget may leave: below it the fixtures have outgrown the budget, and the
/// test says so rather than cut them ever more thinly.
const FLOOR: usize = 100;

/// Whether to cut at every place, as the weekly run does.
fn weekly() -> bool {
    std::env::var("NAGZ_PROPS").is_ok_and(|v| v == "weekly")
}

/// Where each piece is cut. Every piece is cut at every place but the longest, which are each cut at the same number of
/// places, as many as the budget allows: one in each of that many equal runs of their places, picked by a hash of the
/// piece and the run. The hash is fixed, so a failure is the same on every run, and a cut never falls on the same token
/// of each line of a fixture that repeats a line, as one every so many places would.
fn plan(pieces: &[String]) -> Vec<Vec<usize>> {
    let ends: Vec<Vec<usize>> = pieces.iter().map(|p| places(p)).collect();
    let longest = ends.iter().map(Vec::len).max().unwrap_or(0);
    // The places of each piece with at most `most` cuts a piece, and what they cost.
    let with = |most: usize| -> Vec<Vec<usize>> {
        ends.iter()
            .enumerate()
            .map(|(piece, e)| if MORE.contains(&pieces[piece].as_str()) { e.clone() } else { pick(piece, e, most) })
            .collect()
    };
    let cost = |plan: &[Vec<usize>]| plan.iter().flatten().map(|&at| at as u64).sum::<u64>();
    let all = with(longest);
    if weekly() || cost(&all) <= BUDGET {
        return all;
    }
    // The most cuts a piece that are within the budget: `fits` always is, `over` never.
    let (mut fits, mut over) = (with(0), longest);
    let mut low = 0;
    while over - low > 1 {
        let mid = low + (over - low) / 2;
        let plan = with(mid);
        if cost(&plan) <= BUDGET {
            (fits, low) = (plan, mid);
        } else {
            over = mid;
        }
    }
    fits
}

/// At most `most` of the places `ends` of the piece numbered `piece`: all of them, or one in each of `most` equal runs.
fn pick(piece: usize, ends: &[usize], most: usize) -> Vec<usize> {
    if ends.len() <= most {
        return ends.to_vec();
    }
    (0..most)
        .map(|run| {
            let (from, to) = (run * ends.len() / most, (run + 1) * ends.len() / most);
            let hash = mix(((piece as u64) << 32) | run as u64);
            ends[from + usize::try_from(hash % (to - from) as u64).expect("below a usize")]
        })
        .collect()
}

/// splitmix64's step: a hash of `x` whose bits all depend on every bit of it.
fn mix(x: u64) -> u64 {
    let mut z = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Where `text` may be cut: at each character of the hand-written cases, and where a token may end in the fixtures.
fn places(text: &str) -> Vec<usize> {
    if MORE.contains(&text) { text.char_indices().map(|(at, _)| at).collect() } else { token_ends(text).collect() }
}

/// How many tests the pieces are dealt to. nextest runs them side by side, one thread each, so a test takes a sixteenth
/// of what one test for all of them took.
const SHARDS: usize = 16;

/// The pieces a shard cuts, by their place among all of them. A piece costs the sum of the lengths of its cuts (each
/// linted whole), so the costliest is dealt first, each to the shard that has the least so far: the shards then take
/// about as long, where dealing in turn left one at four times another.
fn dealt(plan: &[Vec<usize>], shard: usize) -> Vec<usize> {
    let cost = |at: usize| plan[at].iter().sum::<usize>();
    let mut order: Vec<usize> = (0..plan.len()).collect();
    order.sort_by_key(|&at| (std::cmp::Reverse(cost(at)), at));
    let mut load = [0; SHARDS];
    let mut mine = Vec::new();
    for at in order {
        let least = (0..SHARDS).min_by_key(|&s| (load[s], s)).expect("a shard");
        load[least] += cost(at);
        if least == shard {
            mine.push(at);
        }
    }
    mine
}

/// The cuts of the plan of every piece the shard is dealt, with every lint.
fn cut_shard(shard: usize) {
    let mut config = Config::default();
    for &lint in Lint::ALL {
        config.set(lint, Level::Warn);
    }
    // One lint is off without it.
    config.apply_clippy_toml("excessive-nesting-threshold = 1\nlint-commented-code = true\n").expect("valid");
    let pieces = pieces();
    assert!(pieces.len() > 300, "{} pieces", pieces.len());
    let plan = plan(&pieces);
    for at in dealt(&plan, shard) {
        cut_at(&pieces[at], &plan[at], &config);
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
    let plan = plan(&pieces());
    let mut times = vec![0; plan.len()];
    for &shard in TESTED {
        let mine = dealt(&plan, shard);
        assert!(!mine.is_empty(), "shard {shard} cuts nothing");
        for at in mine {
            times[at] += 1;
        }
    }
    let wrong: Vec<(usize, i32)> = times.into_iter().enumerate().filter(|&(_, n)| n != 1).collect();
    assert!(wrong.is_empty(), "pieces not cut exactly once (piece, times): {wrong:?}");
}

/// A pull request's cuts cost what the budget allows, every piece is cut, and the place of each cut is a place where its
/// piece may be cut; the pieces cut at fewer than all of their places are cut at as many as the floor at least.
#[test]
fn the_cuts_are_within_the_budget() {
    let pieces = pieces();
    let plan = plan(&pieces);
    let cost: usize = plan.iter().flatten().sum();
    assert!(weekly() || cost as u64 <= BUDGET, "{cost} bytes of cuts, over the budget of {BUDGET}");
    for (piece, cuts) in pieces.iter().zip(&plan) {
        let all = places(piece);
        assert!(cuts.iter().all(|at| all.contains(at)), "a cut where {piece:?} can't be cut");
        assert!(
            cuts.len() == all.len() || cuts.len() >= FLOOR,
            "{} of the {} places of a piece are cut, under the floor of {FLOOR}: the fixtures have outgrown the budget, \
             so raise it with the shards (or make long pieces shorter): {piece:?}",
            cuts.len(),
            all.len()
        );
        assert!(!cuts.is_empty() || all.is_empty(), "{piece:?} is never cut");
    }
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

/// The cuts of `text` at `ends`.
fn cut_at(text: &str, ends: &[usize], config: &Config) {
    for &end in ends {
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
