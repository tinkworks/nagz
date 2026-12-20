# patched/

Two crates from crates.io with one change each, which `Cargo.toml`'s `[patch.crates-io]` uses:

| crate | published as | our change |
|---|---|---|
| `salsa-0.28.7/` | salsa 0.28.7 | `patches/salsa-0.28.7.patch`: each execution of a query gets a number |
| `ra_ap_hir_ty-0.0.372/` | rust-analyzer's `ra_ap_hir_ty` 0.0.372 | `patches/ra_ap_hir_ty-0.0.372.patch`: the trait solver's cache is one per execution |

**Origin.** The `.crate` files at `https://static.crates.io/crates/<name>/<name>-<version>.crate`, with the SHA-256s in
`scripts/patched_crates.sh`, and the patches in `patches/`. `../README.md` says why: "The patch".

**Terms.** salsa is Apache-2.0 or MIT and `ra_ap_hir_ty` is MIT or Apache-2.0 (`license` in each `Cargo.toml`); the patches
are under the same terms. salsa's `.crate` has its license files (`salsa-0.28.7/LICENSE-*`). `ra_ap_hir_ty`'s has none, so
rust-analyzer's own are here, from `rust-lang/rust-analyzer`'s `LICENSE-MIT` (SHA-256 `23f18e03…cca3`) and `LICENSE-APACHE`
(`62c7a1e3…636a`) on 2026-12-20: `LICENSE-MIT-rust-analyzer`, `LICENSE-APACHE-rust-analyzer`. The crates are committed so
that `cargo build` and `cargo install --git` work without a script first.

**Nobody edits it by hand.** It is code from other projects and not nagz's own: the checks of our own code (typos, the
rule against `unsafe`, nagz on itself) skip it by this path. Change `patches/` and run `scripts/patched_crates.sh`, which
makes this again; `scripts/patched_crates.sh --check` (CI's `policy` job) makes it somewhere else and fails on any
difference.
