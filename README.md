# nagz

A standalone Rust linter that matches clippy's findings, on rust-analyzer's parser. This is its first tier: the
lints that need a parse and nothing else, 8 of clippy's, with a content-hash cache. Design, tiers and the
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
```

## The parity scoreboard

```bash
python3 -I scripts/scoreboard.py fixtures --check            # the fixtures: what CI runs on every pull request
python3 -I scripts/scoreboard.py simee /path/to/simee        # simee at the pin, by hand or weekly (scoreboard.yml)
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

Known limits of the numbers: clippy sees one `cfg` set (nagz sees every file and evaluates no `cfg`), and nagz
raises lint levels from `Cargo.toml` only, not from `#![warn(..)]` or `#![deny(..)]` in a file, which is why a
fixture crate sets them in a manifest. An `allow` or `expect` lowers a level wherever it is: on an item, at the
top of a file, or on a `mod` above the file (the module tree, `src/modtree.rs`).

### Last fixtures run

Run at the commit this README was written in, 4 vCPU and 8 GB (Intel Xeon @ 2.20GHz), toolchain 1.100.1, command above:

| lint | both | nagz only (false positives) | clippy only (false negatives) | |
|---|--:|--:|--:|---|
| `clippy::dbg_macro` | 1 | 0 | 0 | parity |
| `clippy::missing_safety_doc` | 0 | 0 | 2 |  |
| `clippy::needless_bool` | 0 | 0 | 3 |  |
| `clippy::needless_range_loop` | 0 | 0 | 2 |  |
| `clippy::needless_return` | 4 | 0 | 0 | parity |
| `clippy::redundant_field_names` | 1 | 0 | 0 | parity |
| `clippy::todo` | 1 | 0 | 0 | parity |
| `clippy::too_many_arguments` | 2 | 0 | 0 | parity |
| `clippy::type_complexity` | 2 | 0 | 0 | parity |
| `clippy::unwrap_used` | 2 | 0 | 0 | parity |
| `unsafe_code` | 4 | 0 | 0 | parity |
| **all** | **17** | **0** | **7** | |

### Last simee run

Run by hand on 2026-12-19, a 4 vCPU, 15 GB VM (Intel Xeon @ 2.30GHz), toolchain 1.100.1,
`python3 -I scripts/scoreboard.py simee <checkout at the pin>` (1 min 36 s of wall time with a cold clippy build):

| lint | both | nagz only (false positives) | clippy only (false negatives) | |
|---|--:|--:|--:|---|
| `clippy::needless_bool` | 0 | 0 | 1 |  |
| `clippy::needless_range_loop` | 0 | 0 | 1 |  |
| **all** | **0** | **0** | **2** | |

nagz gives clippy's answer on simee's code: no finding clippy doesn't give. The two clippy-only findings are real,
in `crates/sim-body/src/body/tests.rs` and `crates/sim-api/src/physical.rs`: lints nagz doesn't port yet. Before
tier 2 (tinkworks/nagz#2) nagz gave 78 false positives here, from a crate-level `allow` in one file that covers a
child file, and from `return`s under `cfg`s.

`nagz <simee at the pin> [--cache FILE]` on the same VM, 1634 files, 4 threads, three runs each: 0.81 to 0.92 s with
no cache, 0.12 to 0.14 s with every file in the cache.

## License

Licensed under the [Functional Source License, Version 1.1, ALv2 Future License](LICENSE-FSL.md) (FSL-1.1-ALv2).
