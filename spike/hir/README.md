# Tier 3 spike: type-level lints on `ra_ap_hir` (#3)

Two lints that need types, written on rust-analyzer's `ra_ap_hir` 0.0.372 and run against real clippy on simee:

- `clippy::unwrap_used`: `.unwrap()` on an `Option` or a `Result` and `.unwrap_err()` on a `Result`, method or path
  call, as clippy 1.100.1's `unwrap_expect_used.rs` (inherent methods only; not when the `Result`'s other side is
  uninhabited; not in what a macro's own definition produces, but inside a macro call's arguments, `assert!(x.unwrap())`;
  not in what only runs at compile time, as clippy's default `allow-unwrap-in-consts` says: a constant, a static, a
  discriminant, `const { .. }`, an array's length, a const argument, but yes in a closure there and in a `const fn`).
- `unused_must_use` (rustc's, which simee denies): an expression statement whose value is `#[must_use]` by its type
  (ADTs, `Box`, tuples, arrays, `impl Trait` and `dyn Trait` of a must-use trait), by the function or trait method
  called, or because it is a comparison, arithmetic, logical or unary operation or a borrow. A must-use value a local
  macro's definition drops is reported at the macro call, as rustc does.

Both read `allow`/`expect`/`warn`/`deny` from the items, the file and the `mod` declarations that reach it, and
`cfg_attr(test, allow(..))` inside test-only code. Not part of nagz: its own workspace, so nagz's dependencies don't change.

## Agreement

simee at the pin (`scoreboard/simee.pin`, 5a0a56b9c992) has no finding of either lint, and the spike reports none.
So the spike also ran on a seeded copy: `scripts/seed.py` removes every `allow`/`expect` of `clippy::unwrap_used`
(153) and the `let _ =` of every one-line `let _ = <call>;` (2,346), and turns `unused_must_use` from deny to warn so
the copy still compiles. Clippy ran with `--all-targets --profile ci -- --cap-lints warn` (so a denied lint doesn't
stop the crates after it); findings compared as (file, line, lint), paths normalized.

| lint | both | spike only (false positives) | clippy only (false negatives) |
|---|--:|--:|--:|
| `clippy::unwrap_used` | 3,882 | 0 | 0 |
| `unused_must_use` | 1,916 | 0 | 0 |

The first run disagreed on 31 of them, all fixed in the spike: an expression's outer attributes
(`#[cfg(unix)] call();`) moved the reported line; `json!`'s recursion went deeper than the expansion limit; rustc
reports "unused logical operation" for `a || b;`; and a must-use value dropped inside a local macro's definition is
reported at the call.

## The warm engine (#19)

`src/engine.rs` runs the two lints as salsa queries over HIR bodies, not over syntax with `Semantics`, the first
version. It keeps one database through every edit and salsa finds what the edit reaches. That needs two patched crates,
which are committed in `patched/` ("The patch" below), so `cargo build` and `cargo install --git` need no script first. Owner's Mac (M3 Max, 16 cores, 128
GB), 2026-12-20, rust 1.100.1, the seeded simee (170 crates, 64,459 bodies), one run each, the 1-minute load below 16 at
the start but not quiet. Its findings and clippy's on that Mac are on the same 5,943 (file, line, lint), none on one
side only: 3,953 `unwrap_used`, 1,990 `unused_must_use`, more than the 5,798 below because macOS compiles other files.
The engine prints 6,244 findings; a second one on a line, columns and messages are not compared with clippy. The
simee numbers in this section come from the earlier branches' README, one run each on that busy Mac; the simee corpus was
not run again for this pull request (the machine here has 3.9 GB), nor was the Linux run.

| 6 threads, the whole answer again after each edit, in a row | a new database per edit (e4957e0) | patched solver cache | bodies linted again |
|---|--:|--:|--:|
| first pass, after loading | 20.4 s | 23.3 s | 64,459 |
| a statement in a body, `sim-core/src/backoff.rs` | 0.16 s | 0.26 s | 1 |
| a function's return type, `sim-core/src/android_project.rs` | 21.0 s | 0.15 s | 5 |
| an associated type, `sim-core/src/scratch.rs` | 20.6 s | 0.49 s | 703 |
| a constant, `sim-core/src/audio_tee.rs` | 20.7 s | 0.14 s | 1 |
| a new function, `sim-core/src/keys.rs` | 20.7 s | 3.7 s | 5,996 |
| a `use` removed, `sim-api/src/record/tests.rs` | 21.8 s | 4.5 s | 4,869 |
| a macro, `sim-api-core/src/shutdown.rs` | 14.8 s | 0.22 s | 2 |
| a crate-wide `allow`, `sim-core/src/lib.rs` | 20.4 s | 0.21 s | 0 |
| peak RSS | 12.3 GB | 7.8 GB after 16 edits | |

One run each at 09:23 and 09:27, the 1-minute load between 6 and 14. Reproduce with `--threads 6 --edit <file> --with <new text>`.
These times are of a binary that didn't count its allocations. It now does (`stats_alloc` wraps the system allocator as the
global allocator, for the memory measures below), so every time measured since, such as the slowest edit in the memory table,
includes that counting.

**Why an edit cost a whole pass.** `sample` on the pass after a one-body edit: salsa's verification took 3% of it and
inference 2.5%; 69% lowered bodies again and expanded their macros again. rust-analyzer keeps only the last 512 bodies'
source maps, 1,024 macro expansions and 128 parsed files when a change comes in (`lru` in `ra_ap_hir_def`,
`ra_ap_hir_expand`, `ra_ap_base_db`), and `Semantics` needs all of them for every file. The engine's `candidates` query
reads only the lowered body and its types, so salsa checks all 64,459 in well under a second and runs one. Only a body
with a candidate reads its source map.

**rust-analyzer loses a dependency.** Its trait solver keeps a cache per thread, and an answer from the cache isn't
recorded as something the asking query read (`DepNodeIndex` is an empty struct in `ra_ap_hir_ty`'s
`next_solver/interner.rs`). When `type Item` of an impl changed, bodies that had got it from the cache kept the old
type. Emptying the cache before each body doesn't close that: `spawn(work())` infers `work` inside the caller's
inference, to see whether its future is `Send`, and the two share the cache. The public API has no way to empty it at
the moment the inner inference returns, so only a fix in rust-analyzer closes the hole itself.

**The patch.** One solver cache per execution of a salsa query, so an answer stays in the query that has its
dependencies. `patches/salsa-0.28.7.patch` gives each execution a number, `patches/ra_ap_hir_ty-0.0.372.patch` keys the
cache by it. The rule: an answer in a solver cache is used only by the execution of the query that made it, and what that
execution read is what salsa recorded for it. A query it calls has an empty cache of its own, and the caller's waits
beneath it, so another execution, an earlier one of the same query included, never reads an answer it didn't make; the
cache of an execution that ended, of an older revision, of another database or made before a prune is dropped.
`patched/` holds both crates as `scripts/patched_crates.sh` makes them (the published `.crate` files, their SHA-256 checked,
with the patches applied) and is committed, with `patched/README.md` saying what it is and that nobody edits it by hand.
`scripts/patched_crates.sh --check` makes them again somewhere else and fails on any difference; CI's `policy` job runs
it. typos skips `patched/` by path, and nagz gives `spike/hir` (a workspace of its own) no lint levels, so it lints
nothing there. The code of the two crates is not ours and holds `unsafe`; the rule against `unsafe` is about nagz's own
code and the spike's `src/`, which have none; the patched `ra_ap_hir_ty` keeps the `unsafe` transmute it had and has one
`unsafe` call of ours, `collect_garbage` (memory, below).

**A bump of `ra_ap_*` costs** one new pair of patches, besides what a bump costs anyway (below): `ra_ap_hir_ty`'s
`next_solver/interner.rs` (the `tls_cache` module) and salsa's `active_query.rs` and `zalsa_local.rs` can move between versions, so the patches are
redone by hand against the new `.crate` files, their versions and SHA-256s in `scripts/patched_crates.sh` and the names
in `Cargo.toml` change, `patched/` is made again, and the tests below run with the new numbers. If the patch stops
applying, the script fails there. The control (the same tests on the published crates failing) shows the patch still
matters; if rust-analyzer fixes the cache itself, the control passes and the patch goes.

**What is tested.** `src/engine/props.rs` (tear) edits a workspace of three crates at random (bodies, signatures, impls,
associated types, imports, macros, attributes, constants, futures and `impl Trait` checked for `Send`, a file one crate
reads by `include!` and another as a module, broken code) and compares with a new database after every edit: the findings,
the type of every expression and what every method call resolves to. Hand-written cases beside it: a file read by
`include!` after an edit of another crate's file, in every form, for one package and two; and two edits in a row, one to
another file and one to the shared file outside a body, so that a finding appears and goes
(`an_edit_of_another_file_and_one_outside_a_body_of_a_shared_file_give_what_a_new_process_gives`).

Run on 2026-12-20 on a 4-vCPU Linux container with 3.9 GB, rust 1.100.1, tests in release, from the commit of this
pull request (the numbers of the machine that ran them are in the second column):

| command | with the patched crates | with the published crates (control) |
|---|---|---|
| `cargo test --release` (21 tests) | 21 passed in 51 s | 16 passed, 5 failed: `a_recheck_gives_what_a_full_pass_gives`, `each_edit_gives_what_a_new_database_gives`, `an_associated_type_reaches_every_body_that_normalizes_it`, `an_associated_type_reaches_a_body_that_infers_another_first`, `a_file_another_crate_reads_can_hide_another_type_there` |
| `NAGZ_HIR_RUNS=50000 cargo test --release a_recheck -- --nocapture`, as four processes of 12,500 | 243,111 edits, 118,509 of them changed the findings, no difference (each process 5,240 to 5,290 s) | not run: it fails within 100 runs |

The control is a copy of this directory without `patched/` and without `[patch.crates-io]` (`cargo test --release`
then builds the published `salsa` and `ra_ap_hir_ty`). The first failure it shrinks to is one edit, `opaque = "1u8"`,
where the engine misses an `unwrap` that a new database finds.

The 50,000 runs are four processes of 12,500 started together (`NAGZ_HIR_RUNS=12500 <test binary> a_recheck --nocapture`,
the test binary of 0773e6b, before the checks for files that weren't read, which add messages and no finding), on the 4 cores; tear picks each process's seed itself. One process of 50,000 runs
would take about six hours here. A review of e938eff ran 25,000 runs on an M3 Max: 122,124 edits, 59,268 of them changed
the findings, no difference, 1,577 s.

**The two patched crates' own tests**, as far as their `.crate` files contain them, each run in a copy outside this
tree (`cargo test`, features as published) on 2026-12-20:

| crate | published | patched |
|---|---|---|
| `salsa` 0.28.7: 134 test binaries and doctests (`tests/`, `src/`, `examples/`) | 317 passed, 0 failed, 1 ignored | 317 passed, 0 failed, 1 ignored |
| `ra_ap_hir_ty` 0.0.372 (`cargo test --lib`): the `.crate` has one test, `db::hir_database_is_dyn_compatible` | 1 passed | 1 passed |

The patched `ra_ap_hir_ty` needs the patched `salsa` (`ZalsaLocal::execution`), so its copy had `[patch.crates-io] salsa`
added. salsa's `rust-toolchain.toml` pins 1.100, which rustup installed for its run. rust-analyzer's tests for the solver
are not in the `.crate` and were not run. The patch is covered by this crate's tests above and by simee, not by theirs.

**Memory over edits that differ in their types.** `nagz-hir-spike <root> --random N --seed S [--types K] [--slack MB | --no-prune]`
makes N edits in one process: each replaces what the last one put in a random file with another type (K arrays, tuples of
`Option`, `Result` and `Box<dyn Fn>` of lengths no edit used before, or a new generic struct with an impl and a function over
it), adds an `unwrap`, or puts the file back. It prints the bytes the allocator holds (`stats_alloc` wraps the system
allocator, so `src/` has no `unsafe`), the RSS and the number of prunes every 25 edits.

rust-analyzer interns types, constants and generic arguments for the process, and only a collection frees them, so what edits
that differ in their types leave behind never goes away by itself. **The engine now prunes** (the owner's decision of
2026-12-20, `AGENTS.md`): before a check it calls `hir_ty::next_solver::collect_garbage(&mut db)` when the live bytes are
over the lowest level they had since the first check or the last prune by `SLACK` (32 MB; `--slack MB`, 0 is before every
check but the first, whatever the bytes; `--no-prune` never). A limit by bytes, not by a count of edits: an edit that adds no
types adds no bytes and prunes nothing. `collect_garbage` is in the patched `ra_ap_hir_ty` (`patched/README.md`: why its one
`unsafe` call is sound), so nagz's own code has none. rust-analyzer's precondition for the collection is that no other
database exists: it frees every interned value that nothing holds a strong reference to, and what another database's running
query holds is such a value. So the patched salsa counts the process's databases (each one from before it is made until it is
dropped) and a prune collects only at a count of one, holding the count's lock, so that no database is made meanwhile;
otherwise it does nothing, and the engine counts it as skipped and tries again before the next check. A prune takes salsa's
`&mut` access first, which waits for every other handle on the database and evicts what the LRU drops, then clears this
thread's solver cache, numbers the collection (a solver cache of another thread made before it is dropped unread: a
solver call outside any query is the same execution at the same revision before a prune and after) and collects. The caller holds no type across it: the engine's own memos hold none. The CLI holds one
database, so it never skips (`tests/cli.rs` checks); a test process holds many.

Live MB at the n-th random edit, release build, 4 cores, 2026-12-20, `cargo build --release`, then the command in each row:

| edits | 50 | 100 | 300 | 500 | 750 | 1,000 | prunes | slowest edit |
|---|--:|--:|--:|--:|--:|--:|--:|--:|
| 6-function crate, `--types 300 --seed 3 --no-prune` | 204 | 207 | 225 | 250 | 287 | 306 | 0 | 0.10 s |
| the same, default (`SLACK` 32 MB) | 204 | 208 | 225 | 223 | 221 | 241 | 2 | 0.30 s |
| the same, `--slack 4` | 201 | 200 | 199 | 200 | 203 | 205 | 32 | 0.10 s |
| nagz's workspace (9 crates, 1,994 bodies), `. --threads 4 --random 1000 --seed 11 --types 40`, `--no-prune` | 359 | 359 | 357 | 360 | 390 | 366 | 0 | 1.04 s |
| the same, `--slack 8` | 358 | 359 | 324 | 326 | 384 | 360 | 28 | 1.15 s |

Unpruned, the small crate grows 100 MB over 1,000 edits that differ (about 100 KB an edit at 300 types an edit). On nagz's
own workspace the edits' own types are small against what the edits to large files re-memoize, so the curve is noise of
about 30 MB either way and a prune only lowers it (the earlier run, before this change, on 1,271 bodies: 330 to 333 MB over
1,000 edits, about 3 KB an edit; a review on a 5,534-line repository: 276, 300, 305 MB, a prune every 25 edits held 261 to 266
with the same findings). A prune took 0.04 to 0.2 s here. The RSS isn't asserted anywhere: the allocator keeps pages.

**What guards it** (`tests/cli.rs` and `src/engine/props.rs`):
- `live_bytes_stay_flat_over_edits_that_differ_in_their_types`: 300 edits of 300 new types each, `--slack 4`; live bytes at edit
  300 within 6 MB of those at edit 100, and at least 2 prunes.
- `live_bytes_grow_over_edits_that_differ_in_their_types_without_pruning`: the same edits with `--no-prune` grow by more than 6
  MB, so the test above would fail without pruning (206 to 225 MB).
- `live_bytes_stay_flat_over_edits_that_repeat_their_types`: edits that undo each other leave the same bytes and no prune.
- `a_pruned_engine_and_one_that_never_prunes_agree_over_edits_that_differ_in_their_types`: two engines over 30 edits, one
  pruning before every check after the first, give the same findings and the same type of every expression and method
  resolution at each step. They run one after the other, the pruning one while no other test holds a database (`alone` in
  `src/engine/props.rs`, a lock every test's engine holds for reading), so it prunes exactly 30 times and skips none.
- `a_recheck_after_pruning_gives_what_a_full_pass_gives`: the random edit test of "Property tests", with the engine pruning before
  every check after the first, alone the same way, against a new database (dropped before the next check), in findings and
  types; every case prunes once per edit.
- `a_prune_waits_until_the_engine_is_the_only_database`: while a second database lives the prune is skipped, not done, and
  once it is dropped the next check prunes.

What the other options would have cost (measured before this decision, on 1,271 bodies): a new database in the same process
doesn't work (the interned tables are the process's: live 330 to 377 MB, RSS 1.66 GB, a 13.4 s edit); a new process in the
background needs 12 s of first pass and about 1.7 GB for both processes together.

**A file two crates have**, as a module or by `include!`, is linted in each (`a_file_two_crates_include_is_linted_in_both`:
the same call is an `Option` in one crate and a `Result` in the other). The first version gave the first crate's answer
only. Two packages can share one too: rust-analyzer gives each package a source root and follows no path out of it, so
the engine puts the workspace's packages into one (`a_file_of_another_package_is_linted_in_both`). A file outside every
package of the workspace still isn't found, and what is in it is not linted.

**A file a crate reads by `include!`** is tested after another crate's edit and then its own, in each form and for one and
two packages (`a_kept_answer_still_knows_the_file_it_read`, `an_edit_of_a_file_that_a_kept_crate_includes_reaches_it`), and
the random test's workspace has one that a crate reads by `include!` and another has as a module. On the first engine,
which kept answers per crate, they failed; here the answer is salsa's, so nothing is remembered by hand.

**Known gaps:**

- A file outside every package (`shared/part.rs` in a virtual workspace) isn't linted, and an edit to it isn't known to
  reach the crates that read it.
- An `include!` of a file whose name doesn't end in `.rs` isn't linted, and an edit to it isn't known to reach the crates
  that read it.
- `#[allow(unused_must_use)] #[cfg_attr(test, warn(unused_must_use))]` outside test-only code gives nothing.
- `#[allow(..)] m! { .. }` on an item macro call silences what is inside, although rustc ignores it there.
- An `allow` inside a macro call's arguments isn't seen.
- A procedural macro that reads a source file itself isn't known to depend on it.

**What wasn't checked is named, never "0 findings".** Each of these is printed as `nagz-hir: not linted: ..` on stderr, and
the exit code is 3 (`tests/cli.rs`, one test for each): a crate root that can't be read or isn't UTF-8 (rust-analyzer then
has no such crate), a `mod name;` or `#[path]` whose file is missing, can't be read or isn't UTF-8, an `include!` that
can't be expanded (the file is missing, unreadable or not UTF-8; in items or in expressions, in any workspace file, found
again only when that file changes), a workspace file that isn't UTF-8 and a build script that failed (its output is
missing). `include_str!` and `include_bytes!` are not checked: their types are `&str` and `&[u8; N]` whatever the file holds, so
no lint reads it. A file that is mode 000 is only tested when the tests don't run as root, which reads it. A folder without a crate, a manifest
without targets and an `--edit` of a file the workspace doesn't have are a message and exit code 2, not a panic.

**A panic in rust-analyzer** costs the bodies it is in, not the run. Functions whose hidden types need each other, which
rustc rejects, do it. Each such body is named on stderr and the exit code is 3. Whether rust-analyzer panics on that code
depends on which function it meets first, so after an edit that kept the database it can lint what a new process can't. A
stack overflow still ends the process.

**What is left of the first pass**, by the innermost part of each sample on one thread: inference 36%, macro expansion
21%, the trait solver 21%, impl tables, signatures and attributes 6%, lowering bodies 6%, salsa 4%, parsing 4%, name
resolution 2%. Loading is 0.6 to 1.3 s with build scripts already run. Nearly all of it is computing types once, so it
shrinks with threads and not with a better lint, and another lint on the same types should add only its own walk (not measured).

- A process kept warm pays it once, and for an edit outside a body what that edit reaches. It holds 8 to 11 GB meanwhile, on simee.
- A saved state of the database isn't available: salsa can persist queries, but rust-analyzer's types don't implement
  it. Saved findings per crate, keyed by the files of the crate and its dependencies, would skip unchanged crates in a
  cold run; an edit in `sim-core` would still lint nearly everything.

**To ship in nagz**, beyond this:

- A process that stays alive, with a limit on memory. A cold run on 6 threads takes 20 to 27 s, not under a second.
- New and deleted files, `Cargo.toml`, features and build script output. `Engine::change` only takes new text for files
  it knows; the rest needs a load, and only reloading the whole workspace exists.
- The solver cache fixed in rust-analyzer, or the patch carried: a crate on crates.io can't have `[patch]`.
- Lint levels from `Cargo.toml` and the command line. Attributes are parsed, for the two lints and their groups, but
  `cfg_attr` only with `test` as its whole condition; `#[allow(warnings)]` and clippy's `allow-unwrap-in-consts = false` are
  not honored.
- An `impl` inside a function's body counts everywhere in rustc, and in rust-analyzer only inside that body: what uses it
  elsewhere has no type, and no finding.
- A count of the code that rust-analyzer has no type for. Now it gives no finding and says nothing.
- `tear-pbt` is a git dependency without a version, which the root `deny.toml` refuses; CI doesn't check the spike.
- Positions for lints that aren't about an expression (items, patterns, types), and constants inside signatures (array
  lengths, const arguments), which have no body of their own here. Code that only another target or feature compiles
  needs another load.
- Each lint on its own fixtures, against clippy. These two say nothing about lints that need MIR or borrow checking.

## Time and memory

The first version. Cloud container, 4 vCPU, 15 GB, 2026-12-19, rust 1.100.1; the spike in release, one thread for the lint pass.

| | spike (`ra_ap_hir`) | clippy |
|---|--:|--:|
| load the workspace (`cargo metadata`, build script outputs cached) | 0.7 to 11.6 s | |
| first pass, every file (1,632) | 92 to 100 s | 57 to 62 s, dependencies already checked (`-j 3`) |
| the same pass again, nothing changed | 4.8 to 7.5 s | 0.5 s (cargo's fingerprints) |
| a change inside a function body in `sim-core/src/backoff.rs`: the edited file | 0.06 to 0.19 s | |
| the same change: every file again | 38 to 41 s | 57 to 62 s (`sim-core` and every crate that uses it) |
| an added function in the same file: the edited file / every file | 3.2 to 4.0 s / 52 to 57 s | |
| peak RSS | 6.3 GB | |

Reproduce at d783a5c: `cargo build --release` here, then with `RUSTUP_TOOLCHAIN=1.100.1`,
`target/release/nagz-hir-spike <simee checkout> [--edit <file> --times N [--body]]` (findings on stdout in nagz's
format, phases on stderr).

## What this says

- Types from `ra_ap_hir` matched rustc on every one of 5,798 findings: on this corpus the fidelity risk is not
  inference, it is the rules around it (spans, macros, lint levels), and those are ordinary code.
- A cold run is slower than clippy and takes 6.3 GB, so tier 3 is no per-check CLI. Its win is a warm process: 0.1 s
  for an edited file against clippy's minute.
- The 40 s after an edit, the one thread and the file two crates include are answered in "The warm engine" above.

## Doc links (#12, experiment 1)

`--doc-links [--private-items]` checks `rustdoc::broken_intra_doc_links` and `rustdoc::private_intra_doc_links`, the
rustdoc lints that failed 34 of simee's PR jobs in a month (#12), on the same `ra_ap_hir` database: rustdoc 1.99.1's
`collect_intra_doc_links.rs` rules for which links are intra-doc links (`preprocess_link`, disambiguators, generics,
the shortcut-link leniency), resolution with `hir::resolve_doc_path_on` in every namespace (two kinds of item is
rustdoc's ambiguity error, except a trait and its derive), and rustdoc's choice of items: without `--private-items`
only items reachable from outside the crate (re-exports included), binaries always with private items (cargo
documents them so), no crate whose root `#![cfg]` is false, and no code behind a feature only a dev-dependency turns
on (`cargo tree -e normal,build` against `cargo metadata`: rust-analyzer unifies dev-dependencies' features, a doc
build doesn't). Docs on a `pub use` are read too, and a link in an outline module's docs from both files is reported
at its `mod` line, as rustdoc does.

`scripts/seed_doclinks.py` seeds a copy of simee at the pin: every 4th intra-doc link written in backticks gets a suffix
that names nothing (2,148), and every 4th top-level public item in a file with a private function gets a doc line
linking that function (2,163). rustdoc ran with `cargo doc --workspace --no-deps [--document-private-items]
--message-format=json` (what CI and `scripts/check.sh` run), and `scripts/doclinks_compare.py` compares (file, line,
lint):

| pass | lint | both | spike only (false positives) | rustdoc only (false negatives) |
|---|---|--:|--:|--:|
| `cargo doc` (CI's) | `broken_intra_doc_links` | 1,239 | 0 | 0 |
| | `private_intra_doc_links` | 1,582 | 0 | 0 |
| `--document-private-items` | `broken_intra_doc_links` | 1,658 | 0 | 0 |
| | `private_intra_doc_links` | 1,582 | 0 | 0 |

The pin itself: none from rustdoc and none from the spike, in both passes. `doclinks_compare.py` prints the same zeros for
empty or failed input, so that line alone doesn't show that both sides ran; the seeded table does. The first run disagreed on 101 in the `cargo doc` pass, all fixed since:
cargo documents binaries with private items; Windows-only crates (`#![cfg(windows)]`) aren't documented on a Mac;
`testing` modules behind a feature that only dev-dependencies enable; a link to std counted as private; `[`line`]` is
both simee's function and std's `line!` (ambiguous, so broken); `pointer::…` taken for the primitive; a `pub use`'s
docs; and the outline module's report line.

Owner's Mac (M3 Max, 16 cores, 128 GB), 2026-12-20, rust 1.99.1, one run each on a host that wasn't quiet (CI runners
on it), so not a benchmark:

| | spike `--doc-links` | rustdoc |
|---|--:|--:|
| seeded copy, `cargo doc` pass | 11.9 s | 35 s (dependencies already checked) |
| seeded copy, private items | 12.4 s | 51 s |
| peak RSS | 2.8 GB | |

The spike's time is the whole run: loading the workspace, every file, both lints. A warm process re-checks only what
an edit touched, as for the other two lints.

The seeds have two shapes, a backticked path that names nothing and a private function in the same file, so the table
doesn't show that other broken links are found: `[text](path)`, disambiguators, generics, ambiguity, primitives, private types, modules, methods and
fields, or items in another module.

Not modeled yet, and silent on this corpus. Each would need a seeded case first:

- Missed: a link to an item that is `#[doc(hidden)]`, a disambiguator that names the wrong kind of item, links in docs a macro writes,
  `#[doc = include_str!(..)]` mapping, a re-export inlining its target's docs, and code behind `cfg(doc)`.
- Counted as resolved, though rustdoc warns: an unresolved path that starts with a primitive's name (`[str::nonexistent]`,
  `prim@x`), and a link to an item behind a feature that only a dev-dependency turns on.
- Reported, though rustdoc doesn't: a lint turned off with `#[allow(rustdoc::..)]`, and docs rustdoc skips (`#[doc(hidden)]` items, impls of private
  traits without `--private-items`, items inside function bodies, a `main.rs` binary with its library's name).

## Another target's compile errors (#12, experiment 2)

`--errors --target aarch64-apple-darwin` loads a workspace on Linux as the macOS build has it and prints its compile
errors with rustc's codes (`src/errors.rs`): what simee's `mac-cross-lint` job finds after a push. It compiles build scripts
and proc macros only. It is as accurate as #12 hoped, and too slow and too large to use as it is.

Most of it is rust-analyzer's own diagnostics. Three things had to be added:

- Types, traits and the front of a path that name nothing (E0433, E0405, E0425 on a type). rust-analyzer reports none of
  them. The spike looks for them itself. What a macro is given, a call's arguments or an attribute's item, it follows into
  the expansion. A name that a macro's own body writes it doesn't look for.
- What follows from a missing name. rust-analyzer goes on to methods missing on a type it doesn't know. The spike holds those
  back while a name in the same file is wrong, and says on stderr how many. A real one among them shows only once the
  names are right.
- Targets whose `required-features` are off, which cargo doesn't build.

**simee at the pin has no error, and the spike reports none**, for macOS (1,600 module files) and for the
Linux host (1,561), with nothing held back and no error in a file outside the workspace. Those two give exit code 3 when
nothing else is found, never 0.

**Seeded**: `scripts/errors_replay.py seed` breaks lines in the 140 or so files that have macOS code, in three rounds. rustc
then checks each crate with `mac-cross-lint`'s flags (`cargo check`, not clippy). Of the seeds that rustc reports, by line:

| seed | rustc reports | the spike too | missed |
|---|--:|--:|--:|
| a function or a type that isn't there (E0425) | 897 | 896 | 1 |
| a path through a type that isn't there (E0433) | 386 | 385 | 1 |
| an import of a name that isn't there (E0432) | 259 | 259 | 0 |
| an argument too many (E0061) | 1,081 | 1,079 | 2 |
| a value of another type (E0308) | 225 | 224 | 1 |

Without `--target`, on the same seeds, the spike misses 294 of the 1,296 lines rustc reports in the names round and 310 of the
1,351 in the types round that it finds with it: code only macOS compiles.

What the spike reports and rustc doesn't:

- 359 seeds, nearly all in `sim-api`. rustc hadn't got to them, as far as the recheck shows: with only those lines broken, it
  reports all 290 of the names and types rounds. The 69 of the imports round were not checked again.
- 21 lines without a seed in the names round and 62 in the types round. 49 of the 62 are one broken line in a macro's
  definition, which the spike reports at each call. The others were not looked into one by one.
- After a broken import the two differ in what they say of the lines that use the name: 1,092 such lines from rustc, 1,437
  from the spike, 1,015 the same. Read the import first.

**Time**, simee at the pin with its toolchain (1.99.1), a cloud VM (4 cores of a Xeon at 2.1 GHz, 15 GB), 2026-12-24 and 25, one run each,
4 threads, nothing else running:

| | time | peak memory |
|---|--:|--:|
| `--errors`, the first pass (after 1 s to load, build scripts already built) | 133 s | 6.7 GB |
| `--errors` again in the same process, one line added to `sim-core/src/lib.rs` | 78 s | 8.0 GB |
| `cargo check --target` after touching that file, dependencies built | 67 s | |

So a whole pass has no advantage over cargo's own check, not even warm. It asks every module for its diagnostics again, and those aren't
salsa queries as the two lints' are. What it has over cargo is that it goes on past the first broken crate.

**What to do with it.** Don't ship it as a whole-workspace pass. To be worth it, it would have to answer for the changed
modules and what uses them, on the warm engine above. That wasn't built or measured. Until then `cargo check --target
aarch64-apple-darwin` before a push finds the same errors sooner.

The next section has the failures of the real pull requests, and what each costs.

```bash
cd spike/hir && cargo build --release
python3 -I scripts/errors_replay.py seed <simee> <seeds>
python3 -I scripts/errors_replay.py rustc <simee> <seeds> names rustc-names.jsonl -- --locked --target aarch64-apple-darwin \
  --no-default-features --config <mac.toml> --all-targets --profile ci --keep-going
target/release/nagz-hir-spike <another checkout of simee> --errors --target aarch64-apple-darwin --no-default-features \
  --cargo-config <mac.toml> --cfg simee_no_apple_sdk --threads 4 --overlay <seeds>/names > spike.txt
python3 -I scripts/errors_replay.py compare rustc-names.jsonl spike.txt names <simee> <seeds> --show 20
```

`<mac.toml>` holds the job's two `--config` values. `rustc` puts broken files in the checkout while it runs and its own back after, so
the spike needs another one.

## Real CI failures, replayed (#12, experiment 3)

What fails simee's CI that nagz could say before a push, what it costs, and whether nagz does say it. In short: the doc links
are worth a check before a push, and `nagz --doc-links` finds them. The cross-target pass isn't: 4 runs in all failed for what
only it shows.

`scripts/ci_failures.py` (at the repository's root) read all 804 failed `ci.yml` runs through 2026-12-19, 611 of them of pull
requests, and the logs of their failed jobs (1,413, without `ci-ok` and `cache-usage`, which build nothing; 4 are gone from GitHub).
Runs whose first error is the same line and message have one cause. The minutes are the runners', from GitHub's times for each job:

| | causes | runs | of pull requests | failed jobs, min | all jobs of these runs, min | until the job is red, median min |
|---|--:|--:|--:|--:|--:|--:|
| a compile error, on `main` too | 6 | 49 | 36 | 512 | 1,147 | 1.7 |
| a compile error, in pull requests only | 14 | 15 | 15 | 92 | 442 | 2.8 |
| a doc link, on `main` too | 0 | 0 | 0 | 0 | 0 | - |
| a doc link, in pull requests only | 41 | 43 | 43 | 248 | 1,381 | 2.3 |

All 804 runs took 35,358 minutes. A run's other jobs may have been of use, so their minutes are the most that a failure can have cost.

- **Doc links** failed 43 runs, and none of these had a compile error too.
- **Most compile errors came from `main`**: 49 of 64 runs, and 2 more whose line was wrong on `main` beside another. 29 are one line
  of `xtask/src/lib.rs`, a `[&str; N]` whose length was wrong on `main` three times. A check of a branch before its push
  doesn't see what `main` breaks. A slice in place of the array would have prevented these 29.

**Replayed**, on the commit that CI checked out, a cloud VM (4 cores, 15 GB), 2026-12-25, one head for each cause (for
`--doc-links` all 43 runs):

| | causes | found | |
|---|--:|--:|---|
| `nagz --doc-links -D warnings` on Linux | 41 | 39 | 40 of the 43 runs; the 2 causes it misses are in modules only macOS compiles |
| `--errors --target aarch64-apple-darwin` | 20 | 18 | |
| `--errors` for the Linux host | 20 | 14 | the 4 that only the target shows are 4 runs, 143 min of all their jobs |

`--doc-links` reports one line that CI's log doesn't have, and rustdoc confirms it: CI stopped at an earlier crate. Of a cause that
it finds it misses one line of three, which rustdoc reported only for macOS. Its median run took 23 s (12 to 289 s, one run
each, dependencies mostly built, other work on the machine), so these times are no benchmark.

What `--errors` gets wrong on the 20:

- A module declared twice, with two files (E0428, E0761): it never names the declaration, and reports 52 lines that follow from it.
- `clone` on a type without it (E0599), in code behind a feature that is off: the spike has no `--features`. With the feature made a
  default in the checkout it finds the line.
- Of one cause it finds 2 of the 4 lines: `+` on two `Option<u64>` (E0369) isn't reported.
- On 8 of the older heads a build script for macOS failed on Linux. It says so and exits with 3; it found the cause on all 8.
- After a broken import it reports the lines that use the name too, 4 and 8 of them for two causes, which CI's log doesn't have.

**What to do**: run `nagz --doc-links` before a push of simee, and don't build the cross-target pass for the changed modules.
`cargo check --target aarch64-apple-darwin` is there for its 4 runs. The 2 causes that `--doc-links` misses need a `--target` there.

```bash
# About 1 GB of logs; needs `gh` with access to the repository's Actions.
python3 -I scripts/ci_failures.py fetch auto-mobile-oss/simee <dir> --until 2026-12-19 --skip ci-ok,cache-usage
python3 -I scripts/ci_failures.py table <dir>
python3 -I scripts/ci_failures.py heads <dir> doc          # run, commit, workspace: one for each cause
nagz <checkout of the commit>/<workspace> --doc-links -D warnings > <outputs>/<run>.txt
python3 -I scripts/ci_failures.py compare <dir> doc <outputs>
```

One log doesn't name the commit (`unknown` in `heads`): the pull request's head was replayed for it. For `compile`, the outputs are
the spike's, with the flags of the section above, but without `--no-default-features` in `desktop/`.

## Recommendation

Continue on `ra_ap_hir`, as a warm process, not a per-run CLI: in nagz behind a feature (`--types`) for the lints that
need types, with the scoreboard's fixtures for each, and in mek on a warm slot or the local daemon, which keep the
database between runs. The speed is there for an edit inside a body ("The warm engine"); what is missing to ship is listed there.
Leaving these lints to real clippy (tinkworks/mek#341) stays the fallback while a lint is not at parity.

## Pin and bump

All `ra_ap_*` crates are pinned exactly (`=0.0.372`, the version nagz's `ra_ap_syntax` uses). They are published
weekly with no stable API (rust-analyzer#23713). A bump moves every `ra_ap_*` crate to the same version in one change
(here and in nagz), fixes what broke to compile, and re-runs `scripts/scoreboard.py` and this comparison; the numbers
in the pull request.

## A table of signatures instead (#9)

`--index` builds a table from the same database, from item signatures only: every function and method of every
crate the workspace sees (std included), by name, with `#[must_use]` and the kind of its return type. Then it
lints with syntax and the table, and infers no function body (`src/index.rs`). A statement `f(..);` or
`x.m(..);` is must-use when every function or method of that name says so. `<call>.unwrap()` is reported when every
candidate for the call returns `Option` or `Result`. When the candidates disagree, or the receiver is a variable,
a field or an index, the answer is unknown and nothing is reported. The same seeded simee, the same clippy run:

| lint | both | table only (false positives) | clippy only (false negatives) | unknown sites |
|---|--:|--:|--:|--:|
| `clippy::unwrap_used` | 724 (19%) | 19 | 3,158 | 2,489 |
| `unused_must_use` | 1,335 (70%) | 46 | 581 | 24,341 statements |

Building the table took 15.1 s from a loaded workspace: 57,732 names, 62,504 distinct signatures, about 1.5 MB
written out, peak RSS 2.4 GB. Linting 1,632 files with it took 0.43 s. Same machine and date as above.

- Most `unwrap()` receivers are variables or fields (`let x = ..; x.unwrap()`, `self.a.b.unwrap()`). Their type
  comes from inference, which a table of signatures doesn't have.
- The false positives are names: a local closure shadows a function of the same name (`let shell = |..| ..;
  shell(..);` against a `shell` that returns `Result`). Some files only macOS compiles are linted here (simee's
  `emu-hvf` tests) but not by clippy on Linux.
- Macro arguments aren't seen, because the syntax tier doesn't expand.

So for these two lints a table alone answers too little. The table can still stand in for the signatures of
dependencies and unchanged crates, with inference run only on the bodies a change touches. That is close to what the
warm engine does when it lints just the edited file (0.06 to 0.19 s above), so the next measurement is that hybrid,
not a table alone.

## Sizes from rustc: `large_enum_variant` on the index (#32)

`--index` also checks `clippy::large_enum_variant`. A variant's size is the sum of its fields', as clippy counts it, so the
lint needs the layout of each field's type and no function body.

- **std's types: rustc is asked** (`src/layouts.rs`). A generated program has one static table with the size and alignment of
  every std type (and primitive, and pointer) that the workspace's enums reach, and one loop that prints it. It is compiled and
  run with the workspace's toolchain and target (`CARGO_BUILD_TARGET`, or cargo's `build.target`). A type is written with
  the fewest type arguments first. One that rustc rejects leaves the table, and is tried again without the others and with
  one argument more; when no spelling compiles it is kept as unknown.
- **Types of the workspace in them** (`Vec<Mine>`, `Option<Mine>`) can't be named in the probe. Five types of other sizes,
  alignments and niches stand for them: `Vec<_>` is the same with each, so that is its size; `Option<_>` isn't, so it is
  worked out from its fields.
- **Once per toolchain.** The answers are in `layouts-<release>-<commit>-<target>.json`, in `nagz-hir/` in cargo's target
  directory or in `--layouts <directory>`, which several workspaces can share. A later run asks only about types that aren't
  in the file, so an edit that brings in no new std type runs no rustc but for `rustc -vV`. A file of another toolchain, or a
  damaged one, isn't used. The table of signatures isn't stored yet (#9, step 3), so the layouts are a file of their own.
- **The other types** follow from their fields and `#[repr]`. A struct's size is exact. An enum's depends on which values its
  fields never have, which their sizes don't tell, so it is a range: from no tag to a tag of its own.
- **Unknown is silent.** The lint reports an enum only when every size in the ranges says so. An enum with a field of unknown size,
  or whose range has the threshold in it, is on stderr as `large_enum_variant: unknown: <place>: <why>`, and isn't reported.

`tests/large_enum.rs.txt` is run through real clippy and `--index` (`tests/cli.rs`): both report exactly its marked lines, with
`Option<Box<_>>`, `Option<String>` and other niches next to the threshold. A second run there, after an edit, probes nothing.
`src/layouts/tests.rs` checks the arithmetic against rustc's sizes of 600 generated types (`NAGZ_HIR_SEED=<n>` makes others; 80
more seeds were run once, no difference).

On real code no enum of nagz or waaagh is over the threshold. So both were compared at a threshold of 8 bytes instead of 200, with `THRESHOLD` in
`src/large_enum.rs` changed for a build and `enum-variant-size-threshold = 8` for clippy (`--all-targets`):

| | enums | both | index only (false positives) | clippy only (false negatives) | unknown |
|---|--:|--:|--:|--:|--:|
| nagz (8c3596f) | 106 | 30 | 0 | 3, each named as unknown | 4 |
| waaagh (ccc909a) | 56 | 17 | 0 | 0 | 3 |

At 200 bytes neither has an unknown one. nagz's enums reach 33 std types, probed by one run of rustc; the whole lint took 0.22 s with the
probe and 0.13 s with the file there, after loading and the table of signatures. Linux container, 4 vCPU, 15 GB, 2026-12-24, rust 1.100.1, one run
each: `cargo build --release` here, then `target/release/nagz-hir-spike <checkout> --index --layouts <directory>`, twice.

Not covered:

- A std type with private fields around a workspace type (`Mutex<Mine>`): unknown.
- A generic enum with an associated type of a parameter (`I::Item`) or a pointer to a `?Sized` parameter: unknown.
- An enum that a macro's own definition writes: clippy reports it in the macro, `--index` names it as unknown at the call.
- `enum-variant-size-threshold` in `clippy.toml` isn't read.
- A target whose programs don't run on this machine is an error, not a guess, and exit code 2.
- The simee corpus wasn't run.

## An index of answers, kept up to date (#9)

`--facts <index> build|check|update|verify` keeps what the engine said in a file, so that a change is checked without an engine
(`src/engine/facts.rs`). It has five lints: the two above, and `clippy::clone_on_copy`, `clippy::large_enum_variant` and
`clippy::needless_borrow`, which the warm engine has too. Those are the lints of #9's step 7, and `unwrap_used`.

**`needless_borrow`** (`src/engine/needless_borrow.rs`) is clippy 1.100.1's `dereference.rs`: its states over a chain of `&` and
`*`, by the adjustments that inference recorded, the type that the place is written with and, for a receiver, the traits in scope
and the `impl`s that may give the call another method; and the `ref` in a pattern of what is a reference already. It is on the same
places with the same messages as clippy on these:

- `tests/needless_borrow.rs.txt`, whose marks `tests/facts.rs` asks real clippy about, and clippy's own `needless_borrow_pat.rs` and
  `needless_borrow_false_positive_16200.rs`. On its `needless_borrow.rs` there is one finding more, the second gap below.
- Published crates with findings nobody seeded, in what clippy built of them: 275 findings in 16 crates, none on one side only
  (2026-12-25: bindgen 0.55.1, cbindgen 0.14.6, cssparser 0.27.2, csv 1.1.6, docopt 1.1.1, fancy-regex 0.19.2, fst 0.4.7, gimli
  0.20.0, goblin 0.1.3, handlebars 3.5.5, ignore 0.4.16, lalrpop 0.19.6, rusoto_signature 0.46.0, syntect 4.5.0, tera 1.6.1, toml
  0.5.8; `cargo clippy --all-targets -- --cap-lints warn -Aclippy::all -Wclippy::needless_borrow` against `--facts check`).

What it misses or says too much of:

- A borrow in an array's length that is part of a type (`let x: [u8; { (&y).len() }]`) isn't seen: that is another body for rust-analyzer.
- An `impl` in a function's body for a type and a trait from outside of it isn't seen, so that a borrow that such an `impl` needs is reported.
- Where `explicit_deref_methods` is on, clippy counts a `&` in `Deref::deref(&x)` as that lint's. This has it as a borrow of its own.

- **A fact** is what the engine said of one item: the places where a lint fires, as tokens of the item, before any lint level;
  and the types, traits and functions that its inference met (`reads`) and the names that its bodies call once macros are expanded. Levels are read when it is checked, so an `allow` that
  comes or goes needs no engine.
- **Beside the facts** the index has the outline of every file, from its syntax alone (`facts/outline.rs`): each item with a
  fingerprint of its signature and one of its body, the names that it defines and those that it mentions.
- **`check`** reads the files, parses those whose text changed, and follows the change from the items that differ
  (`facts/change.rs`). Names aren't resolved there: one leads to every item that it may mean, those of its file, of its imports
  and globs, and of the packages that what comes before it in a path can lead to. A type whose text or `impl`s
  change leads to who holds one and to every signature that names it; one that only holds such a type, to who holds it. An `impl`
  for a type that isn't certainly the workspace's (`u8`) leads to every signature with its trait, as no body is known to have met
  such a type. The rest is reported at its place now.
- **What the change reaches** is answered from the text of now where that is enough (`facts/silent.rs`): an item in which no lint
  can fire, whatever its types are, has no finding. Such an item has no `.unwrap()` or `.clone()`, no `&` or `ref`, no
  statement that drops a value, no enum with two variants and a field, and no macro or attribute but std's that write none of
  these. A macro is std's if no other crate's, and none of the workspace, has its name, and nothing in the item is imported under another name (`use a::b as assert;` in a
  body). What is left is unknown: it is named on
  stderr, nothing is said of it and the exit code is 3.
- **`update`** loads the workspace, infers only what the change reaches and keeps the rest. **`verify`** does that, builds a new index
  too and compares them, reads and bytes included.
- **Fail closed.** The key has the spike's own binary, the toolchain, the flags, every `Cargo.toml`, `Cargo.lock`, `.cargo/`,
  `clippy.toml`, what is beside a build script, cargo's configuration and manifests above the root and in `CARGO_HOME`, the
  sources of path dependencies outside of the root, and what every build script told cargo that it reads, wherever that is: files,
  directories and environment variables (`facts/scripts.rs`). A script that said nothing reads all of its package, as for cargo,
  unless it names nothing that can read a file. An index of a workspace
  that wasn't read whole (a missing module, an `include!` that can't be expanded, a crate that rust-analyzer panics on, code under a link to a directory) isn't saved. With another key, a missing or damaged file, or a change that no edge records (inner attributes, a
  build script's or a procedural macro's source, a module that another file now loads or whose file is gone, a `pub use ..::*` that is another or whose path can lead elsewhere now, a call among the items
  of a macro from outside the workspace), `check` says why, reports nothing and exits with 3.

**On real commits.** An index of the first commit, then `check` and `verify` on each next one
(`scripts/facts_replay.py <binary> <clone> <index> <first>..<last> 4`). "Differences" are between the updated index and a new one.
Cloud container, 4 vCPU, 15 GB, 2026-12-25, rust 1.100.1, one run each.

simee, 43f2b87..c8c3bbc, five commits with Rust and one without. The first index took 101 s and has 20 MB; `check` peaked at 0.38
to 0.41 GB. "Reached" is what the change can reach, "left unknown" what of it the text of now doesn't answer:

| commit | `.rs` files | items edited | reached | left unknown | items | `check` | `update` after loading | bodies inferred | differences |
|---|--:|--:|--:|--:|--:|--:|--:|--:|--:|
| 322e877 | 13 | 197 | 41,550 (44.7%) | 29,212 (31.4%) | 92,962 | 4.72 s | 71.5 s | 38,407 | 0 |
| 25b8406 | 1 | 11 | 45 (0.0%) | 29 (0.0%) | 92,973 | 1.42 s | 21.2 s | 33 | 0 |
| 4d832c6 | 13 | 54 | 7,952 (8.5%) | 6,196 (6.7%) | 93,011 | 2.23 s | 35.9 s | 6,712 | 0 |
| f0eeab2 | 0 | 0 | 0 (0.0%) | 0 (0.0%) | 93,011 | 0.99 s | 18.9 s | 0 | 0 |
| 4e5dbd7 | 7 | 56 | 35,828 (38.5%) | 26,302 (28.3%) | 93,061 | 2.86 s | 65.2 s | 34,450 | 0 |
| c8c3bbc | 2 | 4 | 4 (0.0%) | 3 (0.0%) | 93,063 | 1.43 s | 20.7 s | 4 | 0 |

nagz, 911acde..3e52294. The first index took 19 s and has 5 MB; `check` peaked at 0.09 GB. More than half of the items are of the
vendored crates in `patched/`, which no crate of nagz's workspace has and no commit here changes, so the share of nagz's own is higher:

| commit | `.rs` files | items edited | reached | left unknown | items | `check` | `update` after loading | bodies inferred | differences |
|---|--:|--:|--:|--:|--:|--:|--:|--:|--:|
| 1ff91a6 | 3 | 6 | 10 (0.0%) | 8 (0.0%) | 23,115 | 0.31 s | 8.9 s | 9 | 0 |
| 377c4bb | 5 | 7 | 17 (0.1%) | 12 (0.1%) | 23,116 | 0.35 s | 9.3 s | 15 | 0 |
| 018361b | 14 | 80 | 3,574 (15.4%) | 2,073 (8.9%) | 23,169 | 0.74 s | 11.6 s | 2,588 | 0 |
| 0381bdf | 4 | 17 | 3,953 (17.1%) | 2,183 (9.4%) | 23,184 | 0.40 s | 13.3 s | 2,739 | 0 |
| d90e7ae | 3 | 20 | 4,090 (17.6%) | 2,213 (9.5%) | 23,190 | 0.43 s | 12.6 s | 3,411 | 0 |
| 9e8e1f3 | 11 | 25 | 409 (1.8%) | 282 (1.2%) | 23,205 | 0.40 s | 8.1 s | 316 | 0 |
| 39ebdee | 10 | 30 | 3,495 (15.1%) | 2,020 (8.7%) | 23,221 | 0.66 s | 13.9 s | 2,534 | 0 |
| a1bade2 | 0 | 0 | 0 (0.0%) | 0 (0.0%) | 23,221 | 0.22 s | 8.0 s | 0 | 0 |
| 83c263f | 17 | 190 | 4,078 (17.4%) | 2,301 (9.8%) | 23,381 | 0.90 s | 13.2 s | 2,873 | 0 |
| 3e52294 | 13 | 65 | 3,860 (16.5%) | 2,183 (9.3%) | 23,411 | 0.56 s | 11.8 s | 2,904 | 0 |

- **It is exact**: no fact, read or byte differs on any of the 16. An earlier build differed on simee in which packages see which: a
  new example is a crate more without a change of a manifest (`a_new_example_is_a_crate_that_an_update_sees`).
- **`check` is not under a second on simee**: 1.0 s with nothing changed, 1.4 to 4.7 s with a commit. Reading the index and the files is
  most of the first. On nagz it is 0.2 to 0.9 s.
- **The text answers 22 to 36% of what a commit reaches on simee**, 20 to 46% on nagz, and `verify` found no finding in any item that
  it calls clean.
- **How much is known depends on the commit**: 69 to 100% on simee. An edited type or trait that much else holds takes its holders
  along, whether or not their answers change; so does a trait that gains a method, with who calls one of that name where the trait
  can be in scope.
- **`update` takes 19 s and more, with nothing to infer too**: loading comes before it, and every crate's names are resolved again.

**Against clippy**, on simee at the pin seeded with `scripts/seed.py` and then `scripts/seed_items.py` (156 `.clone()`s of what is
copied, 2,847 calls `f(&x)` as `f(&&x)`, and `enum-variant-size-threshold = 16`, as the pin has no finding of these three lints). `check` with no engine against
`cargo clippy --workspace --all-targets -- --cap-lints warn -Wclippy::unwrap_used -Wclippy::needless_borrow`, by (file, line, lint)
(`scripts/facts_compare.py`):

| lint | both | index only | clippy only |
|---|--:|--:|--:|
| `clippy::large_enum_variant` | 207 | 0 | 1 |
| `clippy::clone_on_copy` | 108 | 0 | 0 |
| `clippy::needless_borrow` | 2,359 | 0 | 0 |
| `unused_must_use` | 1,916 | 0 | 0 |
| `clippy::unwrap_used` | 3,882 | 0 | 0 |

The one missed has a field whose layout rust-analyzer can't compute (`aws-lc-rs`). The warm engine gives the same number of findings
(8,827 with their columns and messages) and the same table.

| the five lints on that copy | time | peak RSS |
|---|--:|--:|
| the engine, first pass after loading (`--threads 4`) | 78 s | 6.3 GB |
| `--facts build`, after loading | 171 s | 6.8 GB |
| `--facts check`, nothing changed, 8,827 findings to place | 3.8 s | 0.6 GB |

The engine ran last, with everything in the page cache; the index has also to write down what each answer read.

**What guards it** (`src/engine/facts/props.rs`, `tests/facts.rs`):

- `an_updated_index_is_a_new_one` makes random edits in the workspace of `engine/props.rs`, and `.._after_changes_of_shape` in
  one whose files and modules come and go, with moved items, imports of each scope, derives and sizes. After every edit the index
  of the edit before and the first one of all are brought up to date, and each must be what a new one is: facts, reads and bytes.
  What `check` says must be among what the engine finds.
- `every_single_edit_agrees` and `every_single_change_of_shape_agrees` make each edit of the two alone, there and back.
- What the text answers is held against the engine: after every edit, and in `verify`, no item that `silent.rs` calls clean may have
  a finding, and each finding that `check` doesn't report must be in an item that it names as unknown.
- Each of the rules in `change.rs` was taken out by hand, 11 in all (reads, leaks, names, variants, methods, traits' methods,
  imports, `impl`s, globs, paths, crates' names): one of these tests failed for each (2026-12-24, 60 runs of each random one).
  Leaks, variants and globs passed at first, and got a case of their own. Reviews then found rules that weren't there, first for
  projections and for a type's `const fn`s: each has a case that failed before it.
- 5,290 random edits of the two workspaces found no difference (`NAGZ_HIR_RUNS=700`, 2026-12-25); 11,349 before these rules. With
  the rules for globs and for traits by another name, which came after that and after the tables above, 3,021 did (`NAGZ_HIR_RUNS=400`,
  the same day, another cloud container with 4 vCPU). nagz's ten commits were replayed with them too: as many items unknown on each,
  and no difference. simee's were not. The rules for a `cfg` that changes and for a method that goes with its import came last: 1,506
  random edits (`NAGZ_HIR_RUNS=200`) and nagz's ten commits again, with the same result.
- `given.rs`, `taken.rs` and `calls.rs` there have what a signature or a size takes from an `impl`: its types, its constants and
  the `const fn`s that a length calls, one call in each function so that none hides another.
- `lends.rs` and `borrows.rs` have what `needless_borrow` takes from elsewhere: a parameter's, a field's or an alias's type, and
  what a receiver's call could find instead. They showed rules that weren't there, which the other lints need too. A trait that gains or
  loses a method reaches who calls that name where the trait can be in scope, whether or not it has read the trait: one with an
  `impl` for every type can take part in the choice. So does a trait that a `pub use` brings in, and an import whose path leads
  elsewhere now, by whatever name it has the trait (`pub use Beside as Near`). A private glob whose path goes through such an import
  leaves nothing known where it is in scope, and so does one whose `cfg` changes. A method that goes in the same change as the
  import of its trait counts as the import's. Of two enums with one name, another `cfg` is a change of what every variant's name
  means. And where such a caller returns an `impl Trait`, its own callers are reached. Each was
  taken out again and a test failed (2026-12-25).
- `the_lints_of_items_are_clippys` and `needless_borrow_is_clippys` compare the marks of `tests/item_lints.rs.txt` and
  `tests/needless_borrow.rs.txt`, the index and real clippy.
- `a_file_with_other_line_endings_has_its_findings_in_place`: lalrpop has files with `\r\n`, which rust-analyzer reads as `\n` and
  the index didn't, so that its findings there were some lines off.

**Known gaps:**

- What a build script reads and doesn't tell cargo isn't in the key, as cargo doesn't know it either, nor is what a procedural macro reads.
- A file that cargo's configuration names by `include` isn't in the key, nor a file outside of a path dependency's directory that
  it loads.
- A `macro_rules!` that moves above or below its use, where two have its name, isn't seen as a change.
- `large_enum_variant` misses an enum with a type whose layout rust-analyzer can't compute, as the warm engine does. `--index`
  has them from rustc (#32, above), and the facts could take them from there.
- An item that a change reaches and in which a lint may fire needs `update`: its text alone never says that a lint does fire.
- The rules were found one by one: four reviews each found a shape of code that the random edits didn't have and that kept a
  false fact. Each has a case now. Another is possible, so nothing should gate on the index yet.
- The index is read whole (#35), and a load of the workspace is most of an `update` (#33).

**What it says for #9.** The index with an engine for what it can't answer, not the index alone:

- For what a change doesn't reach the index is as good as the engine, at a twentieth of the memory and with nothing kept warm.
- For the change itself it says little: an edited body is known only where no lint can fire in it, and new code is where new findings are. The warm engine
  answers those in 0.14 to 4.5 s (above). A cold one needs a load and its first queries, 23 s and more here.
- So the index serves as the start of a cold run: `update` infers 0 to 62% of what a new index does. To get under a second on simee, it
  has to be read in place (#35) and the load has to go (#33).
- #158's facts, which rustc writes during the build, need no load and no second type checker. The outlines and the edges here could
  say which of those a change leaves true before the next build.
