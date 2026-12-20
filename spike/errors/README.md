# Spike: compile errors without `cargo check` (tinkworks/rust-build#325, #12)

Reads a workspace with rust-analyzer's crates (`ra_ap_*` 0.0.372, the version `spike/hir` pins) and reports compile
errors for one target and feature set. Compared with `cargo check` on simee at the pin (5a0a56b9c992) and at
real commits that failed. Not part of nagz: its own workspace.

## Recommendation

**Don't build it as a check of its own.** It works, but `cargo check` gives a full answer nearly as fast, and the case it
was meant for is rare:

- An error on another target only: in 334 logs of simee's failed jobs (2026-11-22 to 12-20) there is none. The 14 runs
  with a compile error failed for a reason every target has. One real case was found in git history: code that doesn't
  build for wasm, which the website's build caught after the merge.
- `cargo check --target x86_64-pc-windows-msvc` passes on this Mac for the whole workspace: 52 s cold. For the host,
  after a change to the crate everything uses, it takes 8 s. The spike takes 4 s in a warm process that holds 8 GB for
  each target, and about 25 s otherwise.
- It sees no borrow checking, no lints and few errors about items: 695 of 2,208 seeded errors.

Instead, run `cargo check --target <t>` early for the targets of a repository, wasm included, on a machine that keeps
its target directory. It needs a C cross compiler only for the packages that build C.

**If nagz gets a warm rust-analyzer process anyway** (`spike/hir`, tier 3), add these errors to it: the load is already
paid for, and a target with no C compiler can be read too. Then:

- An error it finds is worth showing at once, as "early", for the codes trusted below. It never passes a change.
- `cargo check` still decides.
- Check an error again in a fresh process before failing anything on it: see "False errors".

### Codes

Trusted: every seeded error of that code was found at rustc's file and line, or all but the number given.

E0004, E0005, E0023, E0057, E0061, E0063, E0107, E0117, E0121, E0277 (5 of 191 not), E0282, E0308, E0369, E0407,
E0425, E0428, E0432, E0433 (1 of 70 not), E0559, E0560, E0583, E0599 (1 of 94 not), E0600, E0603, E0605, E0609, E0614,
E0616, E0618, E0624, E0728, an unknown macro. Few seeds: E0405 (6), E0133 (3 of 4), E0761 (one real case).
E0267 is found but called E0268.

E0282 is trusted only where the function has no other error.

Not seen at all:

- Borrow checking: E0373, E0381, E0382, E0384, E0499, E0502, E0505, E0506, E0507, E0515, E0594, E0596, E0597, E0716.
  This rust-analyzer has no diagnostic for any of them.
- Items and traits: E0038, E0050, E0072, E0106, E0119 (13 of 43 show as another error on the line), E0204, E0392, and
  E0046 when the missing method is `drop`.
- E0277 inside what a derive writes, E0080, lifetimes, lints that are denied, link errors.

## Seeded errors

2,651 seeds in 10 runs; rustc reported 2,208 errors (an error is a code, a file and a line).

| code | rustc | same line and code | same line, other code | same expression, other line | missed |
|---|--:|--:|--:|--:|--:|
| E0277 | 191 | 186 | 1 | 1 | 3 |
| E0308 | 152 | 151 | 1 | 0 | 0 |
| E0425 | 134 | 134 | 0 | 0 | 0 |
| E0599 | 94 | 93 | 0 | 0 | 1 |
| E0433 | 70 | 69 | 0 | 0 | 1 |
| E0061, E0369 | 59 each | 59 each | 0 | 0 | 0 |
| E0603 | 51 | 51 | 0 | 0 | 0 |
| E0046 | 44 | 32 | 0 | 1 | 11 |
| E0432, E0428, E0063, E0005 | 30 each | 30 each | 0 | 0 | 0 |
| E0267 | 30 | 0 | 30 | 0 | 0 |
| E0728, E0614, E0057, E0107, E0600 | 29 each | 29 each | 0 | 0 | 0 |
| E0618, E0616, E0609, unknown macro | 28 each | 28 each | 0 | 0 | 0 |
| E0282, E0004 | 27 each | 27 each | 0 | 0 | 0 |
| E0117, E0121 | 25 each | 25 each | 0 | 0 | 0 |
| E0624 | 24 | 24 | 0 | 0 | 0 |
| E0583, E0605 | 23 each | 23 each | 0 | 0 | 0 |
| E0407, E0023 | 22 each | 22 each | 0 | 0 | 0 |
| E0560 | 21 | 21 | 0 | 0 | 0 |
| E0559 | 7 | 7 | 0 | 0 | 0 |
| E0405 | 6 | 6 | 0 | 0 | 0 |
| E0133 | 4 | 3 | 0 | 0 | 1 |
| E0119 | 43 | 0 | 13 | 0 | 30 |
| borrow checking, 14 codes | 457 | 0 | 0 | 0 | 457 |
| E0038, E0050, E0072, E0080, E0106, E0204, E0392 | 191 | 0 | 0 | 0 | 191 |
| all | 2,208 | 1,466 | 45 | 2 | 695 |

Seven of these codes come from checks written for the spike, not from rust-analyzer, which is silent on them: an unknown
type, trait or module in a path (E0425, E0405, E0433), a private item (E0603), a name defined twice (E0428, E0761) and
an operator its operands don't have (E0369). They are in `src/paths.rs` and `src/more.rs`.

How the seeds stay independent (`src/bin/seed.rs`, `scripts/compare.py`):

- At most one seed in a function or item, with names of its own.
- Five phases, because rustc stops early: unknown macros and imports; names; types; items; borrows. An error of one
  phase would hide those of the next.
- Two sets of packages. In a set no package uses another, so a failed one never keeps rustc from checking the rest.
- Places are chosen by syntax alone, from simee's own code: a name, argument, field, arm or `clone()` changed or removed.
  Codes such a change doesn't give come from a snippet put into a real function. The snippets are simple: for those codes
  the table shows that the check exists, not that it finds every form.

## False errors

The clean tree has none from rustc. The spike reports **2 in 64,495 bodies, both false, on every target**:
`crates/sim-api/src/record/tests.rs:405` and `:406`, E0308, "expected u64, found Value", for a `u64` compared with a
`serde_json::Value`. It depends on what the same process checked before: with only `simee-api` checked, or only the
crates that use `sim-core`, both are gone. With one thread they stay, so it isn't a race. The cause in rust-analyzer
isn't known. So an error can be wrong in a long-lived process, and a second look in a fresh one removes these two.

Beside a real error there are more: 41 reports in the phases after `expansion`, all in a file with a seed, and most in the
function the seed is in (a type left unknown, or the field a misspelled one leaves missing). An unresolved import or
module gives many (390 in two runs), where rustc stops. A tool should show only those errors then.

## What it says about what it didn't check

There is no "no errors" answer. The best result is "found nothing in what was checked", exit code 3, with:

- each body with an expression of unknown type: 140 of 64,495 on the clean tree. These are `objc2`'s `msg_send!` and
  `include_bytes!`;
- each build script or proc macro that failed, and each crate whose required features are off;
- code with `cfg(not(test))`: rust-analyzer reads a library once, with `cfg(test)` on. `--no-test` reads the other half;
- the classes it never checks, in every answer.

Exit code 1 is errors, 4 is that no crate was checked, 2 is that the workspace, its dependencies or the standard library
didn't load.

Without the proc macros (`--no-build-scripts`), `simee-core` gets 556 macros reported as not checked, and 207 false
errors: types without their derives. So when a proc macro failed to load, no E0277 counts.

Known holes it does *not* report: a file that two crates include is read for the first one only, as far as names in paths
go; dependencies' features are unified with those of dev-dependencies; and an unknown name inside a macro call's arguments
shows as a body that wasn't checked, not as an error.

## Another target from this Mac

Loading with the target's `cfg` is enough for the types. Build scripts matter less than expected:

| target | build scripts that failed | false errors | bodies, not checked |
|---|---|--:|--:|
| x86_64-pc-windows-msvc, no C compiler for it | `aws-lc-sys`, `blake3` | 2 (the same) | 57,055, 22 |
| x86_64-pc-windows-msvc, with one | none | 2 (the same) | 57,055, 22 |
| x86_64-unknown-linux-gnu, no C compiler for it | `aws-lc-sys` | 2 (the same) | 61,600, 27 |

- Build scripts and proc macros run on the host, with the target in `TARGET`. Those that compile C fail with no cross
  compiler; their Rust code is still read. Only a script that writes Rust code or sets a `cfg` would leave a hole: there
  it would be reported as not checked.
- The standard library is read from `rust-src`, so the spike doesn't need the target installed. `cargo check` does.
- `cargo check` for Windows needs a C compiler and the Windows SDK's headers: LLVM's `clang-cl` and `llvm-lib`, with the
  headers `cargo xwin` unpacks, set through `CC_x86_64_pc_windows_msvc`, `AR_…` and `CFLAGS_…`. Then it passes.
- `cargo check` for Linux fails here only at `aws-lc-sys` (no Linux headers), which with `--no-default-features` only
  `sim-aap`'s tests use. The other crates are checked.

Seeds in code only that target has (`emu-whpx`, `emu-kvm`, `emu-vmm/src/hv`), 10 runs each:

| target | rustc | same line and code | same line, other code | another line | missed |
|---|--:|--:|--:|--:|--:|
| x86_64-pc-windows-msvc | 300 | 149 | 7 | 1 | 143 |
| x86_64-unknown-linux-gnu (`--no-default-features`) | 139 | 81 | 2 | 0 | 56 |

The misses are the classes from above (borrow checking, items, derives) and, on Windows, 46 times E0170: an import that
failed leaves the names in a `match` as new variables. Every other code was found each time.

## Real failures

simee's failed runs of `ci.yml`, 2026-11-22 to 2026-12-20: 828. 334 logs of failed jobs read (the jobs for Linux, macOS,
Windows and lints; not all of them), 14 runs with an `error[E…]`:

- 9: the same array length in `xtask` (E0308), red on every target. 1: a module defined twice (E0428, E0761), the same.
- 4: `desktop/` (E0425, E0063, E0433, E0308 and E0369). Three also failed in its Windows job; the fourth is in code every
  target has, in a run without that job.
- None on another target only. The Windows jobs failed for other reasons: a C build script and a `dead_code` lint.

Eight commits checked again, both tools on the same tree:

| commit | what | rustc | found | missed | more |
|---|---|--:|--:|--:|--:|
| 2113c22a, wasm32-unknown-unknown | a Unix-only module, on wasm only (the library's own 2 errors; 27 more in its tests) | 29 | 28 | 1 | 3 |
| 3c70e5b9 | array length in `xtask` | 1 | 1 | 0 | 0 |
| c6ecee4b | array length in `xtask` | 1 | 1 | 0 | 0 |
| e7ed99d7 | `broker` defined twice | 3 | 3 | 0 | 52 |
| b3b2e1f7 | functions moved to another file | 25 | 25 | 0 | 0 |
| 3a36c98b | a new field | 1 | 1 | 0 | 0 |
| c10b72e2 | a module moved to another crate | 1 | 1, as E0432 | 0 | 3 |
| 368d9d5e | `Option` fields used as numbers | 4 | 4 | 0 | 0 |

The wasm case is what the spike was asked for, and it finds both errors. The miss is a path
inside a macro call's arguments, in a body reported as not checked. The 52 follow from the duplicate.

## Time and memory

Owner's Mac (M3 Max, 16 cores, 128 GB), 2026-12-20, rust 1.99.1, simee at the pin. Not a quiet host (CI runners were on
it), one run each, so not a benchmark. The spike with 6 threads, cargo with 6 jobs.

| | spike | `cargo check --workspace --all-targets` |
|---|--:|--:|
| nothing built | 31 s (16 threads), 9 s of it build scripts and proc macros | 52 s |
| build scripts built, a new process | 24 to 27 s | 0.3 s, nothing changed |
| a body in `sim-core/src/backoff.rs`, the crate and all that use it (94 crates) | 3.9 to 4.1 s warm, 34 s new process | 8.1 s |
| the same, only `simee-core` | 1.0 s warm | |
| a signature in that file | 4.5 to 5.3 s warm; 9 errors | 4.8 s; the same 9, then stops |
| a file of the command line app, which nothing uses | 0.6 s warm, 13 s new process | 7.6 s |
| peak memory | 8.2 GB; 3.7 GB for `simee-core` alone | 1.7 GB for the largest process |
| on disk | 178 MB | 1.9 GB |
| Windows, build scripts built | 22 s, 7.3 GB | 52 s cold, 6.2 s after a change in `backoff.rs` |

Two things hold it back: the whole database stays in memory for each target, and a new process starts from nothing,
because rust-analyzer keeps nothing on disk.

## Reproduce

```bash
cargo build --release
target/release/nagz-errors-spike <simee> [--target T] [--features a,b] [--package P]... [--changed FILE]... [--json]
target/release/nagz-errors-spike <simee> --edit crates/sim-core/src/backoff.rs=<edited copy> --times 3
scripts/compare.py seed <clean simee clone> <out> <cargo's target dir> target/release [<target> [<cargo flag>...]]
scripts/compare.py table <out> [-v]
```

`compare.py seed` changes the clone and puts it back with `git checkout`. For Windows, set the variables above first.
Linux ran with `--no-default-features`.

## Not done

- Every other failed log: only those 334 were read, so "none on another target only" is a sample.
- The cause of the two false errors.
- Own checks for E0050, E0106, E0119 and E0392, which need no borrow checker and look cheap.
- Seeds on a feature set other than the default and `--no-default-features`.
- Code inside macro calls for names in paths.
