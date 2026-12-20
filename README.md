# nagz

A standalone Rust linter that matches clippy's findings, on rust-analyzer's parser. This is its first tier: the
lints that need a parse and nothing else, 13 of clippy's and rustc's, with a content-hash cache. Design, tiers and the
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
```

Exit codes: 0 nothing at deny, 1 a finding at deny, 2 a bad argument, 3 git couldn't answer (not a checkout, an
unknown revision), 4 nothing at deny, but a file wasn't checked. That is one that isn't UTF-8 text, whose code may
nest deeper than 64,000 tokens, or whose modules and function bodies nest more than 32 deep: an error on stderr names
it, and the side with `--base`, and the other files are checked.

### A change against its base

`--base` lints, on both sides, only the files the change can reach: the files it changed, every file under a changed
`Cargo.toml` or `clippy.toml` or in the package of a changed crate root, and every file in and below the directory of
a changed file whose `mod`s or inner attributes changed (the whole package when its `mod`s have a `#[path]`). Symlinked
files are skipped on both sides, as in a full run, and a base file git can't give is an error (exit 3). The base side is read from git's
object store, the head side is the working tree with untracked files. Findings are counted by lint, file and item path
(`impl Foo::bar`), not by line, so a finding that an edit above it moved isn't new; a finding is printed when its
count under that key rose. A renamed file is a deleted one and a new one. `lint_change` does the same on any two
`Files`, such as `Memory` for a caller holding the change's texts. A property test (`tests/change.rs`) checks that it
equals a full run on the head minus a full run on the base, over random workspaces and edits.

Two of this tier's lints read their file's whole crate: `missing_safety_doc` (does the crate export the function?) and
`duplicate_mod` (is the file loaded twice?). On a change they run on every file of the packages it reaches, and a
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

## The parity scoreboard

```bash
python3 -I scripts/scoreboard.py fixtures --check            # the fixtures: what CI runs on every pull request
python3 -I scripts/scoreboard.py simee /path/to/simee        # simee at the pin, by hand or weekly (scoreboard.yml)
python3 -I scripts/scoreboard.py simee /path/to/simee --force-warn clippy::unwrap_used,clippy::type_complexity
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
- **simee** (`scoreboard/simee.pin`): [auto-mobile-oss/simee](https://github.com/auto-mobile-oss/simee) at a pinned
  commit, `cargo clippy --all-targets --profile ci` at simee's own levels. The lints clippy reports there have a
  seeded fixture each (`fixtures/seeded/`), so false negatives can be counted on a tree that has no other defect.
  `--force-warn LINT,LINT` runs both tools with those lints at warn everywhere, allowed or not, and counts the files
  clippy compiled: simee allows thousands of sites, and this is where a miss among them shows.

- **Replay** (`replay`): the findings that mattered. It finds the commits that removed a clippy finding their
  parent had (on main, and with `--prs` on every pull request's commits, up to the pin's date), runs
  `nagz --base` on the parent against where its change starts, and counts per lint the fixed findings, those nagz
  caught, those it missed and what it added that clippy didn't. Clippy runs only on the packages the commit changed,
  and its answers are kept by tree in `target/scoreboard/replay-cache.json`. The weekly run fails when a lint's recall
  falls below `scoreboard/simee-replay.json`. simee's main is squash-merged behind its own clippy check, so its fixes
  are almost all on pull requests (#12).

Known limits of the numbers: clippy sees one `cfg` set, and nagz sees every file and evaluates no `cfg`.

Lint levels stack as rustc's do (`fixtures/levels.rs.txt`): `Cargo.toml`'s `[lints]` (group names such as
`restriction` included, in `priority` order), then the crate root's inner attributes, the `mod`s above the file
(the module tree, `src/modtree.rs`), the file's own and each item's. The innermost `allow`, `expect`, `warn`,
`deny` or `forbid` naming the lint or one of its groups decides, and nothing lowers `forbid`. The nearest
`clippy.toml` gives the thresholds, `allow-unwrap-in-tests`, `allow-unwrap-in-consts`, `allow-dbg-in-tests` and
`check-private-items`.

### Last fixtures run

Run on 2026-12-20, Apple M3 Max, 16 cores and 128 GB, toolchain 1.100.1, command above:

| lint | both | nagz only (false positives) | clippy only (false negatives) | |
|---|--:|--:|--:|---|
| `clippy::byte_char_slices` | 26 | 0 | 0 | parity |
| `clippy::dbg_macro` | 6 | 0 | 0 | parity |
| `clippy::duplicate_mod` | 6 | 0 | 0 | parity |
| `clippy::missing_safety_doc` | 38 | 0 | 0 | parity |
| `clippy::needless_bool` | 5 | 0 | 0 | parity |
| `clippy::needless_range_loop` | 4 | 0 | 0 | parity |
| `clippy::needless_return` | 7 | 0 | 0 | parity |
| `clippy::redundant_field_names` | 1 | 0 | 0 | parity |
| `clippy::todo` | 2 | 0 | 0 | parity |
| `clippy::too_many_arguments` | 2 | 0 | 0 | parity |
| `clippy::type_complexity` | 14 | 0 | 0 | parity |
| `clippy::unwrap_used` | 58 | 0 | 0 | parity |
| `unsafe_code` | 5 | 0 | 0 | parity |
| **all** | **174** | **0** | **0** | |

### Last simee run

Run by hand on 2026-12-19, a 4 vCPU, 15 GB VM (Intel Xeon @ 2.30GHz), toolchain 1.100.1,
`python3 -I scripts/scoreboard.py simee <checkout at the pin>`:

| lint | both | nagz only (false positives) | clippy only (false negatives) | |
|---|--:|--:|--:|---|
| `clippy::needless_bool` | 1 | 0 | 0 | parity |
| `clippy::needless_range_loop` | 1 | 0 | 0 | parity |
| **all** | **2** | **0** | **0** | |

At the pin, nagz and clippy give the same findings on simee's code, at simee's lint levels: the two real findings
(`crates/sim-api/src/physical.rs`, `crates/sim-body/src/body/tests.rs`) and nothing else. That is one corpus at one
commit, not parity with clippy in general: nagz ported 11 lints then, and simee's levels turn on only some of clippy's.

Every site of the lints below, allowed or not, at the same pin (2026-12-19, Apple M3 Max, toolchain 1.100.1,
`scoreboard.py simee <checkout> --force-warn clippy::byte_char_slices,clippy::dbg_macro,clippy::todo,clippy::too_many_arguments,clippy::type_complexity,clippy::unwrap_used`):

| lint | both | nagz only (false positives) | clippy only (false negatives) | |
|---|--:|--:|--:|---|
| `clippy::too_many_arguments` | 38 | 0 | 0 | parity |
| `clippy::type_complexity` | 2 | 1 | 0 |  |
| `clippy::unwrap_used` | 3982 | 34 | 0 |  |
| **all** | **4022** | **35** | **0** | |

The 35 are code under a `cfg` that is off on a Mac (`target_os = "linux"` and the like), which clippy didn't compile.

`nagz <simee at the pin> [--cache FILE]` on the same VM, 1632 files, 4 threads, three runs each: 0.84 to 0.89 s with
no cache, 0.13 to 0.15 s with every file in the cache.

The lints that read a whole crate, `missing_safety_doc` and `duplicate_mod`, have no finding on simee, and cost less
than the runs differ by. The same command with `--threads 4` on 2026-12-20, Apple M3 Max, under other load, three runs
each: 0.74 to 0.84 s with no cache and 0.12 to 0.15 s cached, where the version without them (cfb8672) takes 0.76 to
0.79 s and 0.18 to 0.19 s. They cost more on a crate of many small modules: `nagz web-sys-0.3.107 --threads 4` (1,727
files, from crates.io) takes 0.16 s with no cache, and 0.11 to 0.12 s without them.

## License

Licensed under the [Functional Source License, Version 1.1, ALv2 Future License](LICENSE-FSL.md) (FSL-1.1-ALv2).

### Last simee replay

Run by hand on 2026-12-20, 4 vCPU and 15 GB (Intel Xeon @ 2.30GHz), toolchain 1.100.1, on a blobless clone of simee
with its pull requests, `python3 -I scripts/scoreboard.py replay <clone> --prs --jobs 4`: 90 candidate commits up to
the pin, 8 of them fix commits (all on pull requests; none on main), 3 skipped because a side didn't compile. About
2 hours cold, 1.5 minutes again with the clippy answers cached. The run predates the merge with main in #24, so its
counts aren't those of the nagz on main.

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
