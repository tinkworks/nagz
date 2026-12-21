# nagz

A standalone Rust linter that matches clippy's findings, on rust-analyzer's parser. This is its first tier: the
lints that need a parse and nothing else (or no more than what the syntax settles), 108 of clippy's and rustc's, with a content-hash cache. Design, tiers and the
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
nagz [root] [--cache FILE] [--threads N]   # lints every .rs under root at the levels of its Cargo.toml
nagz [root] --base <rev>                   # only the findings the working tree's change adds since merge-base(rev, HEAD)
nagz [root] --force-warn clippy::todo      # every place the lint fires, allowed or not (repeatable)
nagz [root] -D warnings                    # what is at warn is at deny, as `cargo clippy -- -D warnings` has it
```

`root` is a directory, the current one when left out; it and the options go in any order.

In CI, pass `-D warnings`: without it a finding at warn is printed and the exit code is 0. It goes with `--base` and
`--doc-links` too.

Exit codes: 0 nothing at deny, 1 a finding at deny, 2 a bad argument (a root that isn't a directory or has no Rust file
is one), 3 git couldn't answer (not a checkout, an unknown revision), 4 nothing at deny, but a file wasn't checked, or not
in every way that its crates have it: stderr names it. `--doc-links` has its own 4 and 5, below.

### Use it in a repository

The goal is nagz in place of clippy in every tinkworks repository and in simee. It isn't there yet: it ports 108 lints,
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

### Doc links

```bash
cargo install --locked --git https://github.com/tinkworks/nagz --features types   # not in the released binaries
rustup component add rust-src                                                     # for the workspace's toolchain
nagz [root] --doc-links                                # what `cargo doc --workspace --no-deps` reports of intra-doc links
nagz [root] --doc-links --document-private-items       # with that flag of `cargo doc`
nagz [root] --doc-links --package <name>               # one package's docs; may be repeated
nagz [root] --doc-links -D warnings                    # what is at warn is at deny: that flag after those of RUSTDOCFLAGS
```

`rustdoc::broken_intra_doc_links` and `rustdoc::private_intra_doc_links`, with rustdoc's messages, places and levels
(`[lints.rustdoc]`, `RUSTDOCFLAGS`, cargo's configuration files, attributes). It resolves names with rust-analyzer's `ra_ap_hir`, which is most of a
rust-analyzer, so it is behind the `types` feature, off by default: the default build has none of its dependencies. It
loads the whole workspace and runs its build scripts and proc macros (by `cargo check`), so it isn't a sub-second
check; what it saves over `cargo doc` is the documentation of every crate. Like cargo, it checks the whole workspace that
`root` is in, from any directory of it that has a Rust file.

It goes with `-D warnings`, not with `--base`, `--cache` or `--force-warn`, which are a bad argument here (exit 2): none of
them would do anything. Exit codes: 0, 1 and 2 as above (2 too for a build without the feature), and, with `-D warnings` or
without:

- 4: the workspace can't be loaded: cargo refuses it, it has no crate to document, a build script or proc macro doesn't
  build or run, or the standard library's source is missing. Nothing was checked.
- 5: it was loaded, but not all of it was checked, which goes before a finding at deny (1). The findings are printed and each gap is on stderr; links to what is
  missing may be reported wrongly, and links in it not at all. A gap is, in a checked crate:
  - among its items, not inside a body or a type, a module, crate, import or macro that doesn't resolve or expand, because
    it is wrong or because rust-analyzer can't;
  - a `src/bin` that can't be listed;
  - a module's file that is missing, can't be read, isn't UTF-8 or is there twice (`a.rs` and `a/mod.rs`), or a syntax error;
  - docs whose text nagz doesn't know: an `include_str!` of a file it can't read, `env!` of a variable that isn't set,
    `file!`, `line!`;
  - a link to a method of a raw pointer, which rustdoc refuses by its own rule;
  - an example, test or benchmark with `doc = true`, which `cargo doc` documents and nagz doesn't;
  - a link that rustdoc 1.100.1 crashes on: in the docs of an `extern` block, which it gives to each item in the block, when
    private items aren't documented and no other docs in the module have the link, or in the `#[deprecated]` note of a glob
    `pub use` of another crate's module (rustdoc gets through it when that crate is in the workspace; nagz says this too);
  - in an impl inside a body, a link that names something else there than in the module around it, or docs with a link when
    the impl is in a module there or rust-analyzer doesn't know it (in an array length);
  - a workspace crate with a `#[cfg]` on `debug_assertions` that others depend on, when more than that crate is checked
    and the `dev` profile or `RUSTFLAGS` turn that off: rustdoc has it on for the crate's own docs, whatever the profile
    says, and off in what links to it.

`tests/doclinks.rs` compares it with rustdoc in both passes on the shapes of links and docs in `tests/doc-links-workspace`:
the 422 findings of the public pass and the 467 with private items are the same (2026-12-20, rustdoc 1.100.1). Among them
is each kind of item that is hidden or private where it is written and shown by a `use`, or not shown. A shape that isn't
there can differ. What it doesn't do:

- tell of an import or macro that rust-analyzer can't resolve in a dependency: a link to what it brings in is reported as
  broken;
- check the code: a type error is `cargo check`'s to find, and so is, inside a body or a type, an unknown macro, a wrong
  `use`, a missing file or `compile_error!`: `cargo doc` fails on these, nagz doesn't;
- tell of an `#[allow]` of a lint that is at `forbid`, nor of `--force-warn warnings`, both of which rustdoc refuses;
- know an impl inside the body of a function, a named constant or a static outside that body: a link to a method in it is
  reported as broken;
- know a derive macro by its name in a submodule of its own proc macro crate: with private items a link to it through
  `use super::*` is reported as broken, and `use crate::the_derive;` is a gap;
- read the docs of an impl that a macro writes inside a body, or that an attribute macro is on there (rustdoc
  has no docs for other items there);
- tell that a link names a `#[cfg(doc)]` item of another workspace crate, which rustdoc doesn't see there: it takes the link
  for a good one;
- tell that an optional dependency is off when a feature that is on has it as `dependency?/feature`: cargo's metadata lists it,
  and a link to it is taken for a good one;
- give `stringify!` in a `#[doc = ..]` the exact spaces rustc does: a link to a path from it isn't seen;
- take `--features`, `--target` or `--base`, or follow `build.target` of cargo's configuration: it checks the default
  features on the host;
- follow the rules of each rustdoc version: they are 1.100.1's.

Run on 2026-12-20, an Apple M3 Max with 16 cores and 128 GB, shared with other work (1-minute load 14 to 20), `CARGO_BUILD_JOBS=6`,
simee at the pin with its toolchain (1.99.1), dependencies already checked, one run each, `/usr/bin/time -l`. `cargo doc` is
`cargo doc --workspace --no-deps --keep-going --message-format=json`, with `target/doc` removed first; its memory is its
largest process's, not the sum:

| simee | pass | nagz | peak memory | `cargo doc` | peak memory |
|---|---|--:|--:|--:|--:|
| as it is (no finding in either) | public | 12.3 s | 2.8 GB | 37.8 s | 1.4 GB |
| as it is (no finding in either) | private items | 11.4 s | 2.9 GB | 32.8 s | 1.2 GB |
| seeded (`spike/hir/scripts/seed_doclinks.py`) | public | 14.9 s | 2.8 GB | 39.6 s | 1.7 GB |
| seeded | private items | 19.0 s | 2.9 GB | 28.3 s | 1.2 GB |

With no `target` at all the first nagz run took 29.6 s, `cargo check` of the dependencies included. On the seeded copy
file, line, column, level and message agree on all 1,239 broken and 1,582 of 1,583 private links of the public pass, and
on 1,658 and 1,582 of 1,583 with private items. The one missing was a second message at a place nagz reports: rustdoc says
it again for an item re-exported under another name. nagz does too since, by the fixture; simee wasn't run again, and the
times are from before that change.

## Property tests

`tests/props` runs [tear](https://github.com/anomalyco/tear) (`tear-pbt`, a dev-dependency pinned by commit: it isn't on
crates.io) over generated crates. A crate is one package or two in a workspace, with a library and up to three more
targets (a bin, an integration test, an example), editions 2018, 2021 and 2024, a `[lints]` table (or the workspace's) with
groups and priorities, a `clippy.toml`, and modules that are inline, files, `mod.rs`, `#[path]`, nested, or loaded twice, with
glob and named imports, `cfg` and `cfg_attr`, lint attributes at every level, macros and tests, holding code that triggers or
nearly triggers 36 of the 108 ported lints (the 23 of batch 1 (#61) too, in 31 more kinds of code: `cognitive_complexity`, `map_unwrap_or`, `unused_async` and the rest), `byte_char_slices`, `dbg_macro`, `duplicate_mod`, `missing_safety_doc`, `needless_bool`,
`needless_range_loop`, `needless_return`, `redundant_field_names`, `todo`, `too_many_arguments`, `type_complexity`, `unsafe_code`
and `unwrap_used`; the other 72 are not generated. A failure is shrunk to the fewest modules, items and attributes and printed with the crate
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
  it loads. A fixture in a directory `edition-<year>`, or with a `<name>.clippy.toml` beside it, is compiled in a crate
  of its own, with that edition or that `clippy.toml`. `scoreboard/fixtures.json` is the last accepted result:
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
`RUSTFLAGS` isn't read, but by `--doc-links`. The nearest
`clippy.toml` gives the thresholds, `allow-unwrap-in-tests`, `allow-dbg-in-tests`,
`check-private-items`, `excessive-nesting-threshold`, `lint-commented-code`, `standard-macro-braces`, and for batch 1 (#61)
`cognitive-complexity-threshold`, `too-many-lines-threshold`, `max-struct-bools`, `max-fn-params-bools`, `struct-field-name-threshold`,
`avoid-breaking-exported-api`, `accept-comment-above-statement`, `accept-comment-above-attributes` and
`disallowed-methods` (paths, tables with `reason` and `replacement`, and `allow-invalid`, which is ignored: nagz can't tell that a path names nothing),
`unreadable-literal-lint-fractions` and an `msrv` (before 1.17 for `redundant_static_lifetimes`, and the Rust that
`collapsible_if`, `manual_noop_waker`, `manual_take` and `some_filter` need; `rust-version` in `Cargo.toml` is the `msrv`
where `clippy.toml` has none, and a `#[clippy::msrv = ".."]` is nearer than both). The package's `edition` is the edition
(`block_scrutinee`, `collapsible_if`, `single_element_loop` and `unused_unit` look at it).

### Last fixtures run

Run on 2026-12-20 on a 4 vCPU, 15 GB Linux VM (Intel Xeon @ 2.20GHz), toolchain 1.100.1, command above; a count of findings doesn't depend on the
machine. 88 fixtures, 1733 seeded findings.

| lint | both | nagz only (false positives) | clippy only (false negatives) | |
|---|--:|--:|--:|---|
| `clippy::almost_complete_range` | 16 | 0 | 0 | parity |
| `clippy::approx_constant` | 80 | 0 | 0 | parity |
| `clippy::block_scrutinee` | 8 | 0 | 0 | parity |
| `clippy::blocks_in_conditions` | 22 | 0 | 0 | parity |
| `clippy::builtin_type_shadow` | 10 | 0 | 0 | parity |
| `clippy::byte_char_slices` | 24 | 0 | 0 | parity |
| `clippy::chars_last_cmp` | 27 | 0 | 0 | parity |
| `clippy::chars_next_cmp` | 22 | 0 | 0 | parity |
| `clippy::cmp_null` | 33 | 0 | 0 | parity |
| `clippy::collapsible_if` | 20 | 0 | 0 | parity |
| `clippy::crate_in_macro_def` | 4 | 0 | 0 | parity |
| `clippy::dbg_macro` | 6 | 0 | 0 | parity |
| `clippy::default_instead_of_iter_empty` | 22 | 0 | 0 | parity |
| `clippy::double_parens` | 22 | 0 | 0 | parity |
| `clippy::duplicate_mod` | 6 | 0 | 0 | parity |
| `clippy::empty_line_after_doc_comments` | 21 | 0 | 0 | parity |
| `clippy::empty_line_after_outer_attr` | 21 | 0 | 0 | parity |
| `clippy::empty_loop` | 14 | 0 | 0 | parity |
| `clippy::excessive_nesting` | 32 | 0 | 0 | parity |
| `clippy::explicit_write` | 30 | 0 | 0 | parity |
| `clippy::if_same_then_else` | 126 | 0 | 0 | parity |
| `clippy::inconsistent_digit_grouping` | 15 | 0 | 0 | parity |
| `clippy::infallible_destructuring_match` | 13 | 0 | 0 | parity |
| `clippy::int_plus_one` | 16 | 0 | 0 | parity |
| `clippy::just_underscores_and_digits` | 21 | 0 | 0 | parity |
| `clippy::let_with_type_underscore` | 8 | 0 | 0 | parity |
| `clippy::manual_c_str_literals` | 61 | 0 | 0 | parity |
| `clippy::manual_noop_waker` | 7 | 0 | 0 | parity |
| `clippy::manual_range_patterns` | 21 | 0 | 0 | parity |
| `clippy::manual_take` | 8 | 0 | 0 | parity |
| `clippy::match_single_binding` | 58 | 0 | 0 | parity |
| `clippy::misrefactored_assign_op` | 22 | 0 | 0 | parity |
| `clippy::missing_safety_doc` | 34 | 0 | 0 | parity |
| `clippy::mistyped_literal_suffixes` | 11 | 0 | 0 | parity |
| `clippy::mixed_case_hex_literals` | 7 | 0 | 0 | parity |
| `clippy::modulo_one` | 26 | 0 | 0 | parity |
| `clippy::multi_assignments` | 5 | 0 | 0 | parity |
| `clippy::multiple_bound_locations` | 7 | 0 | 0 | parity |
| `clippy::needless_arbitrary_self_type` | 9 | 0 | 0 | parity |
| `clippy::needless_bool` | 5 | 0 | 0 | parity |
| `clippy::needless_bool_assign` | 16 | 0 | 0 | parity |
| `clippy::needless_borrowed_reference` | 19 | 0 | 0 | parity |
| `clippy::needless_else` | 9 | 0 | 0 | parity |
| `clippy::needless_ifs` | 19 | 0 | 0 | parity |
| `clippy::needless_parens_on_range_literals` | 30 | 0 | 0 | parity |
| `clippy::needless_pub_self` | 8 | 0 | 0 | parity |
| `clippy::needless_range_loop` | 11 | 0 | 0 | parity |
| `clippy::needless_return` | 10 | 0 | 0 | parity |
| `clippy::nonstandard_macro_braces` | 15 | 0 | 0 | parity |
| `clippy::octal_escapes` | 10 | 0 | 0 | parity |
| `clippy::option_env_unwrap` | 6 | 0 | 0 | parity |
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
| `clippy::reserve_after_initialization` | 24 | 0 | 0 | parity |
| `clippy::self_assignment` | 24 | 0 | 0 | parity |
| `clippy::single_component_path_imports` | 8 | 0 | 0 | parity |
| `clippy::single_element_loop` | 27 | 0 | 0 | parity |
| `clippy::some_filter` | 30 | 0 | 0 | parity |
| `clippy::suspicious_assignment_formatting` | 7 | 0 | 0 | parity |
| `clippy::suspicious_else_formatting` | 7 | 0 | 0 | parity |
| `clippy::suspicious_unary_op_formatting` | 9 | 0 | 0 | parity |
| `clippy::tabs_in_doc_comments` | 10 | 0 | 0 | parity |
| `clippy::todo` | 2 | 0 | 0 | parity |
| `clippy::too_many_arguments` | 2 | 0 | 0 | parity |
| `clippy::type_complexity` | 14 | 0 | 0 | parity |
| `clippy::unneeded_wildcard_pattern` | 14 | 0 | 0 | parity |
| `clippy::unsafe_removed_from_name` | 6 | 0 | 0 | parity |
| `clippy::unused_unit` | 34 | 0 | 0 | parity |
| `clippy::unusual_byte_groupings` | 8 | 0 | 0 | parity |
| `clippy::unwrap_used` | 42 | 0 | 0 | parity |
| `clippy::useless_concat` | 30 | 0 | 0 | parity |
| `clippy::write_literal` | 78 | 0 | 0 | parity |
| `clippy::write_with_newline` | 29 | 0 | 0 | parity |
| `clippy::writeln_empty_string` | 14 | 0 | 0 | parity |
| `clippy::zero_prefixed_literal` | 15 | 0 | 0 | parity |
| `clippy::zero_ptr` | 31 | 0 | 0 | parity |
| `unsafe_code` | 16 | 0 | 0 | parity |
| **all** | **1733** | **0** | **0** | |

The lints of `src/syntax/` were also compared on crates.io's code (2026-12-20, Apple M3 Max): each of the 454 files of
a local cargo registry of 2,739 crates where one fired, as a crate of its own, against `clippy-driver --test` with its
`#[cfg]`s made true. clippy gave 4,153 of nagz's 4,163 findings, with the same line, column and message, and none that
nagz missed; the other 10 are code under a `cfg` that is off.

### Batch 1 of #61: 23 lints

`cognitive_complexity`, `collapsible_else_if`, `disallowed_methods`, `exit`, `fn_params_excessive_bools`, `if_not_else`,
`ineffective_open_options`, `items_after_statements`, `manual_assert`, `map_unwrap_or`, `nonsensical_open_options`, `option_option`,
`permissions_set_readonly_false`, `ref_option_ref`, `struct_excessive_bools`, `struct_field_names`, `suspicious_open_options`,
`too_many_lines`, `undocumented_unsafe_blocks`, `unnecessary_literal_bound`, `unused_async`, `unused_async_trait_impl`, `unused_self`,
ported from clippy's source at its `rust-1.100.0` tag (there is none for 1.100.1), one file or more each under `src/syntax/`. Where
clippy asks for a type, nagz decides only when the code settles it (a literal `Some(..)`, a binding or parameter with a written type, a
chain from `OpenOptions::new()`, a function of the file with a written return type), and says nothing otherwise: `Lint::gap` has what
each misses. Where a macro may write what the lint looks for (`tokio::select!` has an `.await` that `unused_async` can't see), it is silent.

Fixtures (`fixtures/*.rs.txt`, which real clippy agrees with), run on 2026-12-20 on a 4 vCPU, 4 GB VM (Intel Xeon @ 3.60GHz),
toolchain 1.100.1, `python3 -I scripts/scoreboard.py fixtures --check`:

| lint | both | nagz only (false positives) | clippy only (false negatives) | |
|---|--:|--:|--:|---|
| `clippy::cognitive_complexity` | 77 | 0 | 0 | parity |
| `clippy::collapsible_else_if` | 11 | 0 | 0 | parity |
| `clippy::disallowed_methods` | 23 | 0 | 0 | parity |
| `clippy::exit` | 6 | 0 | 0 | parity |
| `clippy::fn_params_excessive_bools` | 10 | 0 | 0 | parity |
| `clippy::if_not_else` | 10 | 0 | 0 | parity |
| `clippy::ineffective_open_options` | 7 | 0 | 0 | parity |
| `clippy::items_after_statements` | 26 | 0 | 0 | parity |
| `clippy::manual_assert` | 7 | 0 | 0 | parity |
| `clippy::map_unwrap_or` | 50 | 0 | 0 | parity |
| `clippy::nonsensical_open_options` | 8 | 0 | 0 | parity |
| `clippy::option_option` | 30 | 0 | 0 | parity |
| `clippy::permissions_set_readonly_false` | 8 | 0 | 0 | parity |
| `clippy::ref_option_ref` | 9 | 0 | 0 | parity |
| `clippy::struct_excessive_bools` | 8 | 0 | 0 | parity |
| `clippy::struct_field_names` | 11 | 0 | 0 | parity |
| `clippy::suspicious_open_options` | 3 | 0 | 0 | parity |
| `clippy::too_many_lines` | 21 | 0 | 0 | parity |
| `clippy::undocumented_unsafe_blocks` | 35 | 0 | 1 |  |
| `clippy::unnecessary_literal_bound` | 19 | 0 | 0 | parity |
| `clippy::unused_async` | 12 | 0 | 0 | parity |
| `clippy::unused_async_trait_impl` | 2 | 0 | 0 | parity |
| `clippy::unused_self` | 35 | 0 | 1 |  |
| **the 23** | **428** | **0** | **2** | |

The two misses: `undocumented_unsafe_blocks` in an `unsafe` block in the arguments of `format!` (`fixtures/seeded/manual_c_str_literals.rs.txt`),
and `unused_self` on a `pub` method of a `pub` type in a private module that nothing re-exports (clippy knows it isn't exported).

**On the 252 crates of crates.io's most downloaded that build** (the newest release of the 260 most downloaded on 2026-12-20; 8 don't
build with clippy: `http`, `num-traits`, `subtle`, `want`, `try-lock`, `mime`, `bumpalo`, `schemars`), each lint forced on at every site
(`--force-warn`), by file and line, the files clippy compiled (`cargo clippy --all-targets`, else `--lib --bins`), same VM:

```bash
python3 -I scripts/registry.py fetch DIR --count 260
NAGZ=target/release/nagz python3 -I scripts/registry.py compare DIR map_unwrap_or cognitive_complexity disallowed_methods unused_async suspicious_open_options too_many_lines struct_excessive_bools option_option struct_field_names unused_async_trait_impl undocumented_unsafe_blocks collapsible_else_if fn_params_excessive_bools if_not_else items_after_statements manual_assert ref_option_ref unnecessary_literal_bound unused_self exit permissions_set_readonly_false ineffective_open_options nonsensical_open_options
python3 -I scripts/registry.py classify DIR   # the sites only nagz gives, by what explains them
```

| lint | both | nagz only | of those, under a `cfg` or in tests that clippy's run didn't build | no explanation | clippy only |
|---|--:|--:|--:|--:|--:|
| `map_unwrap_or` | 55 | 4 | 4 | 0 | 104 |
| `cognitive_complexity` | 67 | 26 | 26 | 0 | 65 |
| `disallowed_methods` (no `clippy.toml`: its entries are in the fixtures) | 1 | 1 | 1 | 0 | 2 |
| `unused_async` | 0 | 0 | 0 | 0 | 9 |
| `too_many_lines` | 268 | 57 | 57 | 0 | 19 |
| `struct_excessive_bools` | 40 | 2 | 2 | 0 | 0 |
| `option_option` | 30 | 0 | 0 | 0 | 3 |
| `struct_field_names` | 41 | 1 | 1 | 0 | 4 |
| `undocumented_unsafe_blocks` | 2481 | 356 | 356 | 0 | 162 |
| `collapsible_else_if` | 5 | 0 | 0 | 0 | 0 |
| `if_not_else` | 125 | 6 | 6 | 0 | 3 |
| `items_after_statements` | 306 | 97 | 97 | 0 | 32 |
| `manual_assert` | 80 | 9 | 9 | 0 | 3 |
| `unnecessary_literal_bound` | 7 | 1 | 1 | 0 | 0 |
| `unused_self` | 98 | 16 | 16 | 0 | 53 |
| `exit` | 12 | 0 | 0 | 0 | 0 |
| the other 7 (`suspicious_open_options`, `unused_async_trait_impl`, `fn_params_excessive_bools`, `ref_option_ref`, `permissions_set_readonly_false`, `ineffective_open_options`, `nonsensical_open_options`) | 0 | 0 | 0 | 0 | 0 |

Every finding that only nagz gives is in code that nagz reports and clippy's build left out: under a `cfg` that is off here, or in
a test that its run couldn't build (22 of the 34 crates with such findings fail `--all-targets`, and `--lib --bins` leaves out `#[cfg(test)]`).
`classify` reads that off the text by indentation, so it is a guess; the 6 it couldn't place at first were read by hand, and all were
under a `cfg` too. So the number of extra findings on code that clippy compiled is 0, and the number of all extra findings is 576, which
is the limit the README states for every lint ("it reports code under a `cfg` that is off"). The misses are the gaps of `Lint::gap`
(a receiver whose type the code doesn't give, a macro that writes the code, whether an item is exported).

`map_unwrap_or`, which has the most misses, by two rules on the same 252 crates: the rule shipped, which needs the syntax to settle that
the receiver is an `Option` or `Result`, finds 55 of clippy's 159 (35%) and gives 0 findings on built code that clippy doesn't give;
a rule by method names alone (`.map(..).unwrap_or(..)` on anything) finds 139 of them and gives 4 findings that clippy doesn't make
on built code, besides the 4 under a `cfg`. A wrong finding is worse than a miss that the gap names.

**On the tinkworks repositories** (the 17 of `scoreboard/*.pin`, at their pins, `python3 -I scripts/scoreboard.py corpus --all`, Linux
x86_64, same VM; the records in `scoreboard/*.json` are from a Mac and aren't touched): at the repositories' own lint levels the 23 lints give
0 findings that clippy doesn't give (a first run gave 8 `unused_async` and `unused_async_trait_impl` in `mek` and `rust-build`, on functions
that use `tokio::select!`, whose expansion awaits; nagz is now silent in a function that has a macro that may await) and miss 2 `map_unwrap_or` in `tot`.
With every site forced on, 53 findings only nagz gives remain, all in code that is under a `cfg` of another host, which this host's clippy
didn't compile (`simee`'s `mod ios` is `cfg(target_os = "macos")`, `spectra`'s `launchd_vm.rs` is macOS tests): `classify`'s guess found
52 of them, and the 53rd (`simee`, `if_not_else` in a module below that `mod ios`) was read by hand. Clippy gives 704 that nagz doesn't, 628 of
them `map_unwrap_or` (receivers that the syntax doesn't settle), 42 `disallowed_methods` (method calls on receivers of unwritten type), 16
`cognitive_complexity` (functions with a macro that nagz can't see into), and 18 more in 4 lints.

**Time**, `python3 -I scripts/speed.py table --before <main's release nagz> --after <this branch's> --large <simee at its pin> --small <tot at its pin> --reps 7 --threads 4`
(main at 212905f, this branch at its merge with it), the 2026-12-20 VM above, findings the same:

| | build | time, ms | processor, ms | peak, MB |
|---|---|---|---|---|
| large (1833 files), no cache, 4 threads | before | 2096 (2032 to 2508) | 7341 (7161 to 8869) | 120 (117 to 123) |
|  | after | 2408 (2345 to 2802), +14.9% | 8596 (8410 to 10058), +17.1% | 123 (116 to 126), +2.6% |
| large (1833 files), no cache, 1 thread | before | 6353 (6269 to 6416) | 7710 (7620 to 7757) | 81.3 (80.8 to 81.9) |
|  | after | 7756 (7629 to 8162), +22.1% | 8987 (8873 to 9167), +16.6% | 81.9 (81.1 to 82.2), +0.8% |
| large (1833 files), cached, 4 threads | before | 447 (410 to 479) | 836 (769 to 905) | 73.7 (73.2 to 74.3) |
|  | after | 449 (433 to 472), +0.6% | 858 (793 to 895), +2.6% | 73.8 (72.5 to 73.9), +0.1% |
| large (1833 files), one file changed, 4 threads | before | 618 (566 to 652) | 751 (709 to 802) | 24.8 (24.8 to 24.9) |
|  | after | 609 (571 to 673), -1.5% | 754 (696 to 822), +0.5% | 24.9 (24.8 to 24.9), +0.2% |
| small (73 files), no cache, 4 threads | before | 65.2 (62.4 to 71.7) | 181 (174 to 204) | 20.7 (20.7 to 20.8) |
|  | after | 81.3 (80.3 to 91.4), +24.7% | 243 (241 to 272), +34.3% | 21.3 (21.3 to 21.5), +3.1% |
| small (73 files), no cache, 1 thread | before | 207 (157 to 214) | 229 (193 to 232) | 16.7 (16.7 to 17.1) |
|  | after | 228 (211 to 238), +10.2% | 250 (235 to 262), +9.1% | 16.7 (16.7 to 16.7), +0.0% |
| small (73 files), cached, 4 threads | before | 26.8 (25.3 to 40.2) | 38.9 (37.9 to 54.4) | 16.7 (16.7 to 16.7) |
|  | after | 28.3 (26.7 to 63.0), +5.8% | 41.8 (40.1 to 75.3), +7.6% | 16.7 (16.7 to 16.7), +0.0% |
| small (73 files), one file changed, 4 threads | before | 126 (121 to 132) | 134 (130 to 142) | 16.7 (16.7 to 16.7) |
|  | after | 135 (126 to 139), +7.5% | 144 (135 to 149), +7.2% | 16.7 (16.7 to 16.7), +0.0% |

Median of 7 runs of each build in turn (fastest to slowest) on 2026-12-20: Intel(R) Xeon(R) Processor @ 3.60GHz, 4 cores, 4 GB, Linux 6.1.189; load 1.4 before, 1.7 after. Commands: `nagz DIR --threads N`, with `--cache FILE` and with `--base HEAD`. Findings: the same.

The first build of the branch took 5.9 s on simee with 4 threads (+95%): `cognitive_complexity` walked every function and `exit` looked every call up.
Now a function is walked only when its tokens can score over the threshold, `exit`, `Option` and the attribute are asked of the file's tokens once,
and a lint that needs a block's items looks at blocks that have one. The nagz-only findings on the 260 crates and the 17 repositories were the same
before and after those changes (54,718 lines of output compared).

### Last corpora run

Run on 2026-12-20, Apple M3 Max, 16 cores and 128 GB, toolchain 1.100.1, the 48 ported lints (after #40),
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
| pgmig | 0 / 0 / 0 | 13 / 0 / 0 | 70 ms |
| release-plan | 0 / 0 / 0 | 1 / 0 / 0 | 13 ms |
| repo-rules | 0 / 0 / 0 | 0 / 0 / 0 | 7 ms |
| reseetz | 0 / 0 / 0 | 0 / 0 / 0 | 32 ms |
| rust-build | 0 / 0 / 0 | 2 / 0 / 0 | 17 ms |
| simee | 2 / 0 / 0 | 4873 / 174 / 13 | 326 ms |
| spectra | 0 / 0 / 0 | 786 / 12 / 1 | 402 ms |
| tot | 0 / 0 / 0 | 0 / 0 / 0 | 21 ms |

A row of zeros says little: that repository's main has no site of a ported lint, so it can show a false finding but
no miss. The differences:

- Nothing at the repositories' own levels differs now: spectra's `needless_range_loop` finding is gone.
- The 186 that only nagz gives (simee 174, spectra 12) are code under a `cfg` that is off on a Mac (`target_os = "linux"`,
  `windows`, `not(target_os = "macos")`, a feature that isn't on), which clippy didn't compile.
- The 14 that only clippy gives (simee 13, spectra 1) are all `unsafe_code` in a macro's definition or arguments
  (`assert_eq!(unsafe { .. }, 0)`, `vec![unsafe { .. }; n]`, `macro_rules!` bodies), which `Lint::gap` says nagz doesn't see.
- The record is from 2026-12-20 at nagz e7a331a, the Mac above. The corpora's checkouts were outside the nagz folder:
  inside it clippy reads nagz's `clippy.toml` (`allow-unwrap-in-tests`) and drops 3,800 of simee's `unwrap_used` sites.
  The times in the table are from the earlier run and were not measured again.

`nagz <simee at the pin> [--cache FILE]` on 2026-12-19, a 4 vCPU, 15 GB VM (Intel Xeon @ 2.30GHz), 1632 files, 4
threads, three runs each: 0.84 to 0.89 s with no cache, 0.13 to 0.15 s with every file in the cache.

The lints that read a whole crate, `missing_safety_doc` and `duplicate_mod`, have no finding on simee, and cost less
than the runs differ by. The same command with `--threads 4` on 2026-12-20, Apple M3 Max, under other load, three runs
each: 0.74 to 0.84 s with no cache and 0.12 to 0.15 s cached, where the version without them (cfb8672) takes 0.76 to
0.79 s and 0.18 to 0.19 s. They cost more on a crate of many small modules: `nagz web-sys-0.3.107 --threads 4` (1,727
files, from crates.io) takes 0.16 s with no cache, and 0.11 to 0.12 s without them.

The 35 lints of `src/syntax/` have no finding on simee. On 2026-12-20, Apple M3 Max, under other load (load average 15),
three runs each with no cache, `--threads 4` takes 0.82 to 0.84 s, where the version without them (d783a5c) takes 0.72 s.

## Speed

What a lint costs is counted, not timed, so that a busy machine can't change the answer: the test `speed` (`src/speed.rs`)
runs nagz on one thread over five of its own files as they were at 05c0866 (`tests/speed/corpus/`, which no change edits)
and counts the calls of each lint and the allocations in them. The parser's tree allocates every node and token that a walk
visits, so a lint that looks at more counts more. Work that allocates nothing, such as a search in a string, isn't seen.

Lints are called through `work::metered`, which is nothing outside the tests. `tests/speed/record.toml` has a line for each
meter: its count, how many lints are in it and, where needed, `why`. `cargo t` fails when

- a meter counts over 2% more than its line,
- a meter has no line, or the lines don't have every lint,
- a line has more than the `budget` for each of its lints and no `why`.

`NAGZ_SPEED_UPDATE=1 cargo t no_meter_counts` writes the counts; the number of lints and the `why` are written by hand. On a
pull request CI compares the lines with the base's (`scripts/speed.py record --base REV`): one goes up only with a new
`why`, or by the budget of the lints it got. CI prints the table in the run's summary. `NAGZ_SPEED_ON=DIR cargo t
no_meter_counts --no-capture` prints it for a workspace of yours, and judges nothing.

Times are for people to read. A pull request that ports lints or changes the engine shows this table:

```bash
scripts/speed.py table --before <main's target/release/nagz> --after target/release/nagz --large <checkout> --small <checkout>
```

Measured on 2026-12-20, Apple M3 Max, 16 cores, load 11 to 17, 85 lints, release builds, `scripts/speed.py table` (10 runs of
each build in turn; medians; instructions from `/usr/bin/time -l`), main at 58646e2 before and this change after:

| workspace | no cache, 4 threads | no cache, 1 thread | cached | one file changed (`--base HEAD`) | peak memory, no cache |
|---|--:|--:|--:|--:|--:|
| large (1,859 files) | 1.23 to 1.12 s; 69.1 to 59.6 G instructions | 4.17 to 3.69 s | 0.20 s | 0.69 to 0.68 s | 121 to 126 MB |
| small (11 files) | 31 to 31 ms; 594 to 506 M instructions | 57 to 45 ms | 14 ms | 168 to 152 ms | 10 MB |

Without a cache the lints are 55% of the instructions on the large workspace, 0.39 G each on average (each meter turned
off in turn, three runs). The counts are the same in every run on one machine; instructions vary by up to 0.6%.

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
