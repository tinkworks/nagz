# nagz

A standalone Rust linter that matches clippy's findings, on rust-analyzer's parser. This is its first tier: the
lints that need a parse and nothing else, 111 of clippy's and rustc's, with a content-hash cache. Design, tiers and the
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
is one), 3 git couldn't answer (not a checkout, an unknown revision), 4 nothing at deny, but something wasn't checked, or
not as clippy would have: stderr names it and says why. That is one of:

- a file of a crate that isn't UTF-8 text, or a directory that can't be listed and may hold one;
- a module or a target outside of the root, also by a symbolic link, and a member or a directory of targets (`tests/`,
  `examples/`, `src/bin/` and the like) that is a link out of the root or to nothing: run nagz on the directory that holds
  both;
- a `mod` with no file, by its name, a `#[path]` or a `cfg_attr(.., path = ..)`, in any file a crate or a build script
  can reach, which rustc refuses (E0583). Which targets lack it is read from a table of what `rustc --print cfg` 1.100.1
  says of each of its 332 targets ([`src/cfg-of-targets.txt`](src/cfg-of-targets.txt), made by
  `scripts/target-cfgs.sh`), with `debug_assertions` and `overflow_checks` on, as in the profile `cargo clippy` builds,
  and features, `test` and names the table doesn't know free. A target with `required-features` is judged with them on,
  as `--all-features` builds it. A value is read as rustc reads it (`r"64"`, `"\x364"`), and one that can't be read,
  such as `b"64"`, may be anything. When every target lacks it, it is this error. When only
  some do, such as `#[cfg(windows)] mod w;`, it is a warning that names how many and one of them: a crate may refuse those
  targets with `compile_error!`. When none does, such as `cfg(any())` or `cfg(not(debug_assertions))`, it is nothing;
- a file that a crate has in more ways than nagz follows (64), or below more than 64 files or 128 modules;
- a file that nests too deep to be parsed without a risk for the stack: more than 1,000 nodes of the syntax tree in each
  other (some hundred brackets or blocks, or a chain of about 1,000 operators or calls), 128 blocks and modules, or text
  that may be as deep. The deepest of 32,121 files from 760 crates of crates.io has 326, and none was refused (2026-12-20,
  Apple M3 Max, `nesting::tree` on each);
- a `Cargo.toml` or `clippy.toml` that cargo or clippy 1.100.1 refuses: no TOML, a level that isn't `allow`, `warn`,
  `deny` or `forbid`, `[lints] workspace = true` without a `[workspace.lints]` in the root, a member or a target's
  file that isn't there, a directory with no `Cargo.toml` that a pattern in `members` matches (any `crates/**` matches
  `crates/` itself), a key that clippy doesn't have. `src/manifest.rs` has the list. The files are linted at the levels
  that could be read.

`--doc-links` has its own 4 and 5, below.

What cargo or clippy only warns about, such as `unwrap-used` for `unwrap_used`, is a warning on stderr. A lint's name that
neither has is none: nagz can't tell a typing error from a lint that it doesn't port.

Like cargo and rustc, nagz follows a symbolic link, a `mod`, a `#[path]` and a workspace member wherever they lead in the
root, an inline module's `#[path]` and `cfg_attr(.., path = ..)` included. Nothing else in `target/`, `vendor/`, `node_modules/` or a hidden directory is
looked at, and a `**` in `members` isn't followed into one.

### Use it in a repository

The goal is nagz in place of clippy in every tinkworks repository and in simee. It isn't there yet: it ports 111 lints,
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
that those load, however many `#[path]`s away. A symbolic link's file changes with the one it leads to. A base file git
can't give is an error (exit 3), and a module that git ignores isn't seen. The base side is read from git's object store, the head side is the working tree with untracked files. Findings are counted by lint, file and item path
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
nearly triggers 38 of the 111 ported lints (`byte_char_slices`, `dbg_macro`, `duplicate_mod`, `missing_safety_doc`, `needless_bool`,
`needless_range_loop`, `needless_return`, `redundant_field_names`, `todo`, `too_many_arguments`, `type_complexity`, `unsafe_code`,
`unwrap_used` and 25 of batch 12: the doc, name, import, lifetime and number lints); the other 73 are not generated. A failure is shrunk to the fewest modules, items and attributes and printed with the crate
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
`check-private-items`, `excessive-nesting-threshold`, `lint-commented-code`, `standard-macro-braces`,
`unreadable-literal-lint-fractions` and an `msrv` (before 1.17 for `redundant_static_lifetimes`, and the Rust that
`collapsible_if`, `manual_noop_waker`, `manual_take` and `some_filter` need; `rust-version` in `Cargo.toml` is the `msrv`
where `clippy.toml` has none, and a `#[clippy::msrv = ".."]` is nearer than both). The package's `edition` is the edition
(`block_scrutinee`, `collapsible_if`, `single_element_loop` and `unused_unit` look at it).

### Last fixtures run

Run on 2026-12-21 on a 4 vCPU, 4 GB Linux VM (Intel Xeon @ 3.60GHz), toolchain 1.100.1, command above; a count of findings doesn't depend on the
machine. 114 fixtures, 2467 seeded findings.

| lint | both | nagz only (false positives) | clippy only (false negatives) | |
|---|--:|--:|--:|---|
| `clippy::almost_complete_range` | 16 | 0 | 0 | parity |
| `clippy::approx_constant` | 80 | 0 | 0 | parity |
| `clippy::block_scrutinee` | 8 | 0 | 0 | parity |
| `clippy::blocks_in_conditions` | 22 | 0 | 0 | parity |
| `clippy::borrowed_box` | 45 | 0 | 0 | parity |
| `clippy::builtin_type_shadow` | 10 | 0 | 0 | parity |
| `clippy::byte_char_slices` | 24 | 0 | 0 | parity |
| `clippy::chars_last_cmp` | 27 | 0 | 0 | parity |
| `clippy::chars_next_cmp` | 22 | 0 | 0 | parity |
| `clippy::checked_conversions` | 39 | 0 | 0 | parity |
| `clippy::cmp_null` | 33 | 0 | 0 | parity |
| `clippy::collapsible_if` | 20 | 0 | 0 | parity |
| `clippy::crate_in_macro_def` | 4 | 0 | 0 | parity |
| `clippy::dbg_macro` | 6 | 0 | 0 | parity |
| `clippy::default_instead_of_iter_empty` | 22 | 0 | 0 | parity |
| `clippy::doc_broken_link` | 7 | 0 | 0 | parity |
| `clippy::doc_lazy_continuation` | 12 | 0 | 0 | parity |
| `clippy::doc_link_with_quotes` | 9 | 0 | 0 | parity |
| `clippy::doc_markdown` | 19 | 0 | 0 | parity |
| `clippy::doc_nested_refdefs` | 10 | 0 | 0 | parity |
| `clippy::doc_overindented_list_items` | 9 | 0 | 0 | parity |
| `clippy::double_comparisons` | 37 | 0 | 0 | parity |
| `clippy::double_parens` | 22 | 0 | 0 | parity |
| `clippy::duplicate_mod` | 6 | 0 | 0 | parity |
| `clippy::elidable_lifetime_names` | 47 | 0 | 0 | parity |
| `clippy::empty_docs` | 16 | 0 | 0 | parity |
| `clippy::empty_line_after_doc_comments` | 21 | 0 | 0 | parity |
| `clippy::empty_line_after_outer_attr` | 21 | 0 | 0 | parity |
| `clippy::empty_loop` | 14 | 0 | 0 | parity |
| `clippy::enum_glob_use` | 8 | 0 | 4 |  |
| `clippy::excessive_nesting` | 32 | 0 | 0 | parity |
| `clippy::explicit_write` | 30 | 0 | 0 | parity |
| `clippy::extra_unused_lifetimes` | 31 | 0 | 0 | parity |
| `clippy::if_same_then_else` | 126 | 0 | 0 | parity |
| `clippy::inconsistent_digit_grouping` | 15 | 0 | 0 | parity |
| `clippy::infallible_destructuring_match` | 13 | 0 | 0 | parity |
| `clippy::init_numbered_fields` | 44 | 0 | 0 | parity |
| `clippy::int_plus_one` | 16 | 0 | 0 | parity |
| `clippy::just_underscores_and_digits` | 21 | 0 | 0 | parity |
| `clippy::legacy_numeric_constants` | 59 | 0 | 0 | parity |
| `clippy::let_with_type_underscore` | 8 | 0 | 0 | parity |
| `clippy::linkedlist` | 45 | 0 | 0 | parity |
| `clippy::manual_c_str_literals` | 61 | 0 | 0 | parity |
| `clippy::manual_noop_waker` | 7 | 0 | 0 | parity |
| `clippy::manual_range_patterns` | 21 | 0 | 0 | parity |
| `clippy::manual_take` | 8 | 0 | 0 | parity |
| `clippy::many_single_char_names` | 236 | 0 | 0 | parity |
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
| `clippy::needless_lifetimes` | 99 | 0 | 0 | parity |
| `clippy::needless_parens_on_range_literals` | 30 | 0 | 0 | parity |
| `clippy::needless_pub_self` | 8 | 0 | 0 | parity |
| `clippy::needless_range_loop` | 11 | 0 | 0 | parity |
| `clippy::needless_return` | 10 | 0 | 0 | parity |
| `clippy::no_mangle_with_rust_abi` | 14 | 0 | 0 | parity |
| `clippy::nonstandard_macro_braces` | 15 | 0 | 0 | parity |
| `clippy::octal_escapes` | 10 | 0 | 0 | parity |
| `clippy::option_env_unwrap` | 6 | 0 | 0 | parity |
| `clippy::possible_missing_comma` | 8 | 0 | 0 | parity |
| `clippy::possible_missing_else` | 8 | 0 | 0 | parity |
| `clippy::precedence` | 16 | 0 | 0 | parity |
| `clippy::print_literal` | 76 | 0 | 0 | parity |
| `clippy::print_with_newline` | 29 | 0 | 0 | parity |
| `clippy::println_empty_string` | 14 | 0 | 0 | parity |
| `clippy::pub_underscore_fields` | 11 | 0 | 0 | parity |
| `clippy::redundant_at_rest_pattern` | 6 | 0 | 0 | parity |
| `clippy::redundant_field_names` | 1 | 0 | 0 | parity |
| `clippy::redundant_pattern` | 7 | 0 | 0 | parity |
| `clippy::redundant_static_lifetimes` | 14 | 0 | 0 | parity |
| `clippy::reserve_after_initialization` | 24 | 0 | 0 | parity |
| `clippy::same_functions_in_if_condition` | 40 | 0 | 0 | parity |
| `clippy::self_assignment` | 24 | 0 | 0 | parity |
| `clippy::similar_names` | 31 | 0 | 0 | parity |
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
| `clippy::unnested_or_patterns` | 42 | 0 | 0 | parity |
| `clippy::unsafe_removed_from_name` | 6 | 0 | 0 | parity |
| `clippy::unused_unit` | 34 | 0 | 0 | parity |
| `clippy::unusual_byte_groupings` | 8 | 0 | 0 | parity |
| `clippy::unwrap_used` | 42 | 0 | 0 | parity |
| `clippy::useless_concat` | 30 | 0 | 0 | parity |
| `clippy::verbose_bit_mask` | 24 | 0 | 0 | parity |
| `clippy::wildcard_imports` | 13 | 0 | 10 |  |
| `clippy::write_literal` | 78 | 0 | 0 | parity |
| `clippy::write_with_newline` | 29 | 0 | 0 | parity |
| `clippy::writeln_empty_string` | 14 | 0 | 0 | parity |
| `clippy::zero_prefixed_literal` | 15 | 0 | 0 | parity |
| `clippy::zero_ptr` | 31 | 0 | 0 | parity |
| `unsafe_code` | 16 | 0 | 0 | parity |
| **all** | **2680** | **0** | **14** | |

The lints of `src/syntax/` were also compared on crates.io's code (2026-12-20, Apple M3 Max): each of the 454 files of
a local cargo registry of 2,739 crates where one fired, as a crate of its own, against `clippy-driver --test` with its
`#[cfg]`s made true. clippy gave 4,153 of nagz's 4,163 findings, with the same line, column and message, and none that
nagz missed; the other 10 are code under a `cfg` that is off.

### Batch 12 on crates.io and on the tinkworks repositories

The 26 lints of batch 12 (the doc, name, import, lifetime, number and item lints; `macro_use_imports` says nothing, and its
`Lint::gap` says why) were compared with clippy 1.100.1 on 2026-12-21 on a 4 vCPU, 4 GB Linux VM (Intel Xeon @ 3.60GHz). Every
finding is `(file, line, column, lint, message)`, with every lint at warn wherever it fires (`--force-warn` on both sides).

- **crates.io**: `python3 -I scripts/registry.py run --nagz target/release/nagz --lints <the 26> --work DIR --target DIR --out
  result.json`, then `scripts/registry.py table --out result.json`, over the 901 crates of the VM's cargo registry; the ones that build
  offline are compared (the others need a dependency that the registry doesn't have). The registry has 1043 crates, 438 built offline, 5366 files read. Findings as both / nagz only / clippy only, by lint:

| lint | both | nagz only: `cfg` off | nagz only: test code | nagz only: file not read | nagz only: unexplained | clippy only |
|---|--:|--:|--:|--:|--:|--:|
| `checked_conversions` | 13 | 3 | 0 | 0 | 0 | 3 |
| `doc_lazy_continuation` | 549 | 1 | 0 | 112 | 0 | 2 |
| `doc_link_with_quotes` | 5 | 3 | 0 | 1 | 0 | 0 |
| `doc_markdown` | 6398 | 279 | 195 | 444 | 3 | 2266 |
| `doc_overindented_list_items` | 96 | 10 | 0 | 0 | 0 | 0 |
| `double_comparisons` | 0 | 0 | 1 | 0 | 0 | 0 |
| `elidable_lifetime_names` | 960 | 280 | 13 | 67 | 0 | 10 |
| `empty_docs` | 1 | 0 | 0 | 0 | 0 | 0 |
| `enum_glob_use` | 247 | 9 | 0 | 9 | 0 | 122 |
| `extra_unused_lifetimes` | 1 | 0 | 0 | 0 | 0 | 0 |
| `legacy_numeric_constants` | 93 | 6 | 6 | 0 | 0 | 44 |
| `linkedlist` | 0 | 0 | 0 | 2 | 0 | 0 |
| `many_single_char_names` | 383 | 22 | 44 | 1 | 0 | 44 |
| `needless_lifetimes` | 226 | 7 | 0 | 17 | 0 | 0 |
| `pub_underscore_fields` | 336 | 0 | 0 | 5385 | 0 | 1926 |
| `similar_names` | 35527 | 15 | 50 | 42 | 0 | 28 |
| `unnested_or_patterns` | 62 | 2 | 0 | 2 | 0 | 9 |
| `verbose_bit_mask` | 41 | 0 | 0 | 1 | 0 | 2 |
| `wildcard_imports` | 22 | 15 | 0 | 1 | 0 | 417 |

  What only nagz gives is code that clippy didn't compile on this host (README, "It reports code under a `cfg` that is off"):
  under a `cfg` or a feature that is off, in a module that is `#[cfg(test)]` (the test build needs dev-dependencies that the
  registry may lack), or in a file that no `mod` of the build loads. The three left are in code a `cfg` leaves out (rustix's
  `timespec` module, mio's `net`), which `-Zunpretty=expanded` shows is not compiled. What only clippy gives is code of a macro
  (the lints do not read what a macro writes or the arguments of a macro that isn't std's), docs by `#[doc = ..]` or
  `include_str!`, a glob into another file or another crate, and, for `pub_underscore_fields`, a type that a `pub use` makes
  reachable or a feature that clippy was given and nagz's default doesn't have.
- **The tinkworks repositories** at the pins of `scoreboard/*.pin` (main on 2026-12-20): `python3 -I scripts/scoreboard.py corpus
  brrrlift ci-setup ci-verdict erk lock-rules mek nagz one-unit pgmem pgmig release-plan repo-rules reseetz rust-build tot`, the
  `force-warn` table. At `fd91f17`: 15 repositories, 0 findings that clippy doesn't give. Both give `doc_markdown` 198, `many_single_char_names`
  46, `similar_names` 80, `unnested_or_patterns` 4 and `elidable_lifetime_names` 2; only clippy gives `enum_glob_use` 11 (globs
  of another file or crate) and one each of `doc_markdown`, `many_single_char_names` and `similar_names`. simee and spectra were not compared with clippy (clippy doesn't build them in 4 GB): nagz
  gives 3,346 and 494 findings of these lints on them at every site, and none of them at the repositories' own levels except
  those of `needless_range_loop` and `needless_bool`, which are not of this batch.
- **What nagz gives that clippy doesn't** is code that clippy didn't compile (README, "It reports code under a `cfg` that is off");
  the table says which. Three of the registry's are left that the script can't explain from the text (mio's `net.rs`, rustix's
  `timespec.rs`), and each is in a module that a `cfg` leaves out.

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

Batch 12 adds 26 lints to the 85 of main (06c7d63). Measured on 2026-12-21, Intel Xeon @ 3.60GHz, 4 vCPU, 4 GB, Linux 6.1, release
builds, `scripts/speed.py table --before <main's target/release/nagz> --after target/release/nagz --large <simee at its pin> --small
<one-unit at its pin> --reps 7` (medians of 7; the instructions are not read on Linux):

| workspace | no cache, 4 threads | no cache, 1 thread | cached | one file changed (`--base HEAD`) | peak memory, no cache |
|---|--:|--:|--:|--:|--:|
| large (1,833 files) | 2301 to 2919 ms (+27%) | 7674 to 10166 ms (+33%) | 622 to 634 ms (+2%) | 904 to 938 ms (+4%) | 128 to 149 MB |
| small (21 files) | 113 to 139 ms (+23%) | 195 to 238 ms (+22%) | 55.5 to 56.7 ms (+2%) | 188 to 192 ms (+2%) | 16.4 to 16.4 MB |

The findings of the two builds are the same at the default levels. The work is 206 k allocations on the speed corpus before and 301 k
after: the lints that look at every node first read the green tree for the word or the sign they need (`any_token`, which
allocates nothing), and those of the doc lints and the lifetime lints that read a whole item do so only for items that have docs or
declare a lifetime.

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
