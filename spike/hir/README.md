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
version. An edit inside one function's body keeps the database when nothing else can see it; any other edit makes a new
one and lints the edited crate and those that use it again (`src/engine/reach.rs`). Owner's Mac (M3 Max, 16 cores, 128
GB), 2026-12-20, rust 1.100.1, the seeded simee (170 crates, 64,459 bodies), one run each, the 1-minute load below 16 at
the start but not quiet. Its findings and clippy's on that Mac are on the same 5,943 (file, line, lint), none on one
side only: 3,953 `unwrap_used`, 1,990 `unused_must_use`, more than the 5,798 below because macOS compiles other files.
The engine prints 6,244 findings; a second one on a line, columns and messages are not compared with clippy. The Linux
run was not repeated.

| | first version | stale engine, 1 thread | engine, 1 thread | stale engine, 6 threads | engine, 6 threads |
|---|--:|--:|--:|--:|--:|
| first pass, after loading | 55 to 62 s | 82 to 88 s | 74 s | 20 to 22 s | 20 to 27 s |
| a statement added in a body of `sim-core/src/backoff.rs`, the whole answer again | 16 to 18 s | 0.6 to 0.9 s | 0.3 s | 0.1 to 0.4 s | 0.04 to 0.2 s |
| a function added there, the whole answer again | 26 to 27 s | 17 to 26 s | 70 s | 3.7 to 3.8 s | 21 to 31 s |
| peak RSS | 7.9 GB | 7.7 GB | 8.6 GB | 7.8 GB | 10.3 GB after 3 new databases |

The engine's columns are from e4957e0. The version after it, which asks every crate again, took on 6 threads 20.9 s for the
first pass, 0.26 and 0.13 s for the statement, 21.4 and 20.6 s for the function, and 9.1 GB, with the 1-minute load at 6.7
at the start; e4957e0 ten minutes earlier, at 9.4: 27.4 s, 0.26 and 0.06 s, 25.5 and 21.7 s, 9.2 GB. So asking every
crate again costs about 0.07 s, and the rest of the difference is the host. It sees 64,495 bodies, 36 more, in files that
two packages share; the findings are the same 6,244.

"Stale engine" is the one before the fix below (00c75b4). It kept its database after every edit, and could be wrong.
The fix leaves the first pass's work as it was; what differs there is the host.

Reproduce, with `RUSTUP_TOOLCHAIN=1.100.1` and `F=crates/sim-core/src/backoff.rs`:
`/usr/bin/time -l target/release/nagz-hir-spike <seeded simee> --threads 6 --edit $F --body --edit $F`; on one thread with
`--times 1`. The first version is `main.rs` at d783a5c.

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

**So the engine doesn't rely on those dependencies.** A lost one does no harm while what it was on keeps its value. The
database is kept only for an edit between the braces of one function that changes nothing the solver can read: the rest
of the file parses to the same tree with the same item ids, the body declares no item, the function isn't `const`, no
procedural or `macro_rules` macro is around it, no macro reads the file and no function's body has it as a module, and
what its `impl Trait` or its future stands for is the same type. `src/engine/reach.rs` checks each of these before and
after the edit and is the place to read the argument. Who else has the file is read from rust-analyzer's own tables, the
macro calls it expanded and the modules it found, not from the text: `include!(concat!(..))`, a macro around `include!`
and `#[cfg_attr(all(), path = "..")]` hide the name from any search. After an edit that keeps the database every body of
every crate is asked again, and salsa knows that nearly all are unchanged. Everything else gets a new database, with the
old one's files, crates and procedural macros. A crate that doesn't use the edited one, directly or not, keeps its
findings.

**What that costs.** A new signature, item, import, attribute or comment outside a body costs a pass, where the stale
engine took 0.2 to 5 s: 22 to 40 s in `sim-core`, which nearly all of simee uses, and 14 s for a crate that 14,937
bodies use (6 threads, the hand edits below, the load at 6.3 at the start). In simee 121 of some 50,000 functions are `const fn` and none is async, so
most edits in a body are fast there. In async code a body under `#[tokio::test]`, `#[tokio::main]`, `#[instrument]` or `#[async_trait]` is not.

**Memory grows.** Each new database left 0.2 to 0.9 GB behind (9 to 10.7 GB after 5), most likely rust-analyzer's table
of types, which is per process; the call that cleans it up is `unsafe`. A process that stays needs a limit and a
restart.

**What is tested.** `src/engine/props.rs` (tear) edits a workspace of two crates at random (bodies, signatures, impls,
associated types, imports, macros, attributes, constants, futures and `impl Trait` checked for `Send`, broken code) and
compares with a new database after every edit. On 2026-12-20, same Mac, `NAGZ_HIR_RUNS=4000 cargo test --release --
--nocapture a_recheck` made 39,646 edits in two runs, of which 16,719 changed the findings, 2,865 of them on a kept
database, with no difference.
Three slots are in bodies that others can see into: a hidden type, a `const fn`'s value and an impl in a body, each read
by a function whose dependency on it rust-analyzer loses. With the check for any of the three taken out of `reach.rs`, the
property fails within its usual 100 cases. It also passes without the checks of the tree outside the body, the items' ids,
a constant in a hidden type, a closure's arguments and the count of functions per module, so it says nothing about those
five: they are caution, and of them only the closure's arguments have a test that fails. Twenty pairs of texts, there and
back, check which edits keep the database, and ten ways to have a file in a second crate check that it is linted there
again. On simee, six edits in a row (a body, a signature, a `use`, a macro, a method's return type and `#[must_use]`, a
crate-wide `allow`) each gave what a new process gives.

**What isn't proven.** That nothing else of a body reaches the solver is read from rust-analyzer's source at 0.0.372,
not proven by a machine: its `coroutine_hidden_types` is empty, and when a version fills it in, what a future holds
across an `await` counts too. Read that again with every bump. Known and not handled: a constant that calls a function
that isn't `const` (doesn't compile, or needs nightly's const traits), and a module declared inside a signature
(`[u8; { #[path = ".."] mod m; 1 }]`), which isn't seen to have its file. Proc macro libraries and build scripts' output
are as they were at the load.

**A file two crates have**, as a module or by `include!`, is linted in each (`a_file_two_crates_include_is_linted_in_both`:
the same call is an `Option` in one crate and a `Result` in the other). The first version gave the first crate's answer
only. Two packages can share one too: rust-analyzer gives each package a source root and follows no path out of it, so
the engine puts the workspace's packages into one (`a_file_of_another_package_is_linted_in_both`). A file outside every
package of the workspace still isn't found, and what is in it is not linted.

**What an edit can leave stale** is written at the top of `reach.rs`: which files a kept answer depends on, and where each
way of reading one is remembered across a new database (`a_kept_answer_still_knows_the_file_it_read`, and the random
test, whose workspace has a file that one crate reads by `include!` and another has as a module).

**Known gaps:**

- A file outside every package (`shared/part.rs` in a virtual workspace) isn't linted, and an edit to it isn't known to
  reach the crates that read it.
- An `include!` of a file whose name doesn't end in `.rs` isn't linted, and an edit to it isn't known to reach the crates
  that read it.
- `#[allow(unused_must_use)] #[cfg_attr(test, warn(unused_must_use))]` outside test-only code gives nothing.
- `#[allow(..)] m! { .. }` on an item macro call silences what is inside, although rustc ignores it there.
- An `allow` inside a macro call's arguments isn't seen.
- A procedural macro that reads a source file itself isn't known to depend on it.

**A panic in rust-analyzer** costs the bodies it is in, not the run. Functions whose hidden types need each other, which
rustc rejects, do it. Each such body is named on stderr and the exit code is 3. Whether rust-analyzer panics on that code
depends on which function it meets first, so after an edit that kept the database it can lint what a new process can't. A
stack overflow still ends the process.

**What is left of the first pass**, by the innermost part of each sample on one thread: inference 36%, macro expansion
21%, the trait solver 21%, impl tables, signatures and attributes 6%, lowering bodies 6%, salsa 4%, parsing 4%, name
resolution 2%. Loading is 0.6 to 1.3 s with build scripts already run. Nearly all of it is computing types once, so it
shrinks with threads and not with a better lint, and another lint on the same types should add only its own walk (not measured).

- A process kept warm pays it once, and again for an edit outside a body. It holds 8 to 11 GB meanwhile.
- A saved state of the database isn't available: salsa can persist queries, but rust-analyzer's types don't implement
  it. Saved findings per crate, keyed by the files of the crate and its dependencies, would skip unchanged crates in a
  cold run; an edit in `sim-core` would still lint nearly everything.

**To ship in nagz**, beyond this:

- A process that stays alive, with a limit on memory. A cold run on 6 threads takes 20 to 27 s, not under a second.
- New and deleted files, `Cargo.toml`, features and build script output. `Engine::change` only takes new text for files
  it knows; the rest needs a load, and only reloading the whole workspace exists.
- The solver cache fixed in rust-analyzer, so that an edit outside a body costs what the edit reaches and not a pass.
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
