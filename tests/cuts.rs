//! A file that stops in the middle, as one that is being written or was cut off does: every lint runs on it, and none
//! panics. The fixtures are cut wherever a token may end, the cases here at every character. A pull request cuts each way
//! a cut of the fixtures can end (its last 2, 3 and 4 tokens) once, at its shortest, and the rest within a fixed budget,
//! so the test takes as long however the fixtures grow; `NAGZ_PROPS=weekly` cuts at every place, weekly in
//! `scoreboard.yml`.

use nagz::{Cache, Config, Level, Lint, Memory, items_at, lint_files, lint_source, summarize};
use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};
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
/// it whole). On 2026-12-21 the fixtures (598 KB, 2,813 pieces) had 159 million bytes of cuts, 548 s of an M-series Mac's
/// cores in the `ci` build (`NAGZ_PROPS=weekly cargo test --profile ci --test cuts`). Within this budget, an eighth of
/// that, 3.4 million of which cut every ending at its shortest (`endings`), the shards took 84 s in all (`cargo nextest
/// run --cargo-profile ci --profile ci -E 'binary(cuts)'`), where main's fixtures before batch 1 of #61, cut at every
/// place, took 203 s. Batch 12 of #61 left the thinnest piece 46 cuts at 20 million, under the floor, so the budget
/// grew by 7.5% to keep it at 51; batch 22 left it 49, and the budget grew by 5% (2026-12-23). The
/// fixtures of the lints on panics (#103) left it 49 too, so it grew by 5% again,
/// and so did the 12 fixtures of the lints on `impl`s and signatures (#43): 4.6% more.
/// The four on the value of a constant (#111), whose functions are short for it, left it 49 again: 3.2% more.
/// The four on a comparison with a constant (#111), of three statements a function at most, took 0.4% more.
/// The four on two comparisons and on the 0 of an iterator (#111), as short, took 0.8% more.
/// The five on a result that is always the same and on a method's number (#111), as short, took 0.8% more.
/// The 12 fixtures of the lints that forbid the use of something (#112), of four statements a function at most, took 1.9% more.
/// The bodies and types of `from_over_into`'s fixture that its suggestions turn on (#108), as short, took 0.8% more.
/// The nine fixtures of the lints on what a few constructs say (#112), of four statements a function at most, took 1.5% more.
/// The eight of the lints on docs and on the layout of modules (#112), whose docs are long, took 3% more.
/// The eight of the lints on names, shadowing and `mod.rs` (#112), of long functions, left the thinnest piece 49 cuts: 2.9% more.
/// The eight of rustc's own lints (#113), of a few statements a function, took 1.1% more.
/// The four on parentheses, braces and paths that do nothing (#113), of four statements a function at most, took 0.35% more.
/// The one of `unexpected_cfgs` (#113), a longer one with many items, took 1.4% more.
/// The one of `deprecated` (#113), whose items stand together in modules, left the thinnest piece 49 cuts: 1% more.
/// The one of `unused_imports` (#113), a longer one of modules with many imports, left it 49 cuts: 0.7% more.
/// The eight of the lints on paths, assembly and exports (#112), once beside those of rustc's own, left the thinnest piece 49 cuts: 1.4% more.
/// The two of `dead_code` and `unused_macros` (#113), of short items in modules, left it 49 cuts: 1.3% more.
/// The one of what macros write (#109), of 260 lines, took 5% more.
/// The eight of the lints on values and the names of traits (#112), a few long functions among them, left the thinnest piece 48 cuts: 3% more.
/// The nine that ask for the type of a value (#112), of 700 lines, left the thinnest piece 49 cuts: 1.5% more.
/// These together, in main at 8bb9217, left it 49 cuts, and the case of #291 is on top: 0.3% more.
/// The one of bodies that end in a call of the file's own macro (#42), of 55 short functions, left it 49 cuts: 1.2% more.
/// The eight on arithmetic, casts and `drain` (#112), of 670 lines, left it 49 cuts: 1.8% more.
/// The seven on floats, hash tables and what is written the long way round (#112), of 890 lines, left it 48 cuts: 2.9% more.
/// The second one of what macros write (#109), of 110 lines, left it 49 cuts: 0.9% more.
/// The six on how a value is handled (#112), of 650 lines, left it 49 cuts: 1.1% more.
/// The five on the order of items, on `let`s and on strings (#112), of 790 lines, left it 49 cuts: 1.4% more.
/// The five on comments, reads, pointers, names and enums (#112), of 1,628 lines, left it 48 cuts: 3.3% more.
/// The five on assertions, floats, indices, traits and tuples (#112), of 1,400 lines of short functions, left it 48 cuts: 2.4% more.
/// Their fixtures beside those of the third one of what macros write (#109) left it 49 cuts: 1% more.
/// The fourth one of what macros write (#109), of 190 lines, left it 49 cuts: 1.3% more.
/// The four on where an item is among the crate's modules (#112), of 890 lines of short items, left it 49 cuts: 1.3% more.
/// The fifth one of what macros write (#109), of 180 lines, left it 49 cuts: 1% more.
/// The sixth one of what macros write (#109), of 200 lines, is on top: 1% more.
/// The seventh one of what macros write (#109) and the three on the crate that a path names (#112), together, left it 49 cuts: 0.5% more.
/// The three of `use_self` and of a struct's pattern with a `..` (#112), of 620 lines, left it 49 cuts: 1.2% more.
/// The cases of a body's import through the file's modules (#423), beside those of `unused_imports` (#421), left it 49 cuts: 0.5% more.
/// The three on panics in docs, on `Eq` and on types without values (#112), of 790 lines, took no more: the longest pieces of seven fixtures were made shorter.
/// The three on regular expressions, scripts and large files (#112), of 300 lines of short functions, left it 49 cuts: 1% more.
const BUDGET: u64 = 42_000_000;

/// The fewest cuts of a long piece that the budget may leave: below it the fixtures have outgrown the budget, and the
/// test says so rather than cut them ever more thinly. Every ending is cut however thin the rest is, so the floor is a
/// warning; the budget left the longest pieces 61 cuts each on 2026-12-21.
const FLOOR: usize = 50;

/// The endings a pull request cuts at every one of, wherever in the fixtures it is: the last 2, 3 and 4 tokens before a
/// cut (`endings`).
const ENDINGS: std::ops::RangeInclusive<usize> = 2..=4;

/// Whether to cut at every place, as the weekly run does.
fn weekly() -> bool {
    std::env::var("NAGZ_PROPS").is_ok_and(|v| v == "weekly")
}

/// Where each piece is cut. Every piece is cut at every place but the longest. Those are cut first where an ending
/// (`ENDINGS`) is cut at its shortest, so every ending any fixture has is cut somewhere, as on main where every place
/// was; then each at the same number of further places, as many as the budget allows: one in each of that many equal
/// runs of their places, picked by a hash of the piece's text and the run. The hash is fixed, so a failure is the same
/// on every run and stays when other fixtures change, and a cut never falls on the same token of each line of a fixture
/// that repeats a line, as one every so many places would.
fn plan(pieces: &[String]) -> Vec<Vec<usize>> {
    let ends: Vec<Vec<usize>> = pieces.iter().map(|p| places(p)).collect();
    let longest = ends.iter().map(Vec::len).max().unwrap_or(0);
    let cover = shortest_of_each_ending(pieces, &ends);
    // The places of each piece with at most `most` cuts a piece besides its endings, and what they cost.
    let with = |most: usize| -> Vec<Vec<usize>> {
        ends.iter()
            .enumerate()
            .map(|(piece, e)| {
                if MORE.contains(&pieces[piece].as_str()) || e.len() <= most {
                    return e.clone();
                }
                let mut cuts: Vec<usize> = pick(&pieces[piece], e, most);
                cuts.extend(&cover[piece]);
                cuts.sort_unstable();
                cuts.dedup();
                cuts
            })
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

/// For each piece, its places where an ending (`endings`) is cut at its shortest among all the pieces.
fn shortest_of_each_ending(pieces: &[String], ends: &[Vec<usize>]) -> Vec<Vec<usize>> {
    let mut best: HashMap<Ending, (usize, usize), BuildHasherDefault<Mixer>> = HashMap::default();
    for (piece, e) in ends.iter().enumerate() {
        for (at, ending) in endings(&pieces[piece], e) {
            let mine = best.entry(ending).or_insert((at, piece));
            *mine = (*mine).min((at, piece));
        }
    }
    let mut cover = vec![Vec::new(); pieces.len()];
    for (at, piece) in best.into_values() {
        cover[piece].push(at);
    }
    for cuts in &mut cover {
        cuts.sort_unstable();
        cuts.dedup();
    }
    cover
}

/// How a cut of `piece` at each of `ats`, in order, ends, for each length in `ENDINGS`: its last tokens, a name as `a`,
/// a number as `0` and a keyword as itself, every other character a token of its own that knows whether it touches the punctuation before it (`>>=` and `>> =` end
/// differently), and then whether a space or a line
/// ends it. Two cuts that end alike take a lint down the same path more often than two that don't, so a pull request
/// cuts at each ending at least once.
fn endings(piece: &str, ats: &[usize]) -> Vec<(usize, Ending)> {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let class = |w: &str| {
        if w.starts_with(|c: char| c.is_ascii_digit()) {
            Token::Number
        } else {
            KEYWORDS.iter().position(|&k| k == w).map_or(Token::Name, Token::Keyword)
        }
    };
    // The tokens that aren't space, each with where it ends.
    let mut tokens: Vec<(usize, Token)> = Vec::new();
    let mut chars = piece.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        if word(c) {
            let mut end = at + c.len_utf8();
            while let Some((next, d)) = chars.next_if(|&(_, d)| word(d)) {
                end = next + d.len_utf8();
            }
            tokens.push((end, class(&piece[at..end])));
        } else if !c.is_whitespace() {
            // Whether nothing but punctuation touches it before: `>>=` is one token to a parser, `>> =` is two.
            let joined = piece[..at].chars().next_back().is_some_and(|b| !b.is_whitespace() && !word(b));
            tokens.push((at + c.len_utf8(), Token::Char(c, joined)));
        }
    }
    assert!(ats.is_sorted(), "cuts in order");
    let mut out = Vec::with_capacity(ats.len() * ENDINGS.clone().count());
    let mut done = 0;
    for &at in ats {
        while done < tokens.len() && tokens[done].0 <= at {
            done += 1;
        }
        // After the last whole token: space, or a word that the cut ends in the middle of (in `MORE`).
        let gap = &piece[tokens.get(done.wrapping_sub(1)).map_or(0, |t| t.0)..at];
        let part = gap.trim_start();
        let (space, part) = match (part, gap) {
            ("", "") => (0, None),
            ("", gap) if gap.contains('\n') => (2, None),
            ("", _) => (1, None),
            (part, _) => (0, Some(class(part))),
        };
        let last = tokens[..done].iter().map(|t| t.1).rev();
        let last: Vec<Token> = part.into_iter().chain(last).take(*ENDINGS.end()).collect();
        for k in ENDINGS {
            let mut ending = Ending { tokens: [Token::Name; LONGEST], len: 0, space };
            for (slot, &token) in ending.tokens.iter_mut().zip(last.iter().take(k).rev()) {
                *slot = token;
                ending.len += 1;
            }
            out.push((at, ending));
        }
    }
    out
}

/// A hasher for the endings: with std's default one, hashing was most of the plan's time in the unoptimized build
/// the tests run in.
#[derive(Default)]
struct Mixer(u64);

impl Hasher for Mixer {
    fn finish(&self) -> u64 {
        mix(self.0)
    }
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.write_u64(u64::from(b));
        }
    }
    fn write_u8(&mut self, n: u8) {
        self.write_u64(u64::from(n));
    }
    fn write_u32(&mut self, n: u32) {
        self.write_u64(u64::from(n));
    }
    fn write_u64(&mut self, n: u64) {
        self.0 = (self.0.rotate_left(5) ^ n).wrapping_mul(0x517C_C1B7_2722_0A95);
    }
    fn write_usize(&mut self, n: usize) {
        self.write_u64(n as u64);
    }
    fn write_isize(&mut self, n: isize) {
        self.write_usize(n.cast_unsigned());
    }
}

/// The most tokens an ending has.
const LONGEST: usize = *ENDINGS.end();

/// The last tokens of a cut, the first `len` of `tokens`, and whether a space (1) or a line (2) follows them (`endings`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct Ending {
    tokens: [Token; LONGEST],
    len: u8,
    space: u8,
}

/// A token of an ending (`endings`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum Token {
    /// A character that isn't a word or a space, and whether it touches the punctuation before it.
    Char(char, bool),
    Keyword(usize),
    Name,
    Number,
}

impl std::fmt::Debug for Ending {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for token in &self.tokens[..usize::from(self.len)] {
            match token {
                Token::Char(c, joined) => write!(f, "{}{c}", if *joined { "" } else { " " })?,
                Token::Keyword(k) => write!(f, "{} ", KEYWORDS[*k])?,
                Token::Name => write!(f, "a ")?,
                Token::Number => write!(f, "0 ")?,
            }
        }
        f.write_str(["", "␠", "⏎"][usize::from(self.space)])
    }
}

/// Rust's keywords, strict, reserved and weak: a cut after one is not a cut after a name.
const KEYWORDS: &[&str] = &[
    "Self",
    "abstract",
    "as",
    "async",
    "await",
    "become",
    "box",
    "break",
    "const",
    "continue",
    "crate",
    "do",
    "dyn",
    "else",
    "enum",
    "extern",
    "false",
    "final",
    "fn",
    "for",
    "gen",
    "if",
    "impl",
    "in",
    "let",
    "loop",
    "macro",
    "macro_rules",
    "match",
    "mod",
    "move",
    "mut",
    "override",
    "priv",
    "pub",
    "raw",
    "ref",
    "return",
    "safe",
    "self",
    "static",
    "struct",
    "super",
    "trait",
    "true",
    "try",
    "type",
    "typeof",
    "union",
    "unsafe",
    "unsized",
    "use",
    "virtual",
    "where",
    "while",
    "yield",
];

/// At most `most` of the places `ends` of `piece`: all of them, or one in each of `most` equal runs.
fn pick(piece: &str, ends: &[usize], most: usize) -> Vec<usize> {
    if ends.len() <= most {
        return ends.to_vec();
    }
    let text = piece.bytes().fold(0xCBF2_9CE4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01B3));
    (0..most)
        .map(|run| {
            let (from, to) = (run * ends.len() / most, (run + 1) * ends.len() / most);
            let hash = mix(text ^ run as u64);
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

/// Every ending a fixture has is cut in a pull request, as on main where every place was cut: a lint that panics only
/// on a file that ends so would otherwise pass the pull request and fail the weekly run after the merge.
#[test]
fn every_ending_of_the_fixtures_is_cut() {
    let pieces = pieces();
    let plan = plan(&pieces);
    let set = |cuts: &mut dyn Iterator<Item = (&String, Vec<usize>)>| -> HashSet<Ending> {
        cuts.flat_map(|(piece, ats)| endings(piece, &ats)).map(|(_, e)| e).collect()
    };
    let cut = set(&mut pieces.iter().zip(plan));
    let all = set(&mut pieces.iter().map(|p| (p, places(p))));
    for k in ENDINGS {
        let mut missed: Vec<&Ending> = all.difference(&cut).filter(|e| usize::from(e.len) == k).collect();
        missed.sort();
        let of = all.iter().filter(|e| usize::from(e.len) == k).count();
        assert!(missed.is_empty(), "{} of the {of} {k}-token endings are never cut: {missed:?}", missed.len());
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
    let seeded = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/seeded");
    let of =
        |edition| std::fs::read_dir(seeded.join(format!("edition-{edition}"))).expect("the fixtures").map(move |entry| (edition, entry));
    let mut cuts = 0;
    for (edition, entry) in of(2018).chain(of(2021)) {
        let manifest = format!("[package]\nname = \"a\"\nedition = \"{edition}\"\n[lints.clippy]\nall = \"warn\"\n");
        let text = std::fs::read_to_string(entry.expect("an entry").path()).expect("a fixture");
        for item in text.split_inclusive("\n}\n") {
            for (end, _) in item.char_indices() {
                let files = [("Cargo.toml", manifest.as_str()), ("src/lib.rs", &item[..end])];
                let files = Memory::new(files.map(|(p, t)| (PathBuf::from(p), t.as_bytes().to_vec())));
                let report = lint_files(&files, &Config::with_every_preview(), &mut Cache::default(), 1);
                assert_eq!((report.files, report.unchecked()), (1, vec![]), "cut after {:?}", &item[..end]);
                cuts += 1;
            }
        }
    }
    assert!(cuts > 500, "{cuts} cuts");
}
