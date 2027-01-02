# nagz

A standalone Rust linter that matches clippy's findings, on rust-analyzer's parser.

## Owner decisions

- **2026-12-19 — keep iterating on nagz until it matches clippy, and trade no coverage for speed**
  (tinkworks/mek#363). Every change is measured against clippy by the scoreboard, not by argument.
- **2026-12-20 — one `unsafe` call, in the patched `ra_ap_hir_ty` (`collect_garbage`), so that the type engine's memory
  levels off over edits that differ in their types** (tinkworks/nagz#19, PR #59). nagz's own code stays without `unsafe`.
  `spike/hir/patched/README.md` says why it is sound.

## Rules

- Work on a branch and open a pull request. Never push to `main`.
- A check answers in under a second. Work grows with the change or the named target, never with the
  size of the repository.
- Never report success for work that didn't happen: no match, no input or an unreadable file is an
  error with its own exit code.
- A new dependency needs a reason: `default-features = false`, only the features used, one version
  of every crate (`deny.toml`).
- No `unsafe`.
- A change to a lint or to the engine runs `scripts/scoreboard.py fixtures --check` and puts the table in
  the pull request. A lint at parity with clippy stays there; `--update` rewrites `scoreboard/fixtures.json`
  only when a number improves. A lint that is ported gets a fixture under `fixtures/` with `//~` marks that
  real clippy agrees with; a lint clippy reports on the simee corpus gets a seeded one, ported or not.
- A new lint is in preview, with nothing to do for it. It is proven when it is in `PROVEN` and has its evidence
  (README, "Proven and preview"): its own pull request.
  The README's table has each lint's state and what keeps it in preview: when one changes, `cargo test --lib write_the_readmes_table -- --ignored` writes it.
- A lint pull request shows what its lints cost: the work table that CI prints in the run's summary (the test `speed`), and
  the table of `scripts/speed.py table` with main's release build as `--before`. A lint is called through
  `work::metered`, has its name in one line of `tests/speed/record.toml` and stays in the budget there, or says `why` (README, "Speed").
  A lint looks at the node it is called on before anything else; it never walks the file.
  A family of `src/syntax/` says in `wants` which kinds of node it is for, and has a line in `FAMILIES`, with `of` its lints: it isn't run when none of them is on. What it needs of a whole
  file it reads once, with `walk::nodes`, not with `descendants` (README, "Speed").
- The simee corpus is pinned (`scoreboard/simee.pin`); moving the pin is its own pull request, with the
  new table.
- Unit tests live in the module. `tests/cli.rs` and `tests/cache_file.rs` run the built binary. Tests write only under
  `CARGO_TARGET_TMPDIR`.
- A number in the README names the machine, the date and the command that reproduces it.

## Validate

```bash
cargo fmt --check && cargo lint && cargo t
# A change to src/doclinks/ or src/types/ too (the tests need `rustup component add rust-src`):
cargo clippy --all-targets --features types -- -D warnings && cargo t --features types
```

CI also runs `cargo deny`, repo-rules (`repo-rules.toml`), lock-rules, `cargo shear`, actionlint, zizmor,
shellcheck and typos. `ci` is the one check to require. `ci/tools.txt` and `ci/tools.sha256` pin repo-rules and
lock-rules, released binaries that `scripts/pinned-binary.sh` downloads and checks; they are copied from the
template, so a bump is made there and copied out, never here.

## Map

- `src/` — the tool: `lints.rs` (the ported lints), `preview.rs` (which of them a run checks: proven, or in preview and turned on; and what it says of the others; the table `[workspace.metadata.nagz]`, `check-cfg-off` and `skip` too), `proven.rs` (`PROVEN`, and the check of its evidence, `scoreboard/proven.toml`), `source.rs` (one file), `expansion.rs` (what a file's own `macro_rules!` write, as trees that the lints are run on, with the place of each part: which lints have findings there is `Lint::within`; `shared_macros.rs` says which macros of the crate's other files a file may call by the name alone, `shared_macros/paths.rs` which a path names, `expansion/paths.rs` which of those a call is of; `expansion/rules.rs` matches a call against a `macro_rules!` and writes it out, for `metavars.rs` too; `library_macros.rs` has the macros that libraries export, `expansion/telling.rs` which of their calls can have a finding), `complexity.rs` (`type_complexity`'s score), `returns.rs` (`needless_return`), `tokens.rs` (a macro call's arguments), `printing.rs` (the macros `print_stdout` and `print_stderr` look for),
  `syntax/` (the lints of clippy's early passes, one file per family; `syntax/mod.rs` has the table of families and runs each on the kinds of node it wants, `walk.rs` is the one walk over a file; batch 1 of #61 is in `options/`, `cognitive/`, `uses/`, `declarations/` and `blocks/`, batch 22 in `uses/`, the lints on the head of an `impl` or a function (#43) in `impls/`, and `scan.rs` reads the names of a file once;
  `syntax/flow/` is the control flow and matches that clippy runs after expansion, with the package's edition and MSRV, `spanless.rs` for its `SpanlessEq`); `syntax/doc_markdown.rs` (the seven doc lints of batch 12, on pulldown-cmark), `lifetimes.rs`, `imports.rs`, `non_expressive_names.rs`, `item_lints.rs`, `numbers.rs` and `branches.rs` are the families of batch 12, each with `check` on every node and `gap` for what it misses, `panics/` (#103, the lints that keep code from panicking, and `unwraps.rs` for `unwrap_in_result` and `fallible_impl_from` of #112; `options/ty.rs` reads the types it needs, and `scan::wanted` keeps it off where nothing turns it on), `restrictions.rs` (#112, 11 lints of clippy's `restriction` group that forbid a way to write something, kept off in the same way; `precedence_bits` is in `expressions.rs`), `usages.rs` (#112, 11 more, on casts, `?`, `ref`, blocks, bounds, numbers and `cfg(not(test))`), `constructs.rs` (#112, 9 more, on an empty `Drop`, a struct's brackets, `^`, `map_err`, assertions and tests), `calls.rs` (#112, 9 more, on `create_dir`, the order of a number's bytes, `"a".as_bytes()`, `(0..3).map(|_| a)`, `Err(a)?`, an enum with no variants and `{:?}` in what prints), `values.rs` (#112, 5 more, on `if a { Some(b) } else { None }`, `[a].iter()`, `None.iter()`, `a.ok();` and a `loop` that nothing ends), `bounds.rs` (#112, `trait_duplication_in_bounds` and `type_repetition_in_bounds`), `pushes.rs` (#112, 4 more, on a value that the next statement changes and on what is pushed onto a `PathBuf` or a `String`), `tails.rs` (#112, `implicit_return`), `assertions.rs` (#112, `debug_assert_with_mut_call`), `layouts.rs` (#112, `trailing_empty_array` and `default_union_representation`), `std_values.rs` (#112, 4 more, on a `Mutex` of a number, a `FileType` and a `File`), `typed.rs` (#112, 9 more that ask the type of a value, by `Cx::exact` of `options/ty.rs`: a clone of an `Rc`, `&a[..]`, `a.get(0).unwrap()`, `mem::forget`, `"a".to_string()`, a sum with a `String`, a `while` on floats and a `..` that stands for nothing), `arithmetic.rs` (#112, 8 more that ask it: an operator on floats or integers, a float that is rounded, a function cast to a number, and a `drain` of all), `flops.rs` (#112, `imprecise_flops` and `suboptimal_flops`), `shortcuts.rs` (#112, 5 more that ask it: a loop over a hash table, `a.contains(b)` before `a.insert(b)`, `find(f).is_some()`, an `and_then` that a body gives, and `S { ..a }`), `handling.rs` (#112, 6 more, which look at the green tree first and ask it for few: an `if let` that `==` would do, a function that only maps an `Option`, a read into an empty `Vec`, a collection that nothing reads, a `NonZero` that is made a number, and `as_ptr() as *mut T`), `locals.rs` (#112, 3 more, on a `let`: a number that is always cast, a type that the value says, and a `Peekable` that nothing peeks into), `ordering.rs` (#112, `arbitrary_source_item_ordering`, with its options in `src/order_options.rs`), `placeholders.rs` (#112, `literal_string_with_formatting_args`), `mixed_reads.rs` (#112, `mixed_read_write_in_expression`), `pointers.rs` (#112, `pointer_format`), `safe_comments.rs` (#112, `unnecessary_safety_comment`, on the comment reader of `blocks/unsafe_comments.rs`), `same_names.rs` (#112, `same_name_method`), `wild_enums.rs` (#112, `wildcard_enum_match_arm`), `result_states.rs` (#112, `assertions_on_result_states`), `float_consts.rs` (#112, `float_cmp_const`), `slice_asserts.rs` (#112, `missing_asserts_for_indexing`), `provided_methods.rs` (#112, `missing_trait_methods`, with the methods that std's traits have a body for in `provided-by-std.txt`, by `scripts/provided_methods.py`), `tuple_arrays.rs` (#112, `tuple_array_conversions`), `binders.rs` (which pattern binds a variable, for those), `trait_names.rs` (#112, `error_impl_error` and `renamed_function_params`, with the names that std's traits give their parameters in `params-of-std.txt`), `shadowing.rs` (#112, the three `shadow_*` lints: the one walk over a body that knows its scopes and which binding a name is), `naming.rs` (#112, `min_ident_chars` and `let_underscore_untyped`), `cases.rs` (#113, rustc's three lints on how a name is written), `leftovers.rs` (#113, five more of rustc's own, on `while true`, a `;` or a label too many, docs on what has none and `...` in a pattern) `unused.rs` (#113, three more: parentheses and braces that do nothing, and `x;`) and `unused_attributes.rs` (#113, attributes that do nothing where they are, by the lists of rustc's parsers), `around_calls.rs` (what is around a macro's call that takes a finding in what it writes away), `absolute_paths.rs`, `asm.rs` and `groupings.rs` (#112: `absolute_paths`, the two `inline_asm_x86_*` and `suspicious_operation_groupings`), `std_crates.rs` (#112, `std_instead_of_core`, `std_instead_of_alloc` and `alloc_instead_of_core`, with the items of `std` and `alloc` that another crate has in `std-reexports.txt`, by `scripts/std_reexports.py`, which asks the pinned clippy), `self_names.rs` (#112, `use_self`), `rest_patterns.rs` (#112, `rest_pattern_accessible_field` and `unnecessary_rest_pattern`), `eq_derives.rs` (#112, `derive_partial_eq_without_eq`, with the types of std's that are an `Eq`), `uninhabited.rs` (#112, `uninhabited_references`), `regexes.rs` (#112, `trivial_regex`, on `regex-syntax`), `definitions.rs` (which type of the file a path names, for those), `docs/` (the lints on docs beside those of `doc_markdown.rs`; `paragraphs.rs` and `exported.rs` have four of the fifth batch of #112, `may_panic.rs` has `missing_panics_doc`, in the outline of `exported_items.rs`), `exported_items.rs` (#112, `exhaustive_*` and `missing_inline_in_public_items`: a second outline of a crate, made only where something turns one on, which `absolute_paths` asks too), `private_items.rs` (#112, `missing_docs_in_private_items`, `module_name_repetitions`, `multiple_inherent_impl` and `redundant_pub_crate`, in that outline), `module_files.rs` (#112, the three lints on where a crate's modules are, what a `mod.rs` defines, and the docs in their files and the names of modules that have one), `scripts.rs` (#112, `disallowed_script_idents`: each name where the crate reads it first), `included_files.rs` (#112, `large_include_file`, which asks for a file's size), `safety_doc.rs` and `duplicate_mod.rs` (the lints that need a whole crate: `crate_lints.rs` picks the packages,
  `outline.rs` is what they need of a file, `krate.rs` the crate's modules, `names.rs` what their names mean and what is exported, `cfg.rs` its predicates, `check_cfg.rs` the names that they may have (#113, for `syntax/unexpected_cfgs.rs`; `check-cfg-of-rustc.txt` is what rustc knows by itself, by `scripts/check-cfg.sh`), `hidden.rs` the files that its macros may load, `texts.rs` what those say of a name, `macros.rs` what the macros of the crate and of the packages it depends on by a path do that its text doesn't show),
  `deprecated.rs` (#113, rustc's `deprecated` for the items of the crate: the names that the attribute is about, and what the paths with one of them name),
  `unused_imports.rs` (#113, rustc's `unused_imports`: a file's outline keeps the names that nothing in the file asks for, and the crate's pass asks the files that could; `std-types.txt` is the types of std, by `scripts/std-types.sh`; `dead_code` and `unused_macros` too, which ask the same of a private item and of a `macro_rules!`),
  `cargo_lints.rs` (`lint_groups_priority`), `cargo_metadata.rs` (#112, the four lints on what `cargo metadata --no-deps` says of the members),
  `metavars.rs` (`macro_metavars_in_unsafe`: `metavars/walk.rs` is clippy's walk over what `expansion/rules.rs` writes),
  `units.rs` (what one `cargo clippy` with flags of its own compiles, #105: cargo's flags, its resolution of features and its graph of crates, on which `builds.rs`, `targets.rs` and `cfg.rs` answer then; `tree.rs` runs it, `lint_builds`),
  `targets.rs` (a package's crates, as `Cargo.toml` and cargo's usual places give them), `tree.rs` (a tree of files, on every core, in two
  passes; what `--skip` leaves out; `write_modules` puts the `mod`s that the crate's macros write in the module tree), `files.rs` (where the files come from: a directory, or `Memory` for a caller holding them), `modtree.rs` (what a file inherits from the `mod`s that reach it: allows and `cfg(test)`; `modtree/plain.rs` has the public types of it), `trail.rs` (`Trail`, the list that shares its front with others: attributes, `cfg`s and the paths of `use`s), `growth.rs` (tests that count what a run allocates), `needed.rs` (what a listing leaves out and a crate needs: links, members and modules in `vendor/` or `target/`; and what `cargo vendor` wrote, which it leaves out), `builds.rs` (which builds of a file count for its levels: the one owner of that rule), `setters.rs` (what cargo's configuration and the environment turn on beside the manifests),
  `generated.rs` (which module loads a file that only a build script's `mod` may load: a guess, for its levels),
  `std_names.rs` (which names of std's macros a package's own `macro_rules!` take, for each file: each `mod` followed once, whatever the number of targets),
  `module_paths.rs` (the path of a file's module in its crate, put into the findings that name a type by it), `idle.rs` (the files in cargo's usual places that the manifest makes no target, and what only they load: not linted),
  `config.rs` (levels from `Cargo.toml`), `conf.rs` (which `clippy.toml` a package gets, above the root too), `manifest.rs` (what cargo and clippy refuse or warn about in `Cargo.toml` and `clippy.toml`), `nesting.rs` (the only place that parses a file to lint: the limit on nesting), `cache.rs` (the cache's sets and which go), `cache_file.rs` (the file of `--cache`: its lock and its replacement), `change.rs` (a change against its base: what it reaches, what it adds), `dependents.rs` (the packages that it reaches through macros alone), `reexports.rs` (what of std's a library hands on by a `pub use`, for `disallowed_methods`), `maybe_std.rs` (what one may hand on where that can't be told, which a run names as unchecked), `outside.rs` (`Cargo.lock`, and where cargo put the source of a package outside of the tree) and
  `git.rs` (a commit's tree and the working tree as `Files`); `main.rs` is the CLI.
- `src/suggest/` — what a finding suggests, for the lints in its `LINTS`: clippy's help and edits, worked out from the place of a finding that is reported. `helps.rs` has the help without an edit.
  `src/fix.rs` is `--fix`, over whatever run finds the findings: the tree, a change, cargo's flags or types (README, "Suggestions and `--fix`").
- `src/doclinks/` — `--doc-links` (README, "Doc links"), only with the `types` feature: `load.rs` (the workspace as a doc build
  sees it, or an error), `profile.rs` (which crates have `debug_assertions`), `items.rs` (whose docs rustdoc reads), `bodies.rs` (the impls in
  bodies, which are among them), `tree.rs` (where in the docs each item is, hidden ones shown by a `use` too), `uses.rs`
  (what a `use` names), `docs.rs` (their text and its places), `links.rs` (Markdown), `resolve.rs` (what a link names), `textual.rs` (which `macro_rules!` it can name),
  `levels.rs`, `config.rs` (cargo's flags). `tests/doclinks.rs` compares it with real rustdoc on `tests/doc-links-workspace/`.
- `src/types/` — `--types` (README, "Types"), only with the `types` feature: `load.rs` (a workspace in rust-analyzer, for
  `--doc-links` too, with cargo's flags), `bodies.rs` (the calls, comparisons and remainders, and what their types say), `builds.rs` (the build without `cfg(test)`, read where it may differ), `stores.rs` (the constants in an item's types, beside its body), `consts.rs` (the value
  of a constant, as clippy folds it), `disallowed.rs` (what `disallowed-methods` names, looked up as clippy does, and what calls it), `included.rs` (where the files that a build script wrote are loaded: they have the levels of that place), `listed_types.rs` (`disallowed_types`: what names one of its `disallowed-types`), `listed_macros.rs` (`disallowed_macros`: the calls of its `disallowed-macros`, and which of them leave something), `made.rs` (the lints on what macros make, added to the syntax tier's), `calls.rs` (those of them on calls: `print!`, `concat!`, `CStr`), `spans.rs` (where rustc says
  that this is), `mod.rs` (their answers in place of the syntax
  tier's), `constants.rs` (those on the value of a constant: `identity_op`, `erasing_op`, `iterator_step_by_zero`, `iter_skip_zero`, `iter_nth_zero`, `repeat_once`, `is_digit_ascii_radix`, `suspicious_splitn`, `reversed_empty_ranges`), `bounds.rs` (`out_of_bounds_indexing`: a constant index against an array's length), `comparisons.rs` (those on a comparison with a constant: `absurd_extreme_comparisons`, `bad_bit_mask`, `ineffective_bit_mask`, `manual_range_contains`, `impossible_comparisons`, `redundant_comparisons`), `same.rs` (whether two expressions are the same to clippy: its `SpanlessEq`), `results.rs` (those on a result that is always the same: `min_max`, `zero_divided_by_zero`), `awaits/` (`await_holding_lock` and `await_holding_refcell_ref`: what a future keeps over an `.await`; `lower.rs` is rustc's MIR building for guards alone, `scopes.rs` its temporaries' scopes, `flow.rs` its dataflow), `manual_map.rs` and `struct_pattern.rs` (the lints that only types answer, `Lint::needs_types`), `map_unwrap_or.rs` (that lint, in place of the syntax tier's), `shapes.rs` (what looks like one of theirs), `memory.rs` (`--max-memory`). `source::lint_typed` gives them their levels. `tests/types.rs` compares it with real clippy.
- `tests/props/` — property tests (tear): generated crates against real clippy (`KNOWN` lists the differences filed as #42) and
  properties that need no clippy (README, "Property tests"). `configured.rs` has random workspaces with random flags of cargo's, and `tests/configured.rs` runs the binary with them. `snippets.rs` has a small text for a lint: a new lint gets one, and a line in `GENERATED`. `NAGZ_PROPS=weekly` runs many cases at a random seed.
  `src/files/props.rs` holds the paths of `files.rs` against the kernel, on trees with symbolic links.
- `src/levels.rs`, `proofs/levels/` — how levels combine, in the Rust that Aeneas translates to Lean, its translation
  (`Levels.lean`, generated) and what is proved of it (`Proofs.lean`, by hand; README, "Proofs"). A test fails when one of them
  changes without a run of `scripts/proofs.sh update`, which needs elan.
- `fixtures/` — Rust files (`*.rs.txt`) with `//~ lint` marks: where real clippy fires. `fixtures/seeded/` holds one
  seeded defect set per lint clippy reports on simee or nagz ports since; a directory beside one holds the files it loads.
- `tests/library-macros/` — a library's macros and calls of them, with `//~` marks where clippy fires, for `src/library_macros.rs`.
- `tests/more-correct/` — the smallest code of each difference in which nagz is right and clippy isn't (`explained` in `scoreboard/proven.toml`).
- `src/speed.rs`, `tests/speed/` — the speed guard: the work of each lint on a fixed corpus, and its record.
- `scripts/speed.py` — two builds timed in turn, and what the pinned perf-report says of the difference, for a pull request (`test_speed_verdicts.py` tests it with the real one); the check that the record only rises with a reason; and
  `targets`, the owner's speed targets (`tests/speed/targets.toml`) in instructions that valgrind counts, which CI's job `speed` runs.
- `scripts/fidelity.sh` — real clippy against the marks of `fixtures/*.rs.txt` (not `levels.rs.txt`, one with a `clippy.toml` of its own, or the
  seeded ones, which `scoreboard.py fixtures` runs).
- `spike/hir/` — the tier 3 spike (#3): five lints that need types on `ra_ap_hir`, and `--facts`, an index of their answers
  that a change is checked with (#9, `src/engine/facts/`), its own workspace; results
  and the recommendation in its README. `--index` there is #9's table, with `large_enum_variant` on layouts that rustc gives (#32).
- `scripts/offline_registry.py` — the lints of batch 12 against clippy on the crates of a local cargo registry (README, batch 12).
- `scripts/registry.py` — nagz against clippy on the most downloaded crates of crates.io, for some lints (README, batch 1); `classify` says which
  of nagz's extra findings are code under a `cfg` that clippy's run didn't build.
- `scripts/cold.py` — `nagz --types` beside `cargo clippy --all-targets`, with nothing built and with the dependencies: time, memory and findings (README, "Types").
- `scripts/ci_failures.py` — what failed a repository's CI runs, by cause, with its minutes, and which of it a tool's output has (`spike/hir/README.md`).
- `scripts/in_macros.py` — nagz against clippy on the fixtures' code inside macros, of the same file, of another and of a library, for a lint's `Lint::within` (README, "What a file's macros write").
- `scripts/scoreboard.py`, `scoreboard/` — nagz against clippy, per lint (README). `census.json` there says what each of
  clippy's lints needs and how often it fires on simee; `scripts/census.py` reads the first part from clippy's source.
- `scoreboard/engines.toml` — what answers each lint for which clippy asks for a constant, MIR or a layout, and which stay with rustc (README, "Which engine
  answers a lint"). `scripts/engines.py` compares it with clippy's source, `src/engines.rs` with nagz's lints and the README.
- `mek/pull-request.js` — what mek checks on a pull request, beside `ci.yml` and required by nothing. It skips nothing by path, as `ci.yml` doesn't (`repo-rules.toml`).
- `.github/workflows/release.yml`: releases main's newest green commit when dispatched; `green.yml` keeps the
  `green` branch on it.
- `.github/workflows/app-broker.yml`, `ci-tick.yml`, `travel-sweep.yml`, `.claude/briefs/`: for cloud sessions, generated by tinkworks/waaagh:
  the first acts as the App for them, the second labels a pull request when its CI ends, the third adds a label
  again that no session took, the briefs are their instructions. No workflow of these is a check to require.
- The design, tiers and measurements: [tinkworks/mek `docs/nagz.md`](https://github.com/tinkworks/mek/blob/main/docs/nagz.md).

## Releasing

Dispatching the Release workflow publishes main's newest green commit (binaries for Linux x86_64 and aarch64 musl
and macOS arm64 on the GitHub release, the crate on crates.io, and the formula in tinkworks/homebrew-tap), and its
bump pull request moves main to the next version. [RELEASING.md](RELEASING.md), which is the same in every tool, says
what that takes. Other repositories pin a release the way they pin repo-rules: a line in `ci/tools.txt` and its SHA-256s.

## Main is red

The run summary lists the merges it covers. Run the failed test alone at a commit in that range
until you find the one that broke it, then fix forward:

```bash
gh workflow run ci.yml -f job=rust -f ref=<full sha> -f test='test(=name)'
```
