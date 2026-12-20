# nagz

A standalone Rust linter that matches clippy's findings, on rust-analyzer's parser. This is its first tier: the
lints that need a parse and nothing else, 82 of clippy's and rustc's, with a content-hash cache. Design, tiers and the
measurements behind them: [docs/nagz.md in tinkworks/mek](https://github.com/tinkworks/mek/blob/main/docs/nagz.md).

The owner's decision (tinkworks/mek#363): keep iterating until nagz matches clippy, and trade no coverage for
speed. So every change is measured against clippy.

## Install

Each release has binaries for `x86_64-unknown-linux-musl`, `aarch64-unknown-linux-musl` and `aarch64-apple-darwin`
on its [GitHub release](https://github.com/tinkworks/nagz/releases), named `nagz-<target>-v<version>.tar.gz` with a
`.sha256` beside each, which `cargo binstall nagz` finds. A tinkworks repository pins it like repo-rules: a
`nagz` line in `ci/tools.txt` and its SHA-256s, fetched by `scripts/pinned-binary.sh tinkworks/nagz`.
From source: `cargo install --locked --git https://github.com/tinkworks/nagz`.

## Use

```bash
nagz <root> [--cache FILE] [--threads N]   # lints every .rs under root at the levels of its Cargo.toml
nagz <root> --base <rev>                   # only the findings the working tree's change adds since merge-base(rev, HEAD)
nagz <root> --force-warn clippy::todo      # every place the lint fires, allowed or not (repeatable)
nagz <root> -D warnings                    # what is at warn is at deny, as `cargo clippy -- -D warnings` has it
```

In CI, pass `-D warnings`: without it a finding at warn is printed and the exit code is 0. It goes with `--base` too.

Exit codes: 0 nothing at deny, 1 a finding at deny, 2 a bad argument (a root that isn't a directory or has no Rust file
is one), 3 git couldn't answer (not a checkout, an unknown revision), 4 nothing at deny, but a file wasn't checked, or not
in every way that its crates have it: stderr names it.

### Use it in a repository

The goal is nagz in place of clippy in every tinkworks repository and in simee. It isn't there yet: it ports 82 lints,
so today it runs beside the clippy step, and **removing that step would lose checks**. What clippy's step does that
nagz doesn't:

- Every other lint. In the failed CI runs that GitHub still had on 2026-12-20 (the last 200 of each repository below),
  no clippy step failed on a lint nagz ports. They failed on `cognitive_complexity`, `map_unwrap_or`,
  `disallowed_methods` and `useless_concat`, or on one of the next line's.
- rustc's own warnings, which `-D warnings` denies in that step: `dead_code`, `unused_*`, `deprecated` and the rest.
- Compiling: every feature set, the examples, and the code for another target (`clippy --target` for macOS and Windows).
  nagz reads that code whatever its `cfg`, but doesn't check that it compiles.

And what to know of nagz itself before it gates anything:

- A finding at `warn` exits 0 without `-D warnings`, which the steps below pass.
- It reports code under a `cfg` that is off, which clippy skips.
- It doesn't expand macros. One with the name of one of std's is taken for std's when another crate gives it, by
  `#[macro_use]`. When a file of a crate defines one that others may call, nagz takes no call of that name in
  the crate for std's, unless it is written `std::`, and none in the whole package when its library exports the macro:
  it can miss a finding there, and gives no false one.
- A `cfg_attr` that depends on a feature or a target sets no level.
- Like cargo, it leaves a nested workspace alone: run it once for each (`nagz desktop`).

From git, at a pinned commit. This builds nagz, which needs Rust 1.100 or newer:

```yaml
- name: nagz
  run: |
    cargo install --locked --git https://github.com/tinkworks/nagz --rev <commit> --root "$RUNNER_TEMP/nagz"
    "$RUNNER_TEMP/nagz/bin/nagz" . -D warnings
```

From a release, once there is one (#18), in a repository that has `scripts/pinned-binary.sh`, with a `nagz` line in
`ci/tools.txt` and its SHA-256s in `ci/tools.sha256`. This builds nothing:

```yaml
- name: nagz
  run: |
    nagz=$(scripts/pinned-binary.sh tinkworks/nagz)
    "$nagz" . -D warnings
```

### A change against its base

`--base` lints, on both sides, only the files the change can reach: the files it changed, every file under a changed
`Cargo.toml` or `clippy.toml` or in the package of a changed crate root, and every file in and below the directory of
a changed file whose `mod`s or inner attributes changed (the whole package when its `mod`s have a `#[path]`), with the files
that those load, however many `#[path]`s away. Symlinked
files are skipped on both sides, as in a full run, and a base file git can't give is an error (exit 3). The base side is read from git's
object store, the head side is the working tree with untracked files. Findings are counted by lint, file and item path
(`impl Foo::bar`), not by line, so a finding that an edit above it moved isn't new; a finding is printed when its
count under that key rose. A renamed file is a deleted one and a new one. `lint_change` does the same on any two
`Files`, such as `Memory` for a caller holding the change's texts. A property test (`tests/change.rs`) checks that it
equals a full run on the head minus a full run on the base, over random workspaces and edits. It doesn't when a crate of
another package, which the change doesn't reach, loads a changed file by a `#[path]`: `--base` doesn't look for such a crate.

Three of this tier's lints need their file's whole crate: `missing_safety_doc` (does the crate export the function?),
`duplicate_mod` (is the file loaded twice?) and `single_component_path_imports`, which clippy doesn't look for in a
`pub` module. On a change the first two run on every file of the packages it reaches, and a
finding it adds in an unchanged file is printed too. A changed file that isn't Rust, such as one a
`#[doc = include_str!(..)]` names, reaches nothing. The other lints read only their own file; the type tiers will add
the files that use a changed item.

Run on 2026-12-19, Apple M3 Max, 16 cores and 128 GB, busy with other builds (load average 14 to 19), release build, on
simee at the pin (`scoreboard/simee.pin`, 1,632 linted files) with one function added to a file, three runs each:

| command | wall time |
|---|--:|
| `nagz .` (every file, no cache) | 0.44 to 0.52 s |
| `nagz . --base HEAD`, function added to `crates/emu-vmm/src/vfio_user.rs` (132 `.rs` in its package) | 0.33 to 0.69 s |
| `nagz . --base HEAD`, function added to `crates/sim-api/src/methods.rs` (241 `.rs` in its package) | 0.29 to 0.55 s |

Each `--base` run printed one finding, the `unwrap_used` the function added, and linted one file on each side. Most of the time is
git listing the two trees and the untracked files, and reading the package for its module tree.

## Property tests

`tests/props` runs [tear](https://github.com/anomalyco/tear) (`tear-pbt`, a dev-dependency pinned by commit: it isn't on
crates.io) over generated crates. A crate is one package or two in a workspace, with a library and up to three more
targets (a bin, an integration test, an example), editions 2018, 2021 and 2024, a `[lints]` table (or the workspace's) with
groups and priorities, a `clippy.toml`, and modules that are inline, files, `mod.rs`, `#[path]`, nested, or loaded twice, with
glob and named imports, `cfg` and `cfg_attr`, lint attributes at every level, macros and tests, holding code that triggers or
nearly triggers 13 of the 82 ported lints (`byte_char_slices`, `dbg_macro`, `duplicate_mod`, `missing_safety_doc`, `needless_bool`,
`needless_range_loop`, `needless_return`, `redundant_field_names`, `todo`, `too_many_arguments`, `type_complexity`, `unsafe_code`
and `unwrap_used`); the other 69 are not generated. A failure is shrunk to the fewest modules, items and attributes and printed with the crate
and a `PBT_REPLAY=tpbt2_...` line.

- **Against clippy** (`vs_clippy`): nagz and the pinned toolchain's `cargo clippy --all-targets` run on the same crate (many modules
  in one, so that clippy's start-up is paid once) and must give the same findings by lint, file and line. A crate that doesn't
  compile fails as a generator error. A difference passes only where an entry of `KNOWN` (the gaps of `Lint::gap` and the
  differences filed in #42) tags its line, excuses its lint and its direction (nagz silent, or nagz extra); every other
  difference fails. The smallest crate of each entry is pinned with the findings clippy and nagz give on it, and an entry
  whose difference is gone fails the test, so the list only shrinks.
- **Without clippy** (`no_clippy`): the same findings with the cache cold, warm, read back from its bytes, warm after an edit and
  off (the library, then the binary with `--cache`); with 1, 2, 5 and 16 threads; from disk and from `Memory`; no panic, and every
  file answered, on a crate with a fragment put in or cut short, on any text and on bytes that aren't text; and the time of 14
  shapes (nested and chained globs, nested modules, long method and operator chains, nested blocks, parens and types, many
  functions, modules and attributes) at four times the size within 40 times, which a factorial lookup fails.

```bash
cargo nextest run --test props                                   # a pull request: fixed seed, few cases
NAGZ_PROPS=weekly cargo nextest run --test props --profile ci    # the weekly run: many cases, a random seed
PBT_REPLAY=tpbt2_... cargo test --test props <name>              # replay a failure
```

Run on 2026-12-20 on a 4 vCPU, 3 GB VM (Intel Xeon @ 2.20GHz), `cargo test --profile ci --test props`: the seven tests (six
properties and the pinned crates) take 5.6 s (8 crates against clippy, 6 to 40 cases of each of the others) and the tear crates
and the test build 7 s more (the build as of the first commit). With `NAGZ_PROPS=weekly` (1,000 crates against clippy, 400 to
4,000 cases of each of the others, one test at a time) the six properties took 684 s, at the first commit.

## The parity scoreboard

```bash
python3 -I scripts/scoreboard.py fixtures --check            # the fixtures: what CI runs on every pull request
python3 -I scripts/scoreboard.py corpus --all --check        # real repositories at their pins: weekly (scoreboard.yml)
python3 -I scripts/scoreboard.py corpus mek tot              # some of them, by hand
python3 -I scripts/scoreboard.py replay /path/to/clone --prs  # recall on the findings commits had to fix, weekly
```

It runs real clippy (the toolchain in `rust-toolchain.toml`, the same lint levels) and nagz over one corpus and
prints, per lint, the findings both give, the findings only nagz gives (false positives) and the findings only
clippy gives (false negatives). A finding is a file, a line and a lint. It writes `target/scoreboard/<corpus>.json`
and `<corpus>.md`. Two findings of one lint on one line count once.

- **Fixtures** (`fixtures/`): each file marks, with `//~ lint`, where real clippy fires (`//~^^ lint` marks the line
  two above, for a lint whose span a comment would break). The run fails if clippy doesn't fire at a mark. Clippy
  findings that no mark names are counted as clippy-only. A directory beside a fixture, with its name, holds the files
  it loads. `scoreboard/fixtures.json` is the last accepted result:
  CI fails when a lint that was at parity with clippy no longer is.
- **Corpora** (`corpus`): real public repositories, a file each. `scoreboard/<name>.pin` has the commit and the
  repository, then a line for each clippy run of the repository's own CI, `<workspace directory>: <arguments>`. Each is
  fetched and compared twice: at its own lint levels, and with every ported lint forced to warn at every site, allowed
  or not, in the files clippy compiled. Repositories allow or have fixed most sites, so the second is where a miss
  shows. `scoreboard/<name>.json` is the last accepted result, with the sites where the two disagree. `--check` fails
  on a new one, or when fewer findings agree; `--update` records a result. The record is for one kind of host, since a
  `cfg` differs between them: these are from an Apple silicon Mac, as the weekly job's runner is.
  To add a repository, write its `.pin` and run `corpus <name> --update`. After porting a lint, run
  `corpus --all --update`: until then `--check` names the lint and doesn't check it.
  The lints clippy reports on simee have a seeded fixture each (`fixtures/seeded/`), so false negatives can be counted
  on a tree that has no other defect.

- **Replay** (`replay`): the findings that mattered. It finds the commits that removed a clippy finding their
  parent had (on main, and with `--prs` on every pull request's commits, up to the pin's date), runs
  `nagz --base` on the parent against where its change starts, and counts per lint the fixed findings, those nagz
  caught, those it missed and what it added that clippy didn't. Clippy runs only on the packages the commit changed,
  and its answers are kept by tree in `target/scoreboard/replay-cache.json`. The weekly run fails when a lint's recall
  falls below `scoreboard/simee-replay.json`. simee's main is squash-merged behind its own clippy check, so its fixes
  are almost all on pull requests (#12). The report (`<target directory>/scoreboard/simee-replay.md`) lists, per lint,
  how many real findings the replay saw, how many nagz found, and under "Missed" the lints missed most often, each with
  up to three examples (file, line, the line's text, the fix commit): the list to choose the next lints to port from.
  Commits it couldn't check (clippy or nagz failed, no base, no package) are named with their reason under "Skipped", and
  "Nothing was missed" is said only when none was skipped; a replay that checked nothing exits non-zero.
  The replay is a manual command and the weekly job, never a pull request's check: cold it builds simee's dependencies.
  Its candidates are fixed by `scoreboard/simee.pin`'s commit date, so a rerun sees the same commits.

The scripts write under cargo's target directory (`CARGO_TARGET_DIR`, a cargo config's `build.target-dir`, or `target/`),
where they also look for `debug/nagz`. `python3 -I scripts/test_scoreboard.py` tests the script's own logic; CI runs it.

Known limits of the numbers: clippy sees one `cfg` set, and nagz sees every file and evaluates no `cfg`.

Lint levels stack as rustc's do (`fixtures/levels.rs.txt`): `Cargo.toml`'s `[lints]` (group names such as
`restriction` included, in `priority` order), then the crate root's inner attributes, the `mod`s above the file
(the module tree, `src/modtree.rs`), the file's own and each item's. The innermost `allow`, `expect`, `warn`,
`deny` or `forbid` naming the lint or one of its groups decides, and nothing lowers a `forbid` of the lint by its name.
A file that several crates share (a library and a binary, tests with a `common`, a `#[path]`) is linted as each has it,
and so is a library or a binary without `cfg(test)` and with it, for a `cfg_attr(not(test), ..)`: a finding is printed
once for each level that differs, as `cargo clippy --all-targets` does, and fails the run if one is deny. A crate that
`cfg(test)`, `cfg(miri)` and the like leave the code out of gives it no level when another crate has it. One that a feature
or a target decides for does give its level, as `cfg(unix)` and a default feature are on where clippy runs: where it is off,
that can be one level too many ([`src/builds.rs`](src/builds.rs) has the whole rule). `any(test, feature = "x")` counts
outside tests only when a manifest of the workspace turns `x` on, and a target with `required-features` only when they all
are: with `--all-features`, clippy can find more there. A crate of another package of the workspace judges by its
own package's `[lints]` and `clippy.toml`. A crate of another workspace isn't seen. A file that one package has in more than 64
ways that differ, or below more than 64 others, is an error (exit 4), and so is a crate's file that isn't UTF-8. One that no crate loads, such
as a test's data, is only named on stderr.
`warnings` is no group but whatever is at warn: a lint that all of that leaves at warn gets the level of `warnings`
there, which stacks the same way by itself, after `-D warnings` if that is given. Under a crate root's `#![allow(warnings)]`
a `warn(warnings)` or `deny(warnings)` on an item still counts here, and for clippy it doesn't: nagz can give a false finding there.
`RUSTFLAGS` isn't read. The nearest
`clippy.toml` gives the thresholds, `allow-unwrap-in-tests`, `allow-dbg-in-tests`,
`check-private-items`, `standard-macro-braces`, `unreadable-literal-lint-fractions` and an `msrv` before 1.17.

### Last fixtures run

Run on 2026-12-20, Apple M3 Max, 16 cores and 128 GB, toolchain 1.100.1, command above:

| lint | both | nagz only (false positives) | clippy only (false negatives) | |
|---|--:|--:|--:|---|
| `clippy::almost_complete_range` | 16 | 0 | 0 | parity |
| `clippy::approx_constant` | 80 | 0 | 0 | parity |
| `clippy::box_collection` | 44 | 0 | 0 | parity |
| `clippy::builtin_type_shadow` | 10 | 0 | 0 | parity |
| `clippy::byte_char_slices` | 24 | 0 | 0 | parity |
| `clippy::chars_last_cmp` | 27 | 0 | 0 | parity |
| `clippy::chars_next_cmp` | 22 | 0 | 0 | parity |
| `clippy::cmp_null` | 33 | 0 | 0 | parity |
| `clippy::crate_in_macro_def` | 4 | 0 | 0 | parity |
| `clippy::dbg_macro` | 6 | 0 | 0 | parity |
| `clippy::default_instead_of_iter_empty` | 22 | 0 | 0 | parity |
| `clippy::disallowed_names` | 23 | 0 | 0 | parity |
| `clippy::double_parens` | 22 | 0 | 0 | parity |
| `clippy::duplicate_mod` | 6 | 0 | 0 | parity |
| `clippy::duplicate_underscore_argument` | 12 | 0 | 0 | parity |
| `clippy::empty_line_after_doc_comments` | 21 | 0 | 0 | parity |
| `clippy::empty_line_after_outer_attr` | 21 | 0 | 0 | parity |
| `clippy::enum_variant_names` | 45 | 0 | 0 | parity |
| `clippy::explicit_write` | 30 | 0 | 0 | parity |
| `clippy::extra_unused_type_parameters` | 41 | 0 | 0 | parity |
| `clippy::inconsistent_digit_grouping` | 15 | 0 | 0 | parity |
| `clippy::int_plus_one` | 16 | 0 | 0 | parity |
| `clippy::items_after_test_module` | 6 | 0 | 0 | parity |
| `clippy::just_underscores_and_digits` | 21 | 0 | 0 | parity |
| `clippy::let_with_type_underscore` | 8 | 0 | 0 | parity |
| `clippy::main_recursion` | 12 | 0 | 0 | parity |
| `clippy::manual_c_str_literals` | 61 | 0 | 0 | parity |
| `clippy::manual_non_exhaustive` | 18 | 0 | 0 | parity |
| `clippy::missing_safety_doc` | 34 | 0 | 0 | parity |
| `clippy::mistyped_literal_suffixes` | 11 | 0 | 0 | parity |
| `clippy::mixed_case_hex_literals` | 7 | 0 | 0 | parity |
| `clippy::module_inception` | 14 | 0 | 0 | parity |
| `clippy::modulo_one` | 26 | 0 | 0 | parity |
| `clippy::multi_assignments` | 5 | 0 | 0 | parity |
| `clippy::multiple_bound_locations` | 7 | 0 | 0 | parity |
| `clippy::mut_from_ref` | 21 | 0 | 0 | parity |
| `clippy::needless_arbitrary_self_type` | 9 | 0 | 0 | parity |
| `clippy::needless_bool` | 5 | 0 | 0 | parity |
| `clippy::needless_else` | 9 | 0 | 0 | parity |
| `clippy::needless_parens_on_range_literals` | 30 | 0 | 0 | parity |
| `clippy::needless_pub_self` | 8 | 0 | 0 | parity |
| `clippy::needless_range_loop` | 11 | 0 | 0 | parity |
| `clippy::needless_return` | 10 | 0 | 0 | parity |
| `clippy::nonstandard_macro_braces` | 15 | 0 | 0 | parity |
| `clippy::octal_escapes` | 10 | 0 | 0 | parity |
| `clippy::option_env_unwrap` | 6 | 0 | 0 | parity |
| `clippy::partialeq_ne_impl` | 7 | 0 | 0 | parity |
| `clippy::possible_missing_comma` | 8 | 0 | 0 | parity |
| `clippy::possible_missing_else` | 8 | 0 | 0 | parity |
| `clippy::precedence` | 16 | 0 | 0 | parity |
| `clippy::print_literal` | 76 | 0 | 0 | parity |
| `clippy::print_with_newline` | 29 | 0 | 0 | parity |
| `clippy::println_empty_string` | 14 | 0 | 0 | parity |
| `clippy::redundant_at_rest_pattern` | 6 | 0 | 0 | parity |
| `clippy::redundant_field_names` | 1 | 0 | 0 | parity |
| `clippy::redundant_pattern` | 7 | 0 | 0 | parity |
| `clippy::redundant_static_lifetimes` | 14 | 0 | 0 | parity |
| `clippy::serde_api_misuse` | 5 | 0 | 0 | parity |
| `clippy::single_component_path_imports` | 8 | 0 | 0 | parity |
| `clippy::suspicious_arithmetic_impl` | 15 | 0 | 0 | parity |
| `clippy::suspicious_assignment_formatting` | 7 | 0 | 0 | parity |
| `clippy::suspicious_else_formatting` | 7 | 0 | 0 | parity |
| `clippy::suspicious_op_assign_impl` | 12 | 0 | 0 | parity |
| `clippy::suspicious_unary_op_formatting` | 9 | 0 | 0 | parity |
| `clippy::tabs_in_doc_comments` | 10 | 0 | 0 | parity |
| `clippy::to_string_trait_impl` | 7 | 0 | 0 | parity |
| `clippy::todo` | 2 | 0 | 0 | parity |
| `clippy::too_many_arguments` | 2 | 0 | 0 | parity |
| `clippy::toplevel_ref_arg` | 13 | 0 | 0 | parity |
| `clippy::type_complexity` | 14 | 0 | 0 | parity |
| `clippy::unneeded_wildcard_pattern` | 14 | 0 | 0 | parity |
| `clippy::unsafe_removed_from_name` | 6 | 0 | 0 | parity |
| `clippy::unusual_byte_groupings` | 8 | 0 | 0 | parity |
| `clippy::unwrap_used` | 44 | 0 | 0 | parity |
| `clippy::upper_case_acronyms` | 22 | 0 | 0 | parity |
| `clippy::useless_concat` | 30 | 0 | 0 | parity |
| `clippy::write_literal` | 78 | 0 | 0 | parity |
| `clippy::write_with_newline` | 29 | 0 | 0 | parity |
| `clippy::writeln_empty_string` | 14 | 0 | 0 | parity |
| `clippy::zero_prefixed_literal` | 15 | 0 | 0 | parity |
| `clippy::zero_ptr` | 31 | 0 | 0 | parity |
| `unsafe_code` | 16 | 0 | 0 | parity |
| **all** | **1508** | **0** | **0** | |

The table was run again on 2026-12-20 on a 4 vCPU, 15 GB Linux VM, toolchain 1.100.1, with `python3 -I scripts/scoreboard.py fixtures --update`.

The lints of `src/syntax/` were also compared on crates.io's code (2026-12-20, Apple M3 Max): each of the 454 files of
a local cargo registry of 2,739 crates where one fired, as a crate of its own, against `clippy-driver --test` with its
`#[cfg]`s made true. clippy gave 4,153 of nagz's 4,163 findings, with the same line, column and message, and none that
nagz missed; the other 10 are code under a `cfg` that is off.

The 17 lints of the second batch of #43 (`box_collection`, `disallowed_names`, `duplicate_underscore_argument`,
`enum_variant_names`, `extra_unused_type_parameters`, `items_after_test_module`, `main_recursion`, `manual_non_exhaustive`,
`module_inception`, `mut_from_ref`, `partialeq_ne_impl`, `serde_api_misuse`, `suspicious_arithmetic_impl`,
`suspicious_op_assign_impl`, `to_string_trait_impl`, `toplevel_ref_arg`, `upper_case_acronyms`) read what a crate exports,
which trait an `impl` is of, or the crate's modules. Those that spare an exported item (`avoid-breaking-exported-api`) make
their findings as a file is read and keep them in its outline (`src/gated.rs`); the crate's pass says which are
exported. `src/syntax/scope.rs` says which of std's traits and types a path names, from the `use`s around it, and says
`Unknown` where a glob or a path into the crate may hide it, which no lint takes for a finding: a file with a glob of the
crate (`use super::*`, `use crate::prelude::*`) has no `box_collection`, `partialeq_ne_impl`, `to_string_trait_impl` or
`serde_api_misuse` finding, a gap that the four lints' `gap` says too. Whether a crate exports an item is answered in three
ways (`src/names.rs`'s `Reach`): exported, not exported, or unknown, when a macro that is called in the place of an item has the
item's name or its module's after a `use` or a `mod` in its tokens (it may write the `pub use`), or, for a call of one of the
crate's `macro_rules!` that writes a `use` or a `mod`, anywhere in its arguments, or when the type of an `impl` isn't found;
what is unknown has no finding. `macro_metavars_in_unsafe`
isn't ported: it needs the expansion of the crate's own macros (which arm an invocation matches, which fragments are
expressions); it stays for a tier that expands macros.

These were compared with clippy on crates.io (2026-12-20, 4 vCPU Intel Xeon @ 2.20GHz, toolchain 1.100.1, at fbc4831,
before the review's fixes). The script that downloaded the crates isn't in the repository, so no one command reproduces
the numbers; what it did, for each of the 400 most downloaded crates, unpacked from
`https://crates.io/api/v1/crates/<name>/<version>/download`: run
`cargo clippy --all-targets --all-features --message-format=json -- --force-warn clippy::<lint> ..` (each lint of the batch;
failing that, the default features) and `nagz <crate directory> --threads 4`, and match the findings on file, line, column
and message. 297 of them built with clippy, each with every lint of the batch at `--force-warn`. 108 findings agree on line, column and message (52 `toplevel_ref_arg`, 17
`upper_case_acronyms`, 13 `mut_from_ref`, 7 each `enum_variant_names`, `manual_non_exhaustive` and `module_inception`, 4
`suspicious_arithmetic_impl`, 1 `partialeq_ne_impl`). nagz gave 95 that clippy didn't, and clippy 8 that nagz didn't. All 95 are code under a `cfg` that is off here (Windows and
TeeOS files, a feature that isn't on). The 8 are each one of: a lint in the
body of a `macro_rules!` that clippy reports where it is written (`libc`, `allocator-api2`), a `mod` that a macro declares or a
function's body loads from a file (`tokio-util`, `unicode-ident`), or a file that a build script `include!`s, where its items
aren't exported (`target-lexicon`). Each is in the lint's `gap`.

`nagz <the 297 crates> --threads 4` (13,326 files, release build, no cache, `time`, 3 runs each, same machine): 16.7 to
18.8 s before this batch (e7a331a) and 19.7 to 19.9 s after, 3.0 s and 3.5 s with every file in the cache.

### Last corpora run

Run on 2026-12-20, Apple M3 Max, 16 cores and 128 GB, toolchain 1.100.1, the 13 ported lints,
`python3 -I scripts/scoreboard.py corpus --all --update`. Findings as both / nagz only / clippy only. The time is
`nagz <checkout>`'s own `total_ms`, release build, no cache, 16 threads, the slowest of three runs.

| corpus | at its own levels | every site (`--force-warn`) | nagz |
|---|--:|--:|--:|
| brrrlift | 0 / 0 / 0 | 0 / 0 / 0 | 4 ms |
| ci-setup | 0 / 0 / 0 | 0 / 0 / 0 | 20 ms |
| ci-verdict | 0 / 0 / 0 | 0 / 0 / 0 | 17 ms |
| erk | 0 / 0 / 0 | 0 / 0 / 0 | 28 ms |
| lock-rules | 0 / 0 / 0 | 0 / 0 / 0 | 6 ms |
| mek | 0 / 0 / 0 | 2 / 0 / 0 | 60 ms |
| nagz | 0 / 0 / 0 | 0 / 0 / 0 | 9 ms |
| one-unit | 0 / 0 / 0 | 0 / 0 / 0 | 16 ms |
| pgmem | 0 / 0 / 0 | 21 / 0 / 0 | 65 ms |
| pgmig | 0 / 0 / 0 | 10 / 0 / 3 | 70 ms |
| release-plan | 0 / 0 / 0 | 1 / 0 / 0 | 13 ms |
| repo-rules | 0 / 0 / 0 | 0 / 0 / 0 | 7 ms |
| reseetz | 0 / 0 / 0 | 0 / 0 / 0 | 32 ms |
| rust-build | 0 / 0 / 0 | 2 / 0 / 0 | 17 ms |
| simee | 2 / 0 / 0 | 4833 / 174 / 53 | 326 ms |
| spectra | 0 / 1 / 0 | 784 / 13 / 3 | 402 ms |
| tot | 0 / 0 / 0 | 0 / 0 / 0 | 21 ms |

A row of zeros says little: that repository's main has no site of a ported lint, so it can show a false finding but
no miss. The differences:

- spectra's finding at its own levels is false: `needless_range_loop` on a loop whose other containers are indexed in
  an `assert_eq!`, whose arguments that lint doesn't read.
- The other 186 that only nagz gives are code under a `cfg` that is off on a Mac (`target_os = "linux"`, `windows`),
  which clippy didn't compile.
- The 59 that only clippy gives are all `unsafe_code`: `unsafe extern` blocks and `#[unsafe(no_mangle)]`, which nagz
  didn't look for at the time of this run and does now, and `unsafe` in a macro's definition or arguments, which its documentation says it doesn't see.

`nagz <simee at the pin> [--cache FILE]` on 2026-12-19, a 4 vCPU, 15 GB VM (Intel Xeon @ 2.30GHz), 1632 files, 4
threads, three runs each: 0.84 to 0.89 s with no cache, 0.13 to 0.15 s with every file in the cache.

The lints that read a whole crate, `missing_safety_doc` and `duplicate_mod`, have no finding on simee, and cost less
than the runs differ by. The same command with `--threads 4` on 2026-12-20, Apple M3 Max, under other load, three runs
each: 0.74 to 0.84 s with no cache and 0.12 to 0.15 s cached, where the version without them (cfb8672) takes 0.76 to
0.79 s and 0.18 to 0.19 s. They cost more on a crate of many small modules: `nagz web-sys-0.3.107 --threads 4` (1,727
files, from crates.io) takes 0.16 s with no cache, and 0.11 to 0.12 s without them.

The 35 lints of `src/syntax/` have no finding on simee. On 2026-12-20, Apple M3 Max, under other load (load average 15),
three runs each with no cache, `--threads 4` takes 0.82 to 0.84 s, where the version without them (d783a5c) takes 0.72 s.

## License

Licensed under the [Functional Source License, Version 1.1, ALv2 Future License](LICENSE-FSL.md) (FSL-1.1-ALv2).

### Last simee replay

Run by hand on 2026-12-20, 4 vCPU and 15 GB (Intel Xeon @ 2.30GHz), toolchain 1.100.1, on a blobless clone of simee
with its pull requests, `python3 -I scripts/scoreboard.py replay <clone> --prs --jobs 4`: 90 candidate commits up to
the pin, 8 of them fix commits (all on pull requests; none on main), 3 skipped because a side didn't compile. About
2 hours cold, 1.5 minutes again with the clippy answers cached.

| lint | ported | fixed | caught | missed | recall | extra (false positives) | fixed at the base |
|---|---|--:|--:|--:|--:|--:|--:|
| `clippy::byte_char_slices` | no | 1 | 0 | 1 | 0% | 0 | 0 |
| `clippy::cloned_ref_to_slice_refs` | no | 1 | 0 | 1 | 0% | 0 | 0 |
| `clippy::collapsible_if` | no | 1 | 0 | 1 | 0% | 0 | 0 |
| `clippy::identity_op` | no | 2 | 0 | 2 | 0% | 0 | 0 |
| `clippy::manual_is_multiple_of` | no | 2 | 0 | 2 | 0% | 0 | 0 |
| `clippy::suspicious_open_options` | no | 1 | 0 | 1 | 0% | 0 | 0 |
| `clippy::too_many_arguments` | yes | 1 | 1 | 0 | 100% | 0 | 0 |
| `clippy::unwrap_used` | yes | 3 | 3 | 0 | 100% | 0 | 0 |
| **all** | | **12** | **4** | **8** | **33%** | **0** | **0** |

Every finding of a ported lint that a fix removed, nagz reported as added; the misses are lints it didn't port at the
time of this run. `byte_char_slices` has been ported since.
