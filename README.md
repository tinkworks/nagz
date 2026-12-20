# nagz

A standalone Rust linter that matches clippy's findings, on rust-analyzer's parser. This is its first tier: the
lints that need a parse and nothing else, 11 of clippy's and rustc's, with a content-hash cache. Design, tiers and the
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
nagz <root> --force-warn clippy::todo      # every place the lint fires, allowed or not (repeatable)
```

## The parity scoreboard

```bash
python3 -I scripts/scoreboard.py fixtures --check            # the fixtures: what CI runs on every pull request
python3 -I scripts/scoreboard.py simee /path/to/simee        # simee at the pin, by hand or weekly (scoreboard.yml)
python3 -I scripts/scoreboard.py simee /path/to/simee --force-warn clippy::unwrap_used,clippy::type_complexity
```

It runs real clippy (the toolchain in `rust-toolchain.toml`, the same lint levels) and nagz over one corpus and
prints, per lint, the findings both give, the findings only nagz gives (false positives) and the findings only
clippy gives (false negatives). A finding is a file, a line and a lint. It writes `target/scoreboard/<corpus>.json`
and `<corpus>.md`. Two findings of one lint on one line count once.

- **Fixtures** (`fixtures/`): each file marks, with `//~ lint`, where real clippy fires (`//~^^ lint` marks the line
  two above, for a lint whose span a comment would break). The run fails if clippy doesn't fire at a mark. Clippy
  findings that no mark names are counted as clippy-only. `scoreboard/fixtures.json` is the last accepted result:
  CI fails when a lint that was at parity with clippy no longer is.
- **simee** (`scoreboard/simee.pin`): [auto-mobile-oss/simee](https://github.com/auto-mobile-oss/simee) at a pinned
  commit, `cargo clippy --all-targets --profile ci` at simee's own levels. The lints clippy reports there have a
  seeded fixture each (`fixtures/seeded/`), so false negatives can be counted on a tree that has no other defect.
  `--force-warn LINT,LINT` runs both tools with those lints at warn everywhere, allowed or not, and counts the files
  clippy compiled: simee allows thousands of sites, and this is where a miss among them shows.

Known limits of the numbers: clippy sees one `cfg` set, and nagz sees every file and evaluates no `cfg`.

Lint levels stack as rustc's do (`fixtures/levels.rs.txt`): `Cargo.toml`'s `[lints]` (group names such as
`restriction` included, in `priority` order), then the crate root's inner attributes, the `mod`s above the file
(the module tree, `src/modtree.rs`), the file's own and each item's. The innermost `allow`, `expect`, `warn`,
`deny` or `forbid` naming the lint or one of its groups decides, and nothing lowers `forbid`. The nearest
`clippy.toml` gives the thresholds and `allow-unwrap-in-tests` and `allow-dbg-in-tests`.

### Last fixtures run

Run on 2026-12-19, Apple M3 Max, 16 cores and 128 GB, toolchain 1.100.1, command above:

| lint | both | nagz only (false positives) | clippy only (false negatives) | |
|---|--:|--:|--:|---|
| `clippy::byte_char_slices` | 15 | 0 | 0 | parity |
| `clippy::dbg_macro` | 3 | 0 | 0 | parity |
| `clippy::missing_safety_doc` | 0 | 0 | 2 |  |
| `clippy::needless_bool` | 5 | 0 | 0 | parity |
| `clippy::needless_range_loop` | 4 | 0 | 0 | parity |
| `clippy::needless_return` | 7 | 0 | 0 | parity |
| `clippy::redundant_field_names` | 1 | 0 | 0 | parity |
| `clippy::todo` | 2 | 0 | 0 | parity |
| `clippy::too_many_arguments` | 2 | 0 | 0 | parity |
| `clippy::type_complexity` | 14 | 0 | 0 | parity |
| `clippy::unwrap_used` | 12 | 0 | 0 | parity |
| `unsafe_code` | 4 | 0 | 0 | parity |
| **all** | **69** | **0** | **2** | |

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
commit, not parity with clippy in general: nagz ports 11 lints, and simee's levels turn on only some of clippy's.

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

## License

Licensed under the [Functional Source License, Version 1.1, ALv2 Future License](LICENSE-FSL.md) (FSL-1.1-ALv2).
