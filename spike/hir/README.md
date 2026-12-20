# Tier 3 spike: type-level lints on `ra_ap_hir` (#3)

Two lints that need types, written on rust-analyzer's `ra_ap_hir` 0.0.372 and run against real clippy on simee:

- `clippy::unwrap_used`: `.unwrap()` on an `Option` or a `Result` and `.unwrap_err()` on a `Result`, method or path
  call, as clippy 1.100.1's `unwrap_expect_used.rs` (inherent methods only; not when the `Result`'s other side is
  uninhabited; not in what a macro's own definition produces, but inside a macro call's arguments, `assert!(x.unwrap())`).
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

## Time and memory

Cloud container, 4 vCPU, 15 GB, 2026-12-19, rust 1.100.1; the spike in release, one thread for the lint pass.

| | spike (`ra_ap_hir`) | clippy |
|---|--:|--:|
| load the workspace (`cargo metadata`, build script outputs cached) | 0.7 to 11.6 s | |
| first pass, every file (1,632) | 92 to 100 s | 57 to 62 s, dependencies already checked (`-j 3`) |
| the same pass again, nothing changed | 4.8 to 7.5 s | 0.5 s (cargo's fingerprints) |
| a change inside a function body in `sim-core/src/backoff.rs`: the edited file | 0.06 to 0.19 s | |
| the same change: every file again | 38 to 41 s | 57 to 62 s (`sim-core` and every crate that uses it) |
| an added function in the same file: the edited file / every file | 3.2 to 4.0 s / 52 to 57 s | |
| peak RSS | 6.3 GB | |

Reproduce: `cargo build --release` here, then with `RUSTUP_TOOLCHAIN=1.100.1`,
`target/release/nagz-hir-spike <simee checkout> [--edit <file> --times N [--body]]` (findings on stdout in nagz's
format, phases on stderr).

## What this says

- Types from `ra_ap_hir` matched rustc on every one of 5,798 findings: on this corpus the fidelity risk is not
  inference, it is the rules around it (spans, macros, lint levels), and those are ordinary code.
- A cold run is slower than clippy and takes 6.3 GB, so tier 3 is no per-check CLI. Its win is a warm process: 0.1 s
  for an edited file against clippy's minute.
- A new revision costs 40 s for a full pass even when only a body changed. A warm process lints the changed files and
  only then the files that could see a changed signature; why salsa re-verifies that much is not yet known.
- A file two crates include (`#[path]`) is analyzed in one crate's context (Semantics picks the first). It made no
  difference here; a real tier 3 walks each crate's bodies instead.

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
database between runs. Before that: run the first pass on every core (database snapshots per thread), find the
40 s re-verification, and walk bodies per crate. Leaving these lints to real clippy (tinkworks/mek#341) stays the
fallback while a lint is not at parity.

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
