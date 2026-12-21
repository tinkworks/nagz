# patched/

Two crates from crates.io with our changes, which `Cargo.toml`'s `[patch.crates-io]` uses:

| crate | published as | our change |
|---|---|---|
| `salsa-0.28.7/` | salsa 0.28.7 | `patches/salsa-0.28.7.patch`: each execution of a query gets a number; a count of the process's databases, and `with_only_database` |
| `ra_ap_hir_ty-0.0.372/` | rust-analyzer's `ra_ap_hir_ty` 0.0.372 | `patches/ra_ap_hir_ty-0.0.372.patch`: the trait solver's cache is one per execution; `next_solver::collect_garbage`, the one safe entry to `unsafe` `collect_ty_garbage` |

**Origin.** The `.crate` files at `https://static.crates.io/crates/<name>/<name>-<version>.crate`, with the SHA-256s in
`scripts/patched_crates.sh`, and the patches in `patches/`. `../README.md` says why: "The patch".

**Terms.** salsa is Apache-2.0 or MIT and `ra_ap_hir_ty` is MIT or Apache-2.0 (`license` in each `Cargo.toml`); the patches
are under the same terms. salsa's `.crate` has its license files (`salsa-0.28.7/LICENSE-*`). `ra_ap_hir_ty`'s has none, so
rust-analyzer's own are here, from `rust-lang/rust-analyzer`'s `LICENSE-MIT` (SHA-256 `23f18e03…cca3`) and `LICENSE-APACHE`
(`62c7a1e3…636a`) on 2026-12-20: `LICENSE-MIT-rust-analyzer`, `LICENSE-APACHE-rust-analyzer`. The crates are committed so
that `cargo build` and `cargo install --git` work without a script first.

**The one `unsafe` call that is ours** (the owner's decision of 2026-12-20, tinkworks/nagz#19): `next_solver::collect_garbage(&mut db)`
in `ra_ap_hir_ty`, which frees the interned types, constants and generic arguments that only a collection frees, so that a
process that makes edits that differ in their types levels off. It calls rust-analyzer's own `unsafe fn collect_ty_garbage`,
whose precondition its doc gives as "no other database", and `&mut` on this one. The collection frees every interned value
that nothing holds a strong reference to, so what it needs is that no such value (a borrowed `Ty<'db>` and the like) is
alive outside a memo, on any thread. The wrapper makes that hold by construction:

- No other database: salsa's patch counts the databases of the process (each `Zalsa`, which all handles on a database share,
  from before it is made until it is dropped) under one lock, and `salsa::with_only_database` runs the collection only at a
  count of one, holding that lock, so no database is made or dropped meanwhile. At any other count `collect_garbage` does
  nothing and returns `false`.
- No query on this database: it first takes salsa's `&mut` access (`trigger_lru_eviction`), which waits until every other
  handle is dropped, and holds `&mut db` until the collection ends, so no handle is made meanwhile; a query on this thread would
  hold `&db`.
- No type outside a memo: a type of the database borrows it, so the caller can't carry one across `&mut db`. This thread's
  solver cache is cleared. Another thread's may outlive the call, and a solver call outside any query is the same execution,
  `(0, 0)`, at the same revision before and after it, so the patch numbers the collections: each cache keeps the number it
  was made under, the number changes before anything is freed, and a cache of an older number is dropped unread before
  any cache is picked.

nagz's own code keeps `#![deny(unsafe_code)]`; the SAFETY comment at the call says the same.

**Nobody edits it by hand.** It is code from other projects and not nagz's own: the checks of our own code (typos, the
rule against `unsafe`, nagz on itself) skip it by this path. Change `patches/` and run `scripts/patched_crates.sh`, which
makes this again; `scripts/patched_crates.sh --check` (CI's `policy` job) makes it somewhere else and fails on any
difference.
