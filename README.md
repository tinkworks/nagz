# nagz

A standalone Rust linter that matches clippy's findings, on rust-analyzer's parser. This is its first tier: the
lints that need a parse and nothing else (or no more than what the syntax settles), 362 of clippy's and rustc's, with a content-hash cache. A lint is checked by default
only once it is proven to be as correct as clippy's, as few are yet: a codebase turns the others on ("Proven and preview", below). Design, tiers and the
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

nagz gives clippy 1.101.0's findings. When the root's `rust-toolchain.toml` or `rust-toolchain` pins an older release (`1.N` or `1.N.P`; `stable` or a
nightly says nothing), nagz warns once on stderr: findings of lints that changed in between can differ from those of that `cargo clippy`.

```bash
nagz [root] [--cache FILE [--cache-max-age DAYS] [--cache-max-size MIB]] [--threads N]   # lints the .rs files under root at the levels of its Cargo.toml
nagz [root] --base <rev>                   # only the findings the working tree's change adds since merge-base(rev, HEAD)
nagz [root] --force-warn clippy::todo      # every place the lint fires, allowed or not (repeatable), when it is on
nagz [root] -D warnings                    # what is at warn is at deny, as `cargo clippy -- -D warnings` has it
nagz [root] --skip bench                   # not the files in there that no crate is seen to load (repeatable)
nagz [root] -W clippy::pedantic            # a lint or a group at warn, as rustc takes -W; -A, -D and -F too, repeatable
nagz [root] --preview clippy::todo         # checks a lint that is in preview ("Proven and preview"; repeatable, or `all`)
nagz [root] --check-cfg-off                # checks code that a `cfg` switches off here too ("Code that is switched off")
nagz [root] --workspace --all-features     # what `cargo clippy` with the same flags compiles, and nothing else ("One configuration, or several")
nagz [root] --config-set FILE              # several such configurations in one run; a finding names those that have it
nagz [root] --message-format json|short    # one line a finding: rustc's JSON diagnostic (what check.overrideCommand reads), or `file:line:col: level: text`
nagz [root] --fix [--allow-dirty] [--allow-no-vcs]   # writes what clippy would, then reports what is left ("Suggestions and `--fix`")
nagz --version                             # prints `nagz <version> (matches clippy 1.101.0)` and checks nothing (alone, or -V)
```

`root` is a directory, the current one when left out; it and the options go in any order.

`--cache FILE` keeps what nagz found by the hash of a file's bytes and its levels, so runs, checkouts and branches can share
one file. What one run used last, of one version of nagz and one choice of levels, is a set. The file stays small by itself:

- A set that no run has used for 14 days goes (`--cache-max-age DAYS`), at the end of a run that writes the file. The last use is
  recorded to the day, so it may go a day later. The newest set of each version of nagz and each choice of levels
  stays, however old.
- While the file that such a run writes is over 32 MiB (`--cache-max-size MIB`), the least recently used set goes, the newest ones too. What the run at hand
  used stays whatever it takes, and a line on stderr says so when that is more than the limit. Raise the limit when large trees share a file:
  a run on one may drop another's set.
- A run that adds nothing, drops nothing and used nothing recorded over a day ago (with the default age) doesn't write the
  file.
- Runs may share the file at the same time: each locks it to write, adds to what the others wrote, and puts a new file in its
  place. So its directory has to be writable. A run that can't get the lock in 2 seconds, or can't write, says `cache not
  written` on stderr; its findings and its exit code are the same. Where files can't be locked, two runs that end at once may
  lose what one of them added.
- A symbolic link is followed, and stays. A hard link isn't: the other name keeps the old content. A file that isn't a cache of nagz is never overwritten, unless it is empty.
- nagz deletes no file but its own unfinished one. A run that is killed while it writes leaves that behind, as
  `.nagz-cache-<process>-<n>.tmp`; delete it by hand.

`--message-format` takes cargo's `human` (the default, as before), `json` and `short`, with `--base` too and not with
`--doc-links`. `json` prints one object per line, in rustc's diagnostic schema (the keys of clippy's: `code.code`, `level`,
`spans[]` with `file_name`, line, column and byte, `children`, `rendered` with the text above), without cargo's wrapper
(`reason`, `package_id`, `target`), which rust-analyzer's check also takes. A span ends where it starts, as a finding keeps
no end yet; what a finding suggests is a child, as rustc has it. SARIF and the wrapper are what #107 has left.

In CI, pass `-D warnings`: without it a finding at warn is printed and the exit code is 0. It goes with `--base` and
`--doc-links` too.

Exit codes: 0 nothing at deny, 1 a finding at deny, 2 a bad argument (a root that isn't a directory or has no Rust file
is one, and so is a `CLIPPY_CONF_DIR` that names nothing), 3 git couldn't answer (not a checkout, an unknown revision), 4 nothing at deny, but something wasn't checked, or
not as clippy would have, or `--fix` left something: stderr names it and says why. That is one of:

- a file of a crate that isn't UTF-8 text, or a directory that can't be listed and may hold one;
- a module or a target outside of the root, also by a symbolic link, and a member or a directory of targets (`tests/`,
  `examples/`, `src/bin/` and the like) that is a link out of the root or to nothing: run nagz on the directory that holds
  both;
- a `mod` with no file, by its name, a `#[path]` or a `cfg_attr(.., path = ..)`, in any file a crate or a build script
  can reach, which rustc refuses (E0583). Which targets lack it is read from a table of what `rustc --print cfg` 1.101.0
  says of each of its 336 targets ([`src/cfg-of-targets.txt`](src/cfg-of-targets.txt), made by
  `scripts/target-cfgs.sh`), with `debug_assertions` and `overflow_checks` on, as in the profile `cargo clippy` builds,
  and features, `test` and names the table doesn't know free. A target with `required-features` is judged with them on,
  as `--all-features` builds it. A value is read as rustc reads it (`r"64"`, `"\x364"`), and one that can't be read,
  such as `b"64"`, may be anything. When every target lacks it, it is this error. When only
  some do, such as `#[cfg(windows)] mod w;`, it is a warning that names how many and one of them: a crate may refuse those
  targets with `compile_error!`. When none does, such as `cfg(any())` or `cfg(not(debug_assertions))`, it is nothing;
- a file that a crate has in more ways than nagz follows (256), or below more than 64 files or 128 modules and blocks with an
  item in them (a nested `fn` counts twice, for itself and its body). What nagz does follow of it is checked;
- a file that nests too deep to be parsed without a risk for the stack: more than 1,000 nodes of the syntax tree in each
  other (some hundred brackets or blocks, or a chain of about 1,000 operators or calls), 128 blocks and modules, or
  text that may be as deep. The deepest of 32,121 files from 760 crates of crates.io has 326, and none was refused (2026-12-20,
  Apple M3 Max, `nesting::tree` on each);
- a `Cargo.toml` or `clippy.toml` that cargo or clippy 1.101.0 refuses: no TOML, a level that isn't `allow`, `warn`,
  `deny` or `forbid`, `[lints] workspace = true` without a `[workspace.lints]` in the root, a member or a target's
  file that isn't there, two targets of a kind with one name, no target but a build script,
  a directory with no `Cargo.toml` that a pattern in `members` matches (any `crates/**` matches
  `crates/` itself), a key that clippy doesn't have. `src/manifest.rs` has the list. The files are linted at the levels
  that could be read;
- a call that may be of a method in `disallowed-methods` by what another crate hands on, such as `clock::Instant::now()` where `clock` may have
  `pub use std::time::Instant;`. nagz reads that crate in the tree, or where cargo unpacked what the root's `Cargo.lock` picks (`registry/src` and
  `git/checkouts` in `CARGO_HOME`), and says so when the source isn't there or a feature, a macro or a type alias decides it. Without a
  source it asks this of each path that ends in the listed function's name, with its type's for a method, so run `cargo fetch` first. `--types` answers it;
- a lint that a manifest or the command line names, at deny, and that nagz didn't check, and a run with no lint on at all: both
  in "Proven and preview".

`--types` adds what types can't answer to the 4s, and `--doc-links` has its own 4 and 5, below.

What cargo or clippy only warns about, such as `unwrap-used` for `unwrap_used`, is a warning on stderr. nagz can't tell a lint of clippy's
that it doesn't port from a typing error: it says of both that they weren't checked ("Proven and preview"), and of a name of rustc's
that it doesn't know, nothing. A lint's old name (`clippy::blacklisted_name`, 42 of clippy 1.101.0's renamed names) sets the level of the lint it
was renamed to, as it does for rustc, and `--force-warn`, `--preview` and nagz's own table take it too; what clippy says of the old name itself (`renamed_and_removed_lints`, `unknown_lints`) is not yet reported (#104).

Like cargo and rustc, nagz follows a symbolic link, a `mod`, a `#[path]` and a workspace member wherever they lead in the
root, an inline module's `#[path]` and `cfg_attr(.., path = ..)` included. Nothing else in `target/`, `vendor/`, `node_modules/` or a hidden directory is
looked at, and a `**` in `members` isn't followed into one. A `mod name;` in the tokens of a macro called or defined among a file's
items (`cfg_if! { .. }`) counts. When the macro is one of the crate's own, or of a library whose source is there, its file has its place in the module tree ("What a file's macros write");
else it is linted by itself, with the levels on that `mod` and without what the modules above it hand down. A file in such a directory that only an `include!` or a
name given to a macro (`modules!(vendor)`) loads is missed without a word. A package with a `.cargo-checksum.json`, which
`cargo vendor` writes, is left out in a directory of any name, unless it is a member of the workspace, the root, or directly in a root
that has no readable `Cargo.toml` (`nagz third_party`).

nagz stands for `cargo clippy --workspace --all-targets`, and finds a package's targets by cargo's rules. A file in one of the usual
places (`src/lib.rs`, `src/main.rs`, `src/bin/`, `tests/`, `benches/`, `examples/`, `build.rs`) that the manifest makes no target, by
`autobins = false` and the like, a `path` elsewhere, `build = false` or, in edition 2015, a `[[bin]]`, isn't linted, and
neither is a file that only such files load. It is when a crate may load it, and a mention is enough: a `mod` in any other file, or
its name in a macro's call or definition (`include!("bin/x.rs")`, `modules!(x)`, `automod::dir!("tests")`), but for what std's macros
such as `println!` take and a word after `fn` or `.`. An `include!` whose path nagz can't tell keeps every such file of its package,
unless its file says `OUT_DIR`. So nagz may lint one that clippy doesn't read. It misses the findings of one that a macro loads without
naming it (`all_tests!()` of a crate that isn't in the tree, or a macro of your own that is given `env!("LIST")`), that a file which a
build script wrote loads, or that a macro with the name of one of std's loads. When cargo refuses the manifest, every file
is linted. Any other file that no crate is seen to load, such as a `src/old.rs`, is linted by itself, though clippy may not read it: without
the levels and the `cfg(test)` of any module. When it has a finding, a `note:` on stderr names it; the exit code doesn't change.
`--skip` leaves such files out.

Without `--types`, nagz runs no build script and reads nothing that one wrote ("Types" says what it does with the flag). When a module has `include!(concat!(env!("OUT_DIR"), "/cases.rs"))`, the
`mod`s that load its files may be in there, so nagz **guesses**: a file of the package that no crate is seen to load, and that no other code names, gets the levels
and the `cfg(test)` above that `include!` when it is

- below the directory where the modules of the module with the `include!` live (`src/tests/cases/` for one in the `mod cases { .. }` of
  `src/tests.rs`), the nearest such directory first; or else
- a file that a string in the build script's root file names, or below a directory that one names (`"src/tests/cases"`,
  `.join("src").join("cases")`, `"cargo:rerun-if-changed=checks"`). Then each such `include!` of the package may load it, and it has the levels
  of each. When the package also has one in the arguments of a macro (`cfg_if! { .. }`) or in a function, or an `include!` whose path nagz
  can't tell (`include!(env!("LIST"))`), the file is linted by itself too.

Code that names the file, by the rule above (`include!("sys/a.rs")`, `modules!(a b)`, `automod::dir!("src/sys")`), may load it: then nagz
guesses nothing, and the file is linted by itself with what it loads. A name that is there by chance costs findings that clippy doesn't have. Of
a build script, only an `include!` counts so.

A directory that holds the root of a target, as `src/` and `tests/` do, counts for neither. A `note:` on stderr names the directory, how many
files and which `include!`. Where the guess is wrong, the levels are too: a finding can be missing or one too many. One can be missing where the
nearest directory's `include!` is for tests and another module loads the file. The lints that need a whole crate don't see such a file in it.

### Suggestions and `--fix`

For 116 of its lints (`LINTS` in `src/suggest/mod.rs`) nagz says what clippy would write instead: a `= help:` line under the finding, and in `json` a
child with clippy's `help`, `suggested_replacement` and `suggestion_applicability` for each edit, which is what rustfix reads. Where clippy
has more than one for a finding, as `12` and `0o12` for `012`, each has a line and a child.

Clippy also says what to do without an edit: "consider refactoring to an associated function". nagz has that help for 43 more lints (`ALONE` in
`src/suggest/helps.rs`), and beside the edits of those of the 116 that clippy has it for. It is a `= help:` line and a child with no spans, before those with an edit.

`nagz --fix` applies the suggestions that clippy marks as machine-applicable, of the findings that the run would report, and then reports what is
left, with the exit code of that. Like `cargo clippy --fix`:

- it refuses a tree with changes that aren't committed (exit 2), unless `--allow-dirty` is given, and one that isn't in git or that git ignores, unless `--allow-no-vcs` is;
- of edits that overlap it applies the outermost, lints again, and goes on until nothing changes or for 4 rounds. When there is more to do
  after those, stderr says to run it again;
- `fixed <file> (<n> fixes)` on stderr names what it wrote.

nagz doesn't compile, so it can't take back a fix that doesn't, as cargo does. It takes back an edit after which the file
doesn't parse: stderr names the file, and the exit code is 4 when nothing is at deny. A finding that is wrong (`Lint::gap`) is fixed
like any other, so read the diff.

It fixes what the run with the same options finds, and goes with all of them but `--doc-links`:

- With `--base <rev>` it is what the change adds, so a hook can run it on code that has findings already. Findings are counted by lint, file and item, as in any
  such run: when a function has more of a lint than at the base, all that it has are the change's, the old ones too, and all are fixed. A change that isn't committed needs
  `--allow-dirty`. nagz commits nothing. What the base had isn't known where nagz couldn't check it, so there it fixes nothing, and exits with 1 or 4.
- With cargo's flags or `--config-set` it is what those configurations compile. Code that they leave out stays as it is, as with `cargo clippy --fix`.
- With `--types` it is what types answer too. Of what they alone find, `map_unwrap_or` has an edit. Each round loads the workspace again, which is most of what
  such a run takes.

A finding has no suggestion here, though clippy has one, where that turns on what the file doesn't say:

- in the arguments of a macro, but for a token such as a literal: nagz has only tokens there;
- in what a macro of the crate writes ("What a file's macros write"): an edit of a definition is one of all its calls;
- where clippy's edit takes away parentheses, or a macro's, that the code around needs. It writes `!(a == b || a < b)` as `!a <= b` and
  `dbg!(a + b) * 2` as `a + b * 2`, which may compile and mean something else;
- `blocks_in_conditions`: when the block around has the name `res` already, which clippy's `let` takes;
- `byte_char_slices` on the receiver of a method or an index: whether it needs a `*` is up to the types;
- `checked_conversions` before edition 2021, whose prelude has no `TryFrom`;
- `map_unwrap_or`: when `unwrap_or`'s argument may be of a type that Rust turns into another, as a reference is, or of one that isn't known;
- `needless_bool_assign` on an `if` that isn't a statement: clippy writes a `;` there;
- `non_ascii_literal` on a text that isn't composed: what clippy writes is up to the level of `unicode_not_nfc`;
- `single_component_path_imports` under an attribute, which would go to the next item;
- `needless_return`: on `return m!() + 1`, as the macro may expand to a block; on a `return` in an arm of a `match` whose other arms have a value; and on one with an attribute;
- any lint whose edit moves lines to another indentation, such as `manual_async_fn` and `match_single_binding`, on code with a string of several lines
  that would have other spaces in it;
- `match_single_binding` on `match a { mut a => .. }`: the arm has a copy of `a`, and clippy's edit, the body alone, changes `a` itself;
- `needless_ifs`: when a macro, a struct or what looks like a constructor in the condition says whether it does anything;
- `redundant_pattern` on `r#type @ _`: clippy writes `type`, which isn't Rust;
- `disallowed_methods` on a path with generic arguments, as `size_of::<T>()`: clippy writes the `replacement` over all of it, and they would go. The help stays in what the finding says;
- `doc_comment_double_space_linebreaks` on a line that ends in more than two spaces: after clippy's edit it ends in `\ `, which is no break;
- `from_over_into`: when the body gives `self` to a macro other than std's `format!`, `assert!`, `vec!` and their kin, or has code under a `cfg`, which clippy
  leaves with a `self` that is gone; when it has a path from its module (`self::f()`), which clippy writes as `val::f()`; when a bound says `Self`, which is the other type after the edit; where `Self` is a value or a pattern of a type
  with arguments, as clippy writes `S<u8>(1)`; when the target is a type parameter, for which no crate may have an `impl`; where `From` may be another trait;
  and when the file doesn't say how rustc names the type: one by a path (`(u8, m::S)`), a `dyn`, a length that isn't a plain number, an item in a closure or a method;
- `infallible_destructuring_match` on a pattern with a `..` or a `&`, which clippy drops, and on a `let` with a type;
  and on a `let` with a `mut`, a `ref`, a `&` or a macro in its pattern: where the `match` is on a reference, they mean something else inside the variant's;
- `items_after_test_module` beside an item with an attribute that may write others, a `use` with a list or a macro's call: what clippy sees
  before the module, or last, may not end where the item does;
- `manual_c_str_literals` on a literal in parentheses or with a nul in the middle, which clippy writes as no literal of Rust's;
- `nonstandard_macro_braces` on a call in braces that a block ends in, other than `print!` and its kin: clippy ends it with a `;`, and the value would go;
  and on one in braces in a `macro_rules!` with no `;` after it, where clippy writes none;
- `print_literal` and `write_literal` when a width or a precision is an argument by its index (`{:1$}`), which may be another's after the edit;
  and on a literal with a brace written as an escape (`"\x7b"`), which would open a placeholder, or with a `\` at the end of a line;
- `single_element_loop` on `&mut [a]` or `[a].iter_mut()`: the array has a copy of the variable `a`, and clippy's `let x = &mut a` changes `a` itself;
  on `[a].into_iter()` before edition 2021, where it gives a `&a` and clippy writes `let x = a`;
  and where a call, a macro or an operator's result is borrowed inside the element, as in `[String::from("a").as_str()]`: the loop keeps it to its end, and a `let` drops it;
  and before edition 2024, where the body ends in an expression that may keep a temporary, as in `{ x.borrow_mut().push(1) }` with no `;`: it would outlive `x`;
- `unnested_or_patterns` on a range that needs its parentheses, after a `&` or, as `1..`, in a slice: clippy drops them;
  and where rustc's printer would write what isn't touched in another way: a macro, generic arguments, or more than 78 characters.

The same goes for the lints whose edits clippy only shows, and `--fix` leaves alone. A finding of theirs has none:

- `almost_complete_range` with a comment before the dots, or for a Rust before 1.26;
- `borrowed_box` on an `impl` of several bounds that a function returns, where clippy leaves out the parentheses that it needs, and on a trait
  without a `dyn` before edition 2021;
- `doc_suspicious_footnotes`, when two that differ are in one string of a `#[doc = ".."]` and nagz has one place for both;
- `empty_line_after_doc_comments` and `empty_line_after_outer_attr`: under a `cfg_attr` or an attribute that may be a macro; on the first item of a file,
  when clippy would make it document or apply to "the parent module" or the crate, as the file doesn't say which it is; on an item that
  comes after ones that a `cfg` or a macro may take away; and in a file whose lines end in `\r\n`;
- `no_mangle_with_rust_abi` with a comment that says `fn` before the name;
- `some_filter` on `Some(m!())`, whose text clippy doesn't have;
- `unused_async_trait_impl` on a body with a `return`, a `?` or a macro, or on a function with no return type;
- `useless_attribute` when two attributes are on the line, or a `cfg_attr` gives more than one.

`needless_range_loop` has none at all: whether clippy writes `.iter()` or `.iter_mut()`, and a `.take(3)` or not, is up to the types.

Some lints whose edits clippy marks as machine-applicable have none here at all: `enum_glob_use` and `wildcard_imports` (the names that the file uses
of the glob) and `missing_enforced_import_renames`, whose edit leaves every use of
the old name behind. `cargo clippy --fix` takes such an edit back when the crate no longer compiles, and nagz can't. The help of the last is in what the finding says.

There is no help without an edit where clippy has one:

- `from_over_into`: on the orphan rules, for a target that another file may have, but for one by a path from the crate's root (`crate::m::S`), which is taken to be the crate's;
- `inherent_to_string` and `inherent_to_string_shadow_display` on a type that rustc names in a way that the file doesn't say, as for `from_over_into`;
- `octal_escapes`: clippy says that `\0` is always null for the first of a crate only;
- `empty_loop` in a package with `no_std` in its `src/lib.rs`, its `src/main.rs` or the file: clippy says something else in a crate that has it;
- `unneeded_field_pattern` in a macro's arguments, and where a field has an attribute;
- `must_use_unit` beside an attribute that may be a macro;
- what `--types` alone finds, as `await_holding_lock`.

The help of those three lints names a type by its path in the crate, `m::S`. For a file that two `mod`s load by different paths, or that no crate is seen to load, it is the path in
the file.

Nor does nagz have clippy's notes, as "if this value is `None`, it will panic".

`scripts/scoreboard.py fixtures --check` compares each suggestion on the fixtures with clippy's, help and edits, the help without an edit, and what `cargo clippy --fix` and
`nagz --fix` write of the fixtures of each lint, with that lint alone on. One that differs fails it, and it lists where nagz has none.

### Leave files out

`--skip <path>` leaves out the Rust files at `path`, a file or a directory, that no crate is seen to load: programs that a benchmark
script hands to `rustc`, or a test's fixtures. `path` starts at the root, as the paths of findings do, and is no pattern. It never
hides a file that nagz sees a workspace member load, by a target, a `mod` or a `#[path]`: such a file is linted all the same,
and so is one that a `mod` in a macro's tokens in such a crate names. What only a package outside of the workspace loads, such as a
fixture's, is left out, and what is wrong with its `mod`s is no error.
stderr says how many files of each kind there are:

```
$ nagz . -D warnings --skip bench
note: --skip bench: 15 files left out, and 26 linted, which a crate loads or may load
```

- nagz doesn't see what an `include!`, a macro that names no `mod`, or a file that a build script wrote loads. Don't skip a
  file that is loaded only so: clippy lints it, and nagz then says nothing of it but its place in that count.
- `skip = ["bench"]` in nagz's table ("Proven and preview") does the same for every run, also one that is given no options, such as
  mek's `nagz()`. `--skip` adds to it. With `--base` each side has its own table, and with `--types` it counts too. A path in it without
  a Rust file, the root itself or a path out of it is an error of `Cargo.toml` (exit 4): with `--base`, one of the head's.
- For `--skip`, a path without a Rust file, the root itself and a path out of it are a bad argument (exit 2). So is, without `--base`,
  a skip that leaves nothing to lint, by the option or the table. With `--base` it is enough that one side has a Rust file there, and the counts are of the
  files that the change reaches.
- A file that is left out is still read: a macro it defines and a `mod` in it count for the other files as they do without `--skip`.
- It isn't cargo's `--exclude`, which names a package.

On 2026-12-23, on an Apple M3 Max, with `nagz . -D warnings` when it still checked every lint (`--preview all` now), at a commit of each one's `main`, all of it in files that no target loads:

| repository | findings | with | findings |
|---|--:|---|--:|
| tinkworks/rok at 9394ad4 | 67 | `--skip bench` | 0 |
| tinkworks/rune-a11y-lint at 152b86d | 3 | `--skip tests/fixtures` | 0 |

### Proven and preview

Each lint is in one of two states (the owner's decision, #136):

- **proven**: shown to be at least as correct as clippy's. It is checked by default, at the levels that clippy has it at.
- **preview**: ported, and not shown to be. It reports nothing, even when `[lints]`, an attribute, `-W` or `--force-warn` names
  it, until the codebase turns it on. A lint is in preview until `PROVEN` in `src/proven.rs` has it.

The table below ("Each lint, its state ..") has which are which: nearly all are in preview, with those that only `--types` checks ("Types"). A codebase says which it wants in the `Cargo.toml` of its root:

```toml
[workspace.metadata.nagz]                  # [package.metadata.nagz] when the root is one package
preview = ["clippy::todo"]                 # checked, though in preview; ["all"] for all of them, also those that come later
off = ["clippy::large_futures"]            # left to clippy: nagz doesn't check it, and doesn't say so
check-cfg-off = true                       # also what is in code that clippy's build here leaves out ("Code that is switched off")
skip = ["bench"]                           # not the files in there that no crate is seen to load ("Leave files out")
```

This turns a lint on and leaves its level alone: `todo` is reported once `[lints]`, an attribute or an option has it at warn or above.
`off` takes any lint of clippy's, proven, in preview or not ported, and goes before `preview`; `--preview` on the command line goes
before both. A name or a key that nagz doesn't know, or a group, is an error (exit 4; 2 on the command line). The table counts in the
root alone, and a member's is a warning. With `--base` each side has its own table, so a change that turns a lint on adds
every finding of it.

A run says which lints it left out, so that a pass isn't taken for more than it is:

- a lint that a manifest or an option names (not its group) and that nagz didn't check, as it is in preview or isn't ported, is an error
  when it is at deny, `-D warnings` counted: exit 4, unless there is a finding at deny (1). At warn it is a note. Turn it on,
  or put it in `off` when clippy checks it. For rustc's lints this counts those nagz ports, as cargo checks the others;
- the lints in preview that are on for clippy by a group or by default are a note with their number;
- the lints that are turned on and that only `--types` checks are a note with their names, in a run without it;
- a run with no lint on is an error (exit 4), as it checked nothing. With no table and no option, the proven lints are on, so such a run passes when they find
  nothing: the notes say how many others clippy would have checked;
- a lint that only an attribute in the code names isn't counted.

A lint in preview costs little when it is off: a family of `src/syntax/` isn't run when none of its lints is on (`of` in `FAMILIES`).
The families with no such list, and the lints outside of that table, still run, and what they find is dropped.
With every lint off, a run of nagz on mek (346 Rust files, 619a442) takes 33% fewer instructions than one of the version before the
states, 18.7 to 12.5 G, and with every lint on as many, within 0.3% (2026-12-23, Apple M3 Max, 16 cores, load 4 to 11, release builds,
`scripts/speed.py table --reps 7`, no cache, 4 threads, with `--default` and without; main at 17bb8cf before).

To be proven, a lint needs a table in [`scoreboard/proven.toml`](scoreboard/proven.toml), and a test in `src/proven.rs` that runs in CI
checks it against the rest of the repository:

- both nagz and clippy find it in the seeded fixtures, and the same (`scoreboard/fixtures.json`);
- every pinned corpus was compared with it on, at its levels and forced to warn, with no difference (`scoreboard/<name>.json`);
- it was compared on 200 crates of crates.io or more, with the clippy that the repository pins, and with no difference. The date, the
  command and the counts are in the table: CI can't run it again, so a reviewer does;
- the property tests' crates have findings of it (`GENERATED` in `tests/props/model.rs`, which a test holds against 1,000 of them), and no entry of their `KNOWN` is about it. An entry about every
  lint counts for each one that has its findings in code;
- it has no `Lint::gap`.

What keeps each of the others in preview, and how many lints each reason keeps there, by the same check
(a comparison on crates.io isn't asked for, as it is only made for a lint that has the rest):

```bash
cargo test --lib keeps_each_lint -- --ignored --nocapture
```

The ported lints by their state, as that check sorts them. A test holds the table to it, and `cargo test --lib write_the_readmes_table -- --ignored`
writes it. "gap" is what `Lint::gap` says of the lint, and `known: ..` an entry of `KNOWN` in `tests/props/vs_clippy.rs`:

<details>
<summary>Each lint, its state and what keeps it in preview</summary>

<!-- lints by state: begin -->

| lint | state | what keeps it in preview |
|---|---|---|
| `clippy::deprecated_clippy_cfg_attr` | **proven** | |
| `clippy::non_minimal_cfg` | **proven** | |
| `clippy::unnecessary_clippy_cfg` | **proven** | |
| `clippy::absolute_paths` | preview | a corpus compared without it; a difference in the fixtures; gap |
| `clippy::absurd_extreme_comparisons` | preview | a corpus compared without it; a difference in the fixtures; gap; nothing generated |
| `clippy::alloc_instead_of_core` | preview | a corpus compared without it; gap; known: std-path:level |
| `clippy::allow_attributes` | preview | a difference on a corpus; gap |
| `clippy::allow_attributes_without_reason` | preview | a difference on a corpus; gap |
| `clippy::almost_complete_range` | preview | gap |
| `clippy::approx_constant` | preview | gap |
| `clippy::arbitrary_source_item_ordering` | preview | a corpus compared without it; a difference in the fixtures; gap |
| `clippy::as_conversions` | preview | a corpus compared without it; a difference in the fixtures; gap |
| `clippy::as_pointer_underscore` | preview | a corpus compared without it; gap |
| `clippy::as_ptr_cast_mut` | preview | a corpus compared without it; a difference in the fixtures; gap |
| `clippy::as_underscore` | preview | a corpus compared without it; gap |
| `clippy::assertions_on_result_states` | preview | a corpus compared without it; a difference in the fixtures; gap |
| `clippy::await_holding_invalid_type` | preview | gap; nothing generated |
| `clippy::await_holding_lock` | preview | a corpus compared without it; a difference in the fixtures; gap; nothing generated |
| `clippy::await_holding_refcell_ref` | preview | a corpus compared without it; a difference in the fixtures; gap; nothing generated |
| `clippy::bad_bit_mask` | preview | a corpus compared without it; a difference in the fixtures; gap; nothing generated |
| `clippy::big_endian_bytes` | preview | a corpus compared without it; gap |
| `clippy::blanket_clippy_restriction_lints` | preview | gap |
| `clippy::block_scrutinee` | preview | gap |
| `clippy::blocks_in_conditions` | preview | gap |
| `clippy::borrowed_box` | preview | gap; known: glob-in-module |
| `clippy::box_collection` | preview | gap; known: glob-in-module |
| `clippy::builtin_type_shadow` | preview | gap |
| `clippy::byte_char_slices` | preview | gap |
| `clippy::cargo_common_metadata` | preview | a corpus compared without it; gap; nothing generated |
| `clippy::cfg_not_test` | preview | a corpus compared without it; gap |
| `clippy::chars_last_cmp` | preview | gap |
| `clippy::chars_next_cmp` | preview | gap |
| `clippy::checked_conversions` | preview | gap |
| `clippy::clear_with_drain` | preview | a corpus compared without it; gap |
| `clippy::clone_on_ref_ptr` | preview | a corpus compared without it; gap |
| `clippy::cmp_null` | preview | gap |
| `clippy::cognitive_complexity` | preview | a difference on a corpus; gap; nothing generated |
| `clippy::collapsible_else_if` | preview | gap |
| `clippy::collapsible_if` | preview | gap |
| `clippy::collection_is_never_read` | preview | a corpus compared without it; a difference in the fixtures; gap |
| `clippy::crate_in_macro_def` | preview | gap; nothing generated |
| `clippy::create_dir` | preview | a corpus compared without it; gap |
| `clippy::dbg_macro` | preview | gap |
| `dead_code` | preview | a corpus compared without it; gap |
| `clippy::debug_assert_with_mut_call` | preview | a corpus compared without it; gap |
| `clippy::decimal_bitwise_operands` | preview | a difference on a corpus; gap |
| `clippy::decimal_literal_representation` | preview | a corpus compared without it; gap |
| `clippy::default_instead_of_iter_empty` | preview | gap; nothing generated |
| `clippy::default_union_representation` | preview | a corpus compared without it; gap |
| `clippy::definition_in_module_root` | preview | a corpus compared without it; gap |
| `deprecated` | preview | a corpus compared without it; a difference in the fixtures; gap; known: legacy:constant |
| `clippy::deprecated_cfg_attr` | preview | gap; nothing generated |
| `clippy::deprecated_semver` | preview | gap; nothing generated |
| `clippy::deref_by_slicing` | preview | a corpus compared without it; gap |
| `clippy::derive_ord_xor_partial_ord` | preview | gap |
| `clippy::derive_partial_eq_without_eq` | preview | a corpus compared without it; a difference in the fixtures; gap |
| `clippy::derived_hash_with_manual_eq` | preview | gap |
| `clippy::disallowed_fields` | preview | gap; nothing generated |
| `clippy::disallowed_macros` | preview | gap; nothing generated |
| `clippy::disallowed_methods` | preview | a difference on a corpus; gap; nothing generated |
| `clippy::disallowed_names` | preview | gap |
| `clippy::disallowed_script_idents` | preview | a corpus compared without it; gap; nothing generated |
| `clippy::disallowed_types` | preview | gap; nothing generated |
| `clippy::doc_broken_link` | preview | gap; nothing generated |
| `clippy::doc_comment_double_space_linebreaks` | preview | gap; nothing generated |
| `clippy::doc_include_without_cfg` | preview | a corpus compared without it; gap |
| `clippy::doc_lazy_continuation` | preview | gap |
| `clippy::doc_link_code` | preview | a corpus compared without it; gap |
| `clippy::doc_link_with_quotes` | preview | gap |
| `clippy::doc_markdown` | preview | a difference on a corpus; gap |
| `clippy::doc_nested_refdefs` | preview | gap; nothing generated |
| `clippy::doc_overindented_list_items` | preview | gap |
| `clippy::doc_paragraphs_missing_punctuation` | preview | a corpus compared without it; a difference in the fixtures; gap |
| `clippy::doc_suspicious_footnotes` | preview | gap; nothing generated |
| `clippy::double_comparisons` | preview | gap |
| `clippy::double_parens` | preview | gap |
| `clippy::duplicate_mod` | preview | gap |
| `clippy::duplicate_underscore_argument` | preview | gap |
| `clippy::duplicated_attributes` | preview | gap |
| `clippy::elidable_lifetime_names` | preview | a difference on a corpus; gap; known: glob-in-module |
| `ellipsis_inclusive_range_patterns` | preview | a corpus compared without it; gap; nothing generated |
| `clippy::else_if_without_else` | preview | a difference on a corpus; gap |
| `clippy::empty_docs` | preview | gap |
| `clippy::empty_drop` | preview | a corpus compared without it; gap; known: glob-in-module |
| `clippy::empty_enum_variants_with_brackets` | preview | a corpus compared without it; gap |
| `clippy::empty_enums` | preview | a corpus compared without it; gap |
| `clippy::empty_line_after_doc_comments` | preview | gap |
| `clippy::empty_line_after_outer_attr` | preview | gap |
| `clippy::empty_loop` | preview | gap |
| `clippy::empty_structs_with_brackets` | preview | a corpus compared without it; gap |
| `clippy::enum_glob_use` | preview | a difference in the fixtures; a difference on a corpus; gap; known: import |
| `clippy::enum_variant_names` | preview | gap |
| `clippy::equatable_if_let` | preview | a corpus compared without it; gap |
| `clippy::erasing_op` | preview | a corpus compared without it; a difference in the fixtures; gap; nothing generated |
| `clippy::error_impl_error` | preview | a corpus compared without it; gap |
| `clippy::excessive_nesting` | preview | gap; nothing generated |
| `clippy::exhaustive_enums` | preview | a corpus compared without it; gap |
| `clippy::exhaustive_structs` | preview | a corpus compared without it; a difference in the fixtures; gap |
| `clippy::exit` | preview | a difference on a corpus; gap; nothing generated |
| `clippy::expect_used` | preview | a difference on a corpus; gap |
| `clippy::explicit_write` | preview | gap |
| `clippy::extra_unused_lifetimes` | preview | gap; known: glob-in-module |
| `clippy::extra_unused_type_parameters` | preview | gap |
| `clippy::fallible_impl_from` | preview | a corpus compared without it; gap |
| `clippy::field_scoped_visibility_modifiers` | preview | a difference on a corpus; gap |
| `clippy::filetype_is_file` | preview | a corpus compared without it; gap |
| `clippy::float_arithmetic` | preview | a corpus compared without it; a difference in the fixtures; gap |
| `clippy::float_cmp_const` | preview | a corpus compared without it; a difference in the fixtures; gap |
| `clippy::fn_params_excessive_bools` | preview | gap |
| `clippy::fn_to_numeric_cast_any` | preview | a corpus compared without it; gap |
| `clippy::format_push_string` | preview | a corpus compared without it; gap |
| `clippy::four_forward_slashes` | preview | gap |
| `clippy::from_over_into` | preview | gap; known: glob-in-module |
| `clippy::get_unwrap` | preview | a corpus compared without it; gap |
| `clippy::host_endian_bytes` | preview | a corpus compared without it; gap |
| `clippy::identity_op` | preview | a corpus compared without it; a difference in the fixtures; gap; nothing generated |
| `clippy::if_not_else` | preview | gap |
| `clippy::if_same_then_else` | preview | gap |
| `clippy::if_then_some_else_none` | preview | a corpus compared without it; gap |
| `clippy::ignore_without_reason` | preview | gap |
| `clippy::impl_hash_borrow_with_str_and_bytes` | preview | gap; nothing generated |
| `clippy::impl_trait_in_params` | preview | a corpus compared without it; gap |
| `clippy::implicit_return` | preview | a corpus compared without it; a difference in the fixtures; gap |
| `clippy::impossible_comparisons` | preview | a corpus compared without it; a difference in the fixtures; gap; nothing generated |
| `clippy::imprecise_flops` | preview | a corpus compared without it; gap |
| `clippy::inconsistent_digit_grouping` | preview | gap |
| `clippy::indexing_slicing` | preview | a difference in the fixtures; a difference on a corpus; gap; known: index:inferred |
| `clippy::ineffective_bit_mask` | preview | a corpus compared without it; a difference in the fixtures; gap; nothing generated |
| `clippy::ineffective_open_options` | preview | gap |
| `clippy::infallible_destructuring_match` | preview | gap |
| `clippy::infallible_try_from` | preview | gap |
| `clippy::infinite_loop` | preview | a corpus compared without it; gap |
| `clippy::inherent_to_string` | preview | gap |
| `clippy::inherent_to_string_shadow_display` | preview | gap; nothing generated |
| `clippy::init_numbered_fields` | preview | gap; known: glob-in-module |
| `clippy::inline_always` | preview | gap |
| `clippy::inline_asm_x86_att_syntax` | preview | a corpus compared without it; gap |
| `clippy::inline_asm_x86_intel_syntax` | preview | a corpus compared without it; gap |
| `clippy::inline_fn_without_body` | preview | gap |
| `clippy::inline_modules` | preview | a corpus compared without it; a difference in the fixtures; gap |
| `clippy::inline_trait_bounds` | preview | a corpus compared without it; gap |
| `clippy::int_plus_one` | preview | gap |
| `clippy::integer_division` | preview | a corpus compared without it; gap |
| `clippy::integer_division_remainder_used` | preview | a corpus compared without it; gap |
| `clippy::invisible_characters` | preview | gap; nothing generated |
| `clippy::is_digit_ascii_radix` | preview | a corpus compared without it; a difference in the fixtures; gap; nothing generated |
| `clippy::items_after_statements` | preview | a difference on a corpus; gap |
| `clippy::items_after_test_module` | preview | gap |
| `clippy::iter_nth_zero` | preview | a corpus compared without it; a difference in the fixtures; gap; nothing generated |
| `clippy::iter_on_empty_collections` | preview | a corpus compared without it; gap |
| `clippy::iter_on_single_items` | preview | a corpus compared without it; gap |
| `clippy::iter_over_hash_type` | preview | a corpus compared without it; gap |
| `clippy::iter_skip_zero` | preview | a corpus compared without it; a difference in the fixtures; gap; nothing generated |
| `clippy::iter_with_drain` | preview | a corpus compared without it; gap |
| `clippy::iterator_step_by_zero` | preview | a corpus compared without it; a difference in the fixtures; gap; nothing generated |
| `clippy::just_underscores_and_digits` | preview | gap |
| `clippy::large_digit_groups` | preview | gap |
| `clippy::large_include_file` | preview | a corpus compared without it; gap; nothing generated |
| `clippy::legacy_numeric_constants` | preview | gap; known: glob-in-module |
| `clippy::let_underscore_untyped` | preview | a corpus compared without it; a difference in the fixtures; gap |
| `clippy::let_with_type_underscore` | preview | gap |
| `clippy::linkedlist` | preview | gap; known: glob-in-module |
| `clippy::lint_groups_priority` | preview | gap |
| `clippy::literal_string_with_formatting_args` | preview | a corpus compared without it; a difference in the fixtures; gap |
| `clippy::little_endian_bytes` | preview | a corpus compared without it; gap |
| `clippy::lossy_float_literal` | preview | a corpus compared without it; gap |
| `clippy::macro_metavars_in_unsafe` | preview | a corpus compared without it; gap |
| `clippy::macro_use_imports` | preview | a difference in the fixtures; gap; nothing generated |
| `clippy::main_recursion` | preview | gap; nothing generated |
| `clippy::manual_assert` | preview | gap |
| `clippy::manual_async_fn` | preview | gap; nothing generated |
| `clippy::manual_c_str_literals` | preview | gap; nothing generated |
| `clippy::manual_map` | preview | a corpus compared without it; a difference in the fixtures; gap; nothing generated |
| `clippy::manual_non_exhaustive` | preview | gap; nothing generated |
| `clippy::manual_noop_waker` | preview | gap; nothing generated |
| `clippy::manual_range_contains` | preview | a corpus compared without it; a difference in the fixtures; gap; nothing generated |
| `clippy::manual_range_patterns` | preview | gap |
| `clippy::manual_take` | preview | gap |
| `clippy::many_single_char_names` | preview | a difference on a corpus; gap |
| `clippy::map_err_ignore` | preview | a corpus compared without it; gap |
| `clippy::map_unwrap_or` | preview | a difference on a corpus; gap; known: map-unwrap-or:unsettled; nothing generated |
| `clippy::map_with_unused_argument_over_ranges` | preview | a corpus compared without it; gap |
| `clippy::match_single_binding` | preview | gap |
| `clippy::mem_forget` | preview | a corpus compared without it; gap |
| `clippy::min_ident_chars` | preview | a corpus compared without it; a difference in the fixtures; gap |
| `clippy::min_max` | preview | a corpus compared without it; a difference in the fixtures; gap; nothing generated |
| `clippy::misrefactored_assign_op` | preview | gap |
| `clippy::missing_assert_message` | preview | a corpus compared without it; gap |
| `clippy::missing_asserts_for_indexing` | preview | a corpus compared without it; a difference in the fixtures; gap |
| `clippy::missing_docs_in_private_items` | preview | a corpus compared without it; a difference in the fixtures; gap |
| `clippy::missing_enforced_import_renames` | preview | gap; nothing generated |
| `clippy::missing_errors_doc` | preview | a corpus compared without it; a difference in the fixtures; gap |
| `clippy::missing_inline_in_public_items` | preview | a corpus compared without it; a difference in the fixtures; gap |
| `clippy::missing_panics_doc` | preview | a corpus compared without it; a difference in the fixtures; gap |
| `clippy::missing_safety_doc` | preview | gap |
| `clippy::missing_trait_methods` | preview | a corpus compared without it; a difference in the fixtures; gap |
| `clippy::mistyped_literal_suffixes` | preview | gap |
| `clippy::mixed_attributes_style` | preview | gap |
| `clippy::mixed_case_hex_literals` | preview | gap |
| `clippy::mixed_read_write_in_expression` | preview | a corpus compared without it; a difference in the fixtures; gap |
| `clippy::mod_module_files` | preview | a corpus compared without it; gap |
| `clippy::module_inception` | preview | gap |
| `clippy::module_name_repetitions` | preview | a corpus compared without it; a difference in the fixtures; gap |
| `clippy::modulo_arithmetic` | preview | a corpus compared without it; gap |
| `clippy::modulo_one` | preview | gap |
| `clippy::multi_assignments` | preview | gap |
| `clippy::multiple_bound_locations` | preview | gap |
| `clippy::multiple_inherent_impl` | preview | a corpus compared without it; a difference in the fixtures; gap; nothing generated |
| `clippy::must_use_unit` | preview | gap |
| `clippy::mut_from_ref` | preview | gap |
| `clippy::mutex_atomic` | preview | a corpus compared without it; gap |
| `clippy::mutex_integer` | preview | a corpus compared without it; gap |
| `clippy::needless_arbitrary_self_type` | preview | gap |
| `clippy::needless_bool` | preview | gap |
| `clippy::needless_bool_assign` | preview | gap |
| `clippy::needless_borrowed_reference` | preview | gap |
| `clippy::needless_doctest_main` | preview | gap |
| `clippy::needless_else` | preview | gap |
| `clippy::needless_ifs` | preview | gap |
| `clippy::needless_lifetimes` | preview | gap; known: glob-in-module |
| `clippy::needless_parens_on_range_literals` | preview | gap |
| `clippy::needless_pub_self` | preview | gap |
| `clippy::needless_range_loop` | preview | gap |
| `clippy::needless_raw_string_hashes` | preview | gap |
| `clippy::needless_raw_strings` | preview | gap |
| `clippy::needless_return` | preview | gap |
| `clippy::needless_type_cast` | preview | a corpus compared without it; a difference in the fixtures; gap |
| `clippy::negative_feature_names` | preview | a corpus compared without it; gap; nothing generated |
| `clippy::new_ret_no_self` | preview | gap |
| `clippy::no_mangle_with_rust_abi` | preview | gap |
| `clippy::non_ascii_literal` | preview | a difference on a corpus; gap |
| `non_camel_case_types` | preview | a corpus compared without it; gap |
| `non_snake_case` | preview | a corpus compared without it; gap |
| `non_upper_case_globals` | preview | a corpus compared without it; gap |
| `clippy::non_zero_suggestions` | preview | a corpus compared without it; a difference in the fixtures; gap |
| `clippy::nonsensical_open_options` | preview | gap |
| `clippy::nonstandard_macro_braces` | preview | gap |
| `clippy::octal_escapes` | preview | gap |
| `clippy::only_used_in_recursion` | preview | gap |
| `clippy::option_env_unwrap` | preview | gap |
| `clippy::option_option` | preview | a difference on a corpus; gap; known: glob-in-module |
| `clippy::out_of_bounds_indexing` | preview | a corpus compared without it; a difference in the fixtures; gap; nothing generated |
| `clippy::panic` | preview | a difference on a corpus; gap |
| `clippy::panic_in_result_fn` | preview | a difference on a corpus; gap |
| `clippy::partial_pub_fields` | preview | a difference on a corpus; gap |
| `clippy::partialeq_ne_impl` | preview | gap; known: glob-in-module |
| `clippy::path_buf_push_overwrite` | preview | a corpus compared without it; gap |
| `path_statements` | preview | a corpus compared without it; gap |
| `clippy::pathbuf_init_then_push` | preview | a corpus compared without it; gap |
| `clippy::permissions_set_readonly_false` | preview | gap |
| `clippy::pointer_format` | preview | a corpus compared without it; a difference in the fixtures; gap |
| `clippy::pointers_in_nomem_asm_block` | preview | gap; nothing generated |
| `clippy::possible_missing_comma` | preview | gap |
| `clippy::possible_missing_else` | preview | gap |
| `clippy::precedence` | preview | gap |
| `clippy::precedence_bits` | preview | a difference on a corpus; gap |
| `clippy::print_literal` | preview | gap |
| `clippy::print_stderr` | preview | a difference on a corpus; gap |
| `clippy::print_stdout` | preview | a difference in the fixtures; a difference on a corpus; gap |
| `clippy::print_with_newline` | preview | gap |
| `clippy::println_empty_string` | preview | gap |
| `clippy::pub_underscore_fields` | preview | gap; nothing generated |
| `clippy::pub_use` | preview | a difference on a corpus; gap; nothing generated |
| `clippy::pub_with_shorthand` | preview | a difference on a corpus; gap |
| `clippy::pub_without_shorthand` | preview | gap |
| `clippy::question_mark_used` | preview | a corpus compared without it; gap |
| `clippy::rc_buffer` | preview | a corpus compared without it; gap; known: glob-in-module |
| `clippy::rc_mutex` | preview | a corpus compared without it; gap; known: glob-in-module |
| `clippy::read_zero_byte_vec` | preview | a corpus compared without it; a difference in the fixtures; gap |
| `clippy::redundant_at_rest_pattern` | preview | gap |
| `clippy::redundant_comparisons` | preview | a corpus compared without it; a difference in the fixtures; gap; nothing generated |
| `clippy::redundant_feature_names` | preview | a corpus compared without it; gap; nothing generated |
| `clippy::redundant_field_names` | preview | gap |
| `clippy::redundant_pattern` | preview | gap |
| `clippy::redundant_pub_crate` | preview | a corpus compared without it; a difference in the fixtures; gap |
| `redundant_semicolons` | preview | a corpus compared without it; gap |
| `clippy::redundant_static_lifetimes` | preview | gap |
| `clippy::redundant_test_prefix` | preview | a corpus compared without it; gap |
| `clippy::redundant_type_annotations` | preview | a corpus compared without it; a difference in the fixtures; gap |
| `clippy::ref_option_ref` | preview | gap; known: glob-in-module; nothing generated |
| `clippy::ref_patterns` | preview | a corpus compared without it; gap |
| `clippy::renamed_function_params` | preview | a corpus compared without it; a difference in the fixtures; gap |
| `clippy::repeat_once` | preview | a corpus compared without it; a difference in the fixtures; gap; nothing generated |
| `clippy::repr_packed_without_abi` | preview | gap |
| `clippy::reserve_after_initialization` | preview | gap |
| `clippy::rest_pat_in_fully_bound_structs` | preview | a corpus compared without it; gap |
| `clippy::rest_pattern_accessible_field` | preview | a corpus compared without it; a difference in the fixtures; gap |
| `clippy::return_and_then` | preview | a corpus compared without it; gap |
| `clippy::reversed_empty_ranges` | preview | a corpus compared without it; a difference in the fixtures; gap; nothing generated |
| `clippy::same_functions_in_if_condition` | preview | gap |
| `clippy::same_name_method` | preview | a corpus compared without it; a difference in the fixtures; gap |
| `clippy::search_is_some` | preview | a corpus compared without it; gap |
| `clippy::self_assignment` | preview | a difference on a corpus; gap |
| `clippy::self_named_constructors` | preview | gap |
| `clippy::self_named_module_files` | preview | a corpus compared without it; a difference in the fixtures; gap |
| `clippy::self_only_used_in_recursion` | preview | gap; nothing generated |
| `clippy::semicolon_inside_block` | preview | a corpus compared without it; gap |
| `clippy::semicolon_outside_block` | preview | a corpus compared without it; gap |
| `clippy::separated_literal_suffix` | preview | a difference on a corpus; gap |
| `clippy::serde_api_misuse` | preview | gap; nothing generated |
| `clippy::set_contains_or_insert` | preview | a corpus compared without it; a difference in the fixtures; gap |
| `clippy::shadow_reuse` | preview | a corpus compared without it; gap |
| `clippy::shadow_same` | preview | a corpus compared without it; gap |
| `clippy::shadow_unrelated` | preview | a corpus compared without it; gap |
| `clippy::should_panic_without_expect` | preview | gap |
| `clippy::similar_names` | preview | a difference on a corpus; gap |
| `clippy::single_char_lifetime_names` | preview | a difference on a corpus; gap |
| `clippy::single_component_path_imports` | preview | gap; nothing generated |
| `clippy::single_element_loop` | preview | gap |
| `clippy::single_option_map` | preview | a corpus compared without it; a difference in the fixtures; gap |
| `clippy::some_filter` | preview | gap; nothing generated |
| `clippy::std_instead_of_alloc` | preview | a corpus compared without it; gap; known: std-path:level |
| `clippy::std_instead_of_core` | preview | a corpus compared without it; a difference in the fixtures; gap; known: std-path:level |
| `clippy::str_to_string` | preview | a corpus compared without it; gap |
| `clippy::string_add` | preview | a corpus compared without it; gap |
| `clippy::string_add_assign` | preview | a corpus compared without it; gap |
| `clippy::string_lit_as_bytes` | preview | a corpus compared without it; gap |
| `clippy::string_lit_chars_any` | preview | a corpus compared without it; gap |
| `clippy::string_slice` | preview | a difference on a corpus; gap |
| `clippy::struct_excessive_bools` | preview | gap |
| `clippy::struct_field_names` | preview | a difference on a corpus; gap; nothing generated |
| `clippy::suboptimal_flops` | preview | a corpus compared without it; a difference in the fixtures; gap |
| `clippy::suspicious_arithmetic_impl` | preview | gap |
| `clippy::suspicious_assignment_formatting` | preview | gap |
| `clippy::suspicious_doc_comments` | preview | gap |
| `clippy::suspicious_else_formatting` | preview | gap; nothing generated |
| `clippy::suspicious_op_assign_impl` | preview | gap |
| `clippy::suspicious_open_options` | preview | gap |
| `clippy::suspicious_operation_groupings` | preview | a corpus compared without it; gap |
| `clippy::suspicious_splitn` | preview | a corpus compared without it; a difference in the fixtures; gap; nothing generated |
| `clippy::suspicious_unary_op_formatting` | preview | gap |
| `clippy::suspicious_xor_used_as_pow` | preview | a corpus compared without it; gap |
| `clippy::tabs_in_doc_comments` | preview | gap |
| `clippy::test_attr_in_doctest` | preview | gap |
| `clippy::tests_outside_test_module` | preview | a corpus compared without it; gap |
| `clippy::to_string_trait_impl` | preview | gap; known: glob-in-module |
| `clippy::todo` | preview | gap |
| `clippy::too_long_first_doc_paragraph` | preview | a corpus compared without it; gap |
| `clippy::too_many_arguments` | preview | gap |
| `clippy::too_many_lines` | preview | a difference on a corpus; gap; nothing generated |
| `clippy::toplevel_ref_arg` | preview | gap |
| `clippy::trailing_empty_array` | preview | a corpus compared without it; gap |
| `clippy::trivial_regex` | preview | a corpus compared without it; gap; nothing generated |
| `clippy::trait_duplication_in_bounds` | preview | a corpus compared without it; gap |
| `clippy::try_err` | preview | a corpus compared without it; gap |
| `clippy::tuple_array_conversions` | preview | a corpus compared without it; a difference in the fixtures; gap |
| `clippy::type_complexity` | preview | a difference on a corpus; gap |
| `clippy::type_repetition_in_bounds` | preview | a corpus compared without it; gap |
| `clippy::undocumented_unsafe_blocks` | preview | a difference in the fixtures; a difference on a corpus; gap |
| `unexpected_cfgs` | preview | a corpus compared without it; gap |
| `clippy::unicode_not_nfc` | preview | gap; nothing generated |
| `clippy::uninhabited_references` | preview | a corpus compared without it; gap |
| `clippy::unimplemented` | preview | gap |
| `clippy::unnecessary_literal_bound` | preview | gap; nothing generated |
| `clippy::unnecessary_rest_pattern` | preview | a corpus compared without it; a difference in the fixtures; gap |
| `clippy::unnecessary_safety_comment` | preview | a corpus compared without it; gap |
| `clippy::unnecessary_safety_doc` | preview | a corpus compared without it; gap |
| `clippy::unnecessary_self_imports` | preview | gap; nothing generated |
| `clippy::unnecessary_struct_initialization` | preview | a corpus compared without it; gap |
| `clippy::unneeded_field_pattern` | preview | gap |
| `clippy::unneeded_struct_pattern` | preview | a corpus compared without it; a difference in the fixtures; gap; nothing generated |
| `clippy::unneeded_wildcard_pattern` | preview | gap |
| `clippy::unnested_or_patterns` | preview | gap; nothing generated |
| `clippy::unreachable` | preview | gap |
| `clippy::unreadable_literal` | preview | a difference on a corpus; gap |
| `unsafe_code` | preview | a difference on a corpus; gap |
| `clippy::unsafe_removed_from_name` | preview | gap; nothing generated |
| `clippy::unseparated_literal_suffix` | preview | a difference on a corpus; gap |
| `clippy::unused_async` | preview | a difference on a corpus; gap; nothing generated |
| `clippy::unused_async_trait_impl` | preview | gap; nothing generated |
| `unused_attributes` | preview | a corpus compared without it; gap |
| `unused_braces` | preview | a corpus compared without it; gap |
| `unused_doc_comments` | preview | a corpus compared without it; gap |
| `unused_imports` | preview | a corpus compared without it; gap; known: import:glob |
| `unused_labels` | preview | a corpus compared without it; gap |
| `unused_macros` | preview | a corpus compared without it; gap |
| `unused_parens` | preview | a corpus compared without it; gap |
| `clippy::unused_peekable` | preview | a corpus compared without it; a difference in the fixtures; gap |
| `clippy::unused_result_ok` | preview | a corpus compared without it; gap |
| `clippy::unused_rounding` | preview | a corpus compared without it; gap |
| `clippy::unused_self` | preview | a difference on a corpus; gap; nothing generated |
| `clippy::unused_unit` | preview | gap |
| `clippy::unusual_byte_groupings` | preview | gap |
| `clippy::unwrap_in_result` | preview | a corpus compared without it; a difference in the fixtures; gap |
| `clippy::unwrap_used` | preview | a difference on a corpus; gap; known: unwrap:user-type |
| `clippy::upper_case_acronyms` | preview | gap |
| `clippy::use_debug` | preview | a corpus compared without it; gap |
| `clippy::use_self` | preview | a corpus compared without it; a difference in the fixtures; gap |
| `clippy::useless_attribute` | preview | gap |
| `clippy::useless_concat` | preview | gap |
| `clippy::useless_let_if_seq` | preview | a corpus compared without it; gap |
| `clippy::verbose_bit_mask` | preview | gap; nothing generated |
| `clippy::verbose_file_reads` | preview | a corpus compared without it; gap |
| `clippy::while_float` | preview | a corpus compared without it; gap |
| `while_true` | preview | a corpus compared without it; gap |
| `clippy::wildcard_dependencies` | preview | a corpus compared without it; gap; nothing generated |
| `clippy::wildcard_enum_match_arm` | preview | a corpus compared without it; a difference in the fixtures; gap |
| `clippy::wildcard_imports` | preview | a difference in the fixtures; a difference on a corpus; gap; known: import; nothing generated |
| `clippy::write_literal` | preview | gap |
| `clippy::write_with_newline` | preview | gap |
| `clippy::writeln_empty_string` | preview | gap |
| `clippy::zero_divided_by_zero` | preview | a corpus compared without it; a difference in the fixtures; gap; nothing generated |
| `clippy::zero_prefixed_literal` | preview | gap |
| `clippy::zero_ptr` | preview | gap |

<!-- lints by state: end -->

</details>

A difference is allowed only where clippy is wrong, and the table then has, for each, the smallest code that shows it, why
clippy is wrong, the test that holds nagz to it, and the issue at clippy's. When a new record of the scoreboard has a difference that
the table doesn't explain, the test fails until the lint is out of `PROVEN`. Its budget is the speed guard's ("Speed").

The scoreboard, the fixtures and the property tests check every lint, in preview or not (`--preview all`).

### Code that is switched off

nagz reads every file whatever its `cfg`s, and `cargo clippy` sees one build. By default nagz matches clippy (#136): it
drops a finding in code that a `cfg` is known to leave out of `cargo clippy --workspace --all-targets` on the machine that nagz runs on. That is
code for another target (`cfg(windows)` on a Mac), under a feature that such a run doesn't turn on, under a name that nothing sets
(`cfg(any())`, `cfg(miri)`), and in a target whose `required-features` are off.

A target's names and `test` are known for each build. A feature or any other name is known to be off only where nagz has read all that may
turn it on. Where one of these is there, nagz doesn't know, and it reports:

| What is there | What isn't known to be off |
|---|---|
| A build script in the package | Every feature and every name but the target's, in that package: what the script prints isn't read, as it may come from any crate. Of the names of other tools (`docsrs`, `loom`, `fuzzing`), those that the script's text has |
| `--cfg x` in `rustflags` of cargo's configuration (`CARGO_HOME`'s too), `RUSTFLAGS`, `CARGO_ENCODED_RUSTFLAGS`, `CARGO_BUILD_RUSTFLAGS` or `CARGO_TARGET_<triple>_RUSTFLAGS` | That name or feature, in every package |
| A `rustc-wrapper` other than `sccache`, `ccache` and `cachepot`, or a configuration with an `include` | Every name but the target's |
| A run in a workspace above, a `package.workspace` in the root's manifest, a member or a `path` dependency outside of the directory, or a `[patch]` in cargo's configuration | Every feature, in every package |
| A `[patch]` or `[replace]` in the manifest with a package of the tree | Every feature of that package and of those that it depends on by a `path` |
| An `include!` of the file, or a `mod` for it that a macro writes or that is in a function | What the `cfg` on its other `mod` leaves out, in the file and in those that it loads |

So in a package with a build script, nagz still reports what is in the code of a feature that is off, as it did for all code before.

Without a flag of cargo's, nagz judges features as a run without those flags has them, so code under a feature that is off by default counts as
switched off, also in a repository whose own clippy run turns that feature on. When your CI runs clippy with other features or for another
target, give nagz the same flags ("One configuration, or several"). To check all code whatever its `cfg`, put `check-cfg-off = true` in
nagz's table, or pass `--check-cfg-off`.

- `debug_assertions` is what the `dev` profile in the root's `Cargo.toml` makes of it, and on where that says nothing, so code under
  `cfg(not(debug_assertions))` counts as switched off by default. nagz can't tell, and checks the code, where something else may say otherwise:
  cargo's configuration, a `CARGO_PROFILE_DEV_*` variable, a flag of rustc's, a wrapper, the profile's `build-override` (for every package), its table for the
  package, or a manifest above the root. A run of `cargo clippy --release` is one with flags ("One configuration, or several").
- nagz can't tell either, and checks the code, for: `panic = ".."`, `target_feature`, a name with a value that isn't a
  feature's, a feature that only some builds of the package have, and a package that is in no run over the workspace. A file that nagz only
  guesses to be loaded by a `mod`, or that a macro which it can't expand may load, is judged by its own `cfg`s alone. So is any file that a macro
  may load by a name that it is given (`mod $name;`), as nagz doesn't follow each use of such a macro.
- Many lints, such as `implicit_return` and `borrowed_box`, go the other way: they report only in code that is known to be on here. So
  `#[cfg(unix)]` code has their findings on Linux and macOS, and what nagz can't tell of has none; their `Lint::gap` says so.
- Five lints report in such code by default too, as clippy runs them before it applies a `cfg`: `deprecated_cfg_attr`,
  `deprecated_clippy_cfg_attr`, `non_minimal_cfg`, `nonstandard_macro_braces` and `unnecessary_clippy_cfg`. In a file whose `mod` is switched off
  they don't: rustc never loads it.
- Of a crate that a `#![cfg(..)]` in its root switches off, the attributes and docs above that line are still linted, at the levels that they set, as
  rustc keeps those. In a module's file they aren't. Docs on both sides of that line are read as one text, so a link's definition or a closing
  backtick below it can hide a finding above it.
- Not seen, so that nagz may say nothing of code that clippy checks:
  - `--config` on cargo's own command line, and a toolchain whose own target isn't the one nagz was built for;
  - for a file whose `mod` is switched off, that it is loaded by a `mod` that a macro writes which nagz can't expand, or by a macro that is
    given the word `mod` (`$k $name;`) or the name `include` (`$m!("m.rs")`);
  - for such a file, a load in a spelling that is rare: two blanks, a line break or `r#` in `use std::include as inc`, a comment before a
    macro's `$name`, a file that isn't `.rs` and includes a file of another package, or a link to a file behind a link to a directory.
- Findings then depend on the machine, as clippy's do: one in `cfg(target_os = "linux")` code isn't there on a Mac. `CARGO_BUILD_TARGET` and
  `build.target` in cargo's configuration count.
- With the setting, a lint that needs to know what a build has still says nothing of code that no build here has, as before.
- What keeps a file from being read is an error in switched-off code too, as before.

### One configuration, or several

With any of cargo's flags for what is compiled, nagz lints what `cargo clippy` with the same flags compiles, at the levels that it has there,
and nothing else (#105):

```bash
nagz . --workspace --all-targets --all-features
nagz . --target wasm32-unknown-unknown -p core -p codec --no-default-features --features codec/alloc
```

- `--features` (also `package/feature`), `--all-features`, `--no-default-features`, `--target` (repeatable), `-p`/`--package`, `--workspace`,
  `--exclude`, `--lib`, `--bins`, `--bin NAME`, `--tests`, `--examples`, `--benches`, `--all-targets`, `--profile NAME` and `--release` mean what
  they mean to cargo. `--locked`, `--frozen` and `--offline` change nothing but with `--types`, which runs cargo and hands them on. As with cargo, one flag alone leaves the rest at cargo's
  defaults, which aren't those of nagz without flags: `nagz . --features x` lints the libraries and binaries of the root's package, or of
  the `default-members`, and no tests. `--profile test` builds what is asked for with `cfg(test)`, as in `cargo check`.
- Without `--target`, `CARGO_BUILD_TARGET` counts, and then `build.target` in cargo's configuration: one target in the nearest place that has any.
  Cargo joins lists of targets, with the variable's too (not seen: `host-tuple` in a list in `CARGO_HOME`'s configuration, and a list of one
  target there beside the variable). Where an `include` may name a target, nagz refuses (exit 2) and asks for `--target`.
- Features are resolved as cargo does: by the workspace's `resolver`, `dep/x`, `dep?/x` and `dep:x`, apart for build scripts and proc macros, and with
  dev-dependencies only where a test, an example or a benchmark is built. clippy also looks at the library of each member that a
  selected package depends on, and so does nagz.
- `check-cfg-off` in nagz's table doesn't count here, and a file that no crate is seen to load isn't linted: a `note:` names it.
- **What nagz can't tell is an error (exit 4) and no finding.** When a finding hangs on a `cfg` that it can't evaluate, stderr names the lint and the
  lines. That is a name that a build script, `RUSTFLAGS` or a wrapper may set, and, without `--target`, one that differs between the targets that
  this machine may be, such as `target_env`. `debug_assertions` is one too where a flag of rustc's, a `package` or `build-override` of the
  profile, cargo's configuration or a `CARGO_PROFILE_*` variable may say otherwise than the profile in the root's `Cargo.toml`, and so is
  `panic` where a flag or, outside of a test's build, a profile sets it. `required-features` that name a feature of a package outside of the tree are one too, unless a
  manifest here asks for that feature.
- Refused (exit 2), as with cargo: a package, feature, binary or profile that isn't there. Also refused: flags that compile no file, a target that rustc doesn't have
  built in, a root that is a member of a workspace above it, `-p` with a version or a path, and `--base` and
  `--check-cfg-off` beside these flags. `--types` goes with them ("Types"), and so does `--fix`.
- Not seen: what a package outside of the directory asks of one inside it, but for a `[patch]`, whose packages' features aren't known then. Nor is
  a finding whose code and whose level hang on the same unknown name: an `unwrap()` under `#[cfg(has_x)]` in a package that
  allows the lint where `not(has_x)`.

`--config-set FILE` lints several configurations in one run and parses each file once. The file has a name for each, with its flags as a text or a list:

```toml
host = "--workspace --all-targets"
all = "--workspace --all-targets --all-features"
wasm = ["--target", "wasm32-unknown-unknown", "--package", "core"]
```

Each finding is printed once, with the names of the configurations that have it: `= note: \`clippy::todo\`, in all, wasm`. In `json` they are a child of level
`note`, after what clippy suggests, and in `short` they follow the message. What one configuration leaves unchecked makes the run exit 4.

Compared with `cargo clippy` with the same flags and each ported lint at `--force-warn` (2026-12-25, a cloud VM with 4 cores, x86_64 Linux): on this
repository with CI's `--locked --all-targets --profile ci`, nagz gives 0 findings that clippy doesn't, where `--check-cfg-off` gives 339; on
tinkworks/waaagh with 7 sets of flags, 2 `expect_used` in compiled code, which nagz has without flags too, and none in other code. No finding
that `--check-cfg-off` has and clippy too is lost in any of them. To compare again: `cargo test --test props nagz_with_cargo_s_flags`, on random workspaces.

On the 17 repositories pinned then (one since archived), with the flags of each of the 26 clippy runs that their CI makes (`python3 -I scripts/scoreboard.py corpus --all`, the same day and
kind of machine):

- At the repositories' own levels nagz gives clippy's findings, but for 2 `map_unwrap_or` in tot whose receiver's type the text doesn't say. It misses them without flags too,
  and gives both with `--types` and tot's own flags ("Types").
- With each ported lint at `--force-warn` no finding is in code that the run doesn't compile. `--check-cfg-off` gives 3,950 that clippy doesn't, and the flags leave 60, in compiled code:
  nearly all `expect` on what can't fail (`Infallible`, `!`), 4 at a `tokio::select!` and 5 `doc_markdown`. nagz gives all 60 without flags too.
- 80 findings of clippy's in simee are under names that its build scripts set (`hv`, `soft`). nagz names them, and 193 more that this machine's clippy
  doesn't have, as unchecked (exit 4). No other is lost to the flags.

### Use it in a repository

The goal is nagz in place of clippy in every tinkworks repository and in simee. It isn't there yet: it ports 362 lints,
nearly all in preview, so today it runs beside the clippy step, with a table that says which lints it checks ("Proven and preview"), and **removing that step would lose checks**. What clippy's step does that
nagz doesn't:

- Every other lint, and what a ported lint misses: "Which repositories can switch" below has the failures of CI that
  nagz would have missed.
- rustc's own warnings, which `-D warnings` denies in that step: `dead_code`, `unused_variables`, `unused_must_use` and the rest, but for 17 that nagz ports ("What `-D warnings` gates beside clippy's lints", below).
- Compiling: every feature set, the examples, and the code for another target (`clippy --target` for macOS and Windows).
  With the same flags nagz lints that code, but doesn't check that it compiles: `cargo check` does, by the command there.

And what to know of nagz itself before it gates anything:

- A finding at `warn` exits 0 without `-D warnings`, which the steps below pass.
- It skips code that is switched off here, as clippy does, unless `check-cfg-off` is set ("Code that is switched off"). Where it can't
  tell, it reports what clippy may skip.
- `needless_range_loop` doesn't read macro arguments, so it can report a loop that clippy accepts because of what an
  `assert_eq!` or `println!` in it names.
- In a macro's arguments, an attribute on a `{ .. }` can count for what follows it: when an operator comes next, and the
  arguments aren't Rust's own syntax or parse as one expression (`m!(#[allow(..)] for a in b {} -c.unwrap())`), nagz
  takes both for one expression and misses a finding that clippy may report.
- It expands the calls of the crate's own `macro_rules!` and of those that a library exports, where it can tell which macro a call is of and cargo has
  unpacked the library ("What a file's macros write"): what another macro does with its arguments, or a proc macro, isn't seen without `--types`.
- A macro with the name of one of std's is taken for std's when another crate gives it, by
  `#[macro_use]`. When a file of a crate defines one that others may call, nagz takes no call of that name in
  the crate for std's, unless it is written `std::`, and none in the whole package when its library exports the macro:
  it can miss a finding there, and gives no false one.
- In edition 2015, the argument of `try!(..)` is read as a macro's: only the lints that look in macros' arguments see what is
  in it, and clippy reports every lint there. A crate's own `try!` is taken for std's.
- A level in a `cfg_attr` that a feature or a target decides (`cfg_attr(unix, allow(..))`) counts as in a `cargo clippy --workspace
  --all-targets` on the machine that nagz runs on, or in the run that cargo's flags name.
  Where nagz can't tell, it sets no level: "Lint levels" below says when. The lints about attributes go by the same: `#[cfg_attr(unix, allow(..))]`
  is an `allow` to them on Linux and on a Mac, and one that nagz can't tell of is left alone. So do six of the lints on docs: `doc_link_code`,
  `doc_paragraphs_missing_punctuation`, `doc_suspicious_footnotes`, `needless_doctest_main`, `suspicious_doc_comments` and `test_attr_in_doctest`. The
  others still leave alone all docs that such a `cfg_attr` may add to.
- A `cfg` that a `cfg_attr` gives (`cfg_attr(unix, cfg(not(test)))`) counts for the lints that look only at code which is known to be on, those of
  clippy's `restriction` group mostly, in each build by itself (`Config::keeps`). They left all code under one alone (#42).
- `duplicate_mod` leaves two loads of a file alone when a `cfg` that nagz can't tell of here may leave out one and keep the other
  (`mod a;` and `#[cfg(target_feature = "avx")] mod b;`). Where it can tell, as for `cfg(unix)`, it goes by that.
- `missing_safety_doc` reports an item unless nagz proves that it is hidden in every build that has it (the rule is at the
  top of `src/names.rs`). Where rustc calls a name ambiguous, clippy takes the item of one glob; nagz hides an item only
  when both come from globs of modules and the first is seen to give the name in each build that has the other (one glob of its
  module that comes first is enough, however many more name it, and so are several that share the builds between them; a glob whose path goes
  through an import, as `use a as b; use b::*;`, comes after every one that doesn't, wherever it is written;
  and what a macro writes, or has an attribute that may be one, as `derive` is, isn't seen to come first), and it reports the rest too, which can be a finding too many. Nor does it take for a proof an import under way, a name from a
  `cfg` it doesn't know, two `cfg`s that aren't known to be on together, another crate's name, or a name that a `cfg`
  leaves out of some builds, and a crate that asks for more proofs than a bound of work per crate allows (`FUEL_BASE`) is
  read without them.
- Like cargo, it leaves a nested workspace alone, with every package below its root that isn't a member of the workspace it is
  run on: run it once for each (`nagz desktop`). Run on a directory with no `Cargo.toml` of its own, it does lint those packages.
  A `clippy.toml` above that root counts, as it does for clippy.

Without that table the steps below fail (exit 4): no lint is on. `preview = ["all"]` checks all that nagz ports, and each lint
that `[lints]` names and nagz doesn't port goes in `off`.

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

#### What `-D warnings` gates beside clippy's lints

`cargo clippy -- -D warnings` also compiles, and fails on what rustc itself warns of. nagz does neither, but for the lints of rustc's in the first row
below. So a step that takes the place of clippy's is two: nagz, and

```bash
cargo check --workspace --all-targets --config 'build.warnings="deny"'
```

once for each set of flags that the clippy step ran with: the same `--features`, `--all-features` or `--no-default-features`, and the same `--target`. `build.warnings` denies
what a workspace's own crates warn of, as `-D warnings` does, and leaves the flags of the build alone, so what `RUSTFLAGS=-Dwarnings` would compile again stays cached.
It exits with 101 on a warning (cargo 1.100.1, 2026-12-26). A build of the tests with the same setting does as well, for the targets that it builds.

What rustc 1.101.0 has at warn by default (`rustc -W help`), and who answers it. A test holds the table to rustc's list and to nagz's lints:

| rustc's lints | who | why |
|---|---|---|
| `ellipsis_inclusive_range_patterns`, `non_camel_case_types`, `non_snake_case`, `non_upper_case_globals`, `path_statements`, `redundant_semicolons`, `unused_braces`, `unused_doc_comments`, `unused_labels`, `unused_parens`, `while_true` | nagz, in preview | what is written decides them; `Lint::gap` says what each misses |
| `unused_attributes` | nagz, in preview | what an attribute is on and the others beside it decide it; what only the root of a crate may have is left to `cargo check` in the attributes of a file itself |
| `unexpected_cfgs` | nagz, in preview | the manifest, cargo's flags and what the build script prints in plain strings declare the names; with a script that nagz can't read whole, only features are judged |
| `deprecated` | nagz, in preview | the paths that name an item of the same crate; what another crate deprecates, std and the workspace's own too, and a method or a field of a value are left to `cargo check` |
| `unused_imports` | nagz, in preview | a name that nothing in reach of the import has; what may be a trait, which its methods use, most globs and a `pub use` that the crate exports are left to `cargo check` |
| `dead_code` | nagz, in preview | a private item whose name nothing in reach of it has; a `pub` or `pub(crate)` item, a method, a field, a variant and what only dead code names are left to `cargo check` |
| `unused_macros` | nagz, in preview | a `macro_rules!` that isn't exported and whose name nothing in the crate calls; one that only another unused macro calls is left to `cargo check` |
| `unreachable_code`, `unreachable_patterns`, `unused_assignments`, `unused_must_use`, `unused_mut`, `unused_unsafe`, `unused_variables` | `cargo check` | they need types, liveness or borrows |
| `ambiguous_derive_helpers`, `ambiguous_glob_imported_traits`, `ambiguous_glob_reexports`, `ambiguous_import_visibilities`, `ambiguous_panic_imports`, `ambiguous_wide_pointer_comparisons`, `anonymous_parameters`, `array_into_iter`, `asm_sub_register`, `async_fn_in_trait`, `bad_asm_style`, `bare_trait_objects`, `boxed_slice_into_iter`, `break_with_label_and_loop`, `c_void_returns`, `clashing_extern_declarations`, `coherence_leak_check`, `confusable_idents`, `const_evaluatable_unchecked`, `const_item_interior_mutations`, `const_item_mutation`, `dangling_pointers_from_locals`, `dangling_pointers_from_temporaries`, `deprecated_where_clause_location`, `double_negations`, `drop_bounds`, `dropping_copy_types`, `dropping_references`, `duplicate_macro_attributes`, `dyn_drop`, `exported_private_dependencies`, `float_literal_f32_fallback`, `for_loops_over_fallibles`, `forbidden_lint_groups`, `forgetting_copy_types`, `forgetting_references`, `function_casts_as_integer`, `function_item_references`, `hidden_glob_reexports`, `improper_ctypes`, `improper_ctypes_definitions`, `improper_gpu_kernel_arg`, `incomplete_features`, `inline_no_sanitize`, `integer_to_ptr_transmutes`, `internal_eq_trait_method_impls`, `internal_features`, `invalid_doc_attributes`, `invalid_from_utf8`, `invalid_nan_comparisons`, `invalid_value`, `irrefutable_let_patterns`, `large_assignments`, `late_bound_lifetime_arguments`, `linker_messages`, `malformed_diagnostic_attributes`, `malformed_diagnostic_filters`, `malformed_diagnostic_format_literals`, `map_unit_fn`, `method_call_on_diverging_infer_var`, `mismatched_lifetime_syntaxes`, `misplaced_diagnostic_attributes`, `missing_abi`, `missing_gpu_kernel_export_name`, `mixed_script_confusables`, `named_arguments_used_positionally`, `non_contiguous_range_endpoints`, `non_fmt_panics`, `non_local_definitions`, `non_shorthand_field_patterns`, `noop_method_call`, `opaque_hidden_inferred_bound`, `overlapping_range_endpoints`, `partial_stack_protector`, `private_bounds`, `private_interfaces`, `ptr_to_integer_transmute_in_consts`, `recursion_depth_exceeding_limit`, `refining_impl_trait_internal`, `refining_impl_trait_reachable`, `renamed_and_removed_lints`, `repeated_reprs`, `repr_c_enums_larger_than_int`, `rtsan_nonblocking_async`, `self_constructor_from_outer_item`, `semicolon_in_expressions_from_non_local_macros`, `special_module_name`, `stable_features`, `static_mut_refs`, `suspicious_double_ref_op`, `suspicious_runtime_symbol_definitions`, `tail_call_track_caller`, `trivial_bounds`, `type_alias_bounds`, `tyvar_behind_raw_pointer`, `uncommon_codepoints`, `unconditional_recursion`, `uncovered_param_in_projection`, `unevaluated_default_field_value`, `unfulfilled_lint_expectations`, `ungated_async_fn_track_caller`, `unknown_diagnostic_attributes`, `unknown_lints`, `unnameable_test_items`, `unnecessary_transmutes`, `unpredictable_function_pointer_comparisons`, `unreachable_cfg_select_predicates`, `unstable_name_collisions`, `unstable_syntax_pre_expansion`, `unsupported_calling_conventions`, `unused_allocation`, `unused_associated_type_bounds`, `unused_comparisons`, `unused_features`, `unused_visibilities`, `useless_ptr_null_checks`, `uses_power_alignment` | `cargo check` | not looked at one by one: most need types, or are about a build's flags |

What rustc has at deny by default is `cargo check`'s too. An attribute, `[lints.rust]` and the groups `nonstandard_style`, `unused`, `rust_2018_idioms` and
`rust_2021_compatibility` set the levels of the first row as they do for rustc.

### Which repositories can switch

A repository's pull requests move from clippy to nagz once nagz covers every clippy lint that has failed there
(tinkworks/mek#363; #44 tracks it). Read on 2026-12-23 for the 28 Rust repositories of tinkworks (one, since archived, is left out below): the logs of the
failed jobs in CI runs whose last attempt failed. Left out are workflows and jobs whose name says that they run no
clippy, spectra's runs up to 2026-08-06 and two of pgmem's in May, whose logs GitHub no longer had. 24 runs failed on a clippy lint, on 8
lints between them, and nagz ports all 8. A ported lint can still miss the site, so nagz (43eecec) ran on the head
commit of each of the 24 and on each repository's main, as `nagz . -D warnings` (in `desktop/` too for spectra):

| repositories | clippy lints that failed (runs) | nagz on those commits | what is in the way |
|---|---|---|---|
| ci-verdict, kae-spectra-proc, kae-spectra-sys, lock-rules, one-unit, perf-report, release-plan, repo-rules, repo-upkeep, rune-goldens, rune-i18n-lint, rune-render-lint, rune-web-build, tlala | none | | nothing found |
| kae-spectra-host | `doc_markdown` (2) | finds both | nothing found |
| nagz, rok, rune-a11y-lint | none | | findings on main in files that their clippy step doesn't lint (#98) |
| pgmem | `cognitive_complexity` (6) | finds all 6 with `-D clippy::cognitive_complexity`, as its CI passes to clippy | that CI step has `--lib --bins`, and nagz with the flag also reports 3 test functions on main (#105) |
| pgmig | `cognitive_complexity` (2) | finds both, with the same flag | the same, with 1 test function |
| spectra | `cognitive_complexity` (1), `disallowed_methods` (1) | finds the first; none of the second's 162 sites | they are in `desktop/`, whose `clippy.toml` is the one above it; #99, fixed since that run, has nagz find 139 of the 162 |
| erk | `needless_raw_string_hashes` and `type_complexity` (the same 2), `map_unwrap_or` (1) | finds all but `map_unwrap_or` | `map_unwrap_or` |
| tot | `map_unwrap_or` (1), `useless_concat` (1) | finds `useless_concat` | `map_unwrap_or` |
| rust-build | `map_unwrap_or` (2), `unused_async` (1) | finds `unused_async` | `map_unwrap_or` |
| mek | `map_unwrap_or` (2) | finds 1 | `map_unwrap_or` |
| ci-setup, reseetz | `map_unwrap_or` (1 each) | finds neither | `map_unwrap_or` |

- `map_unwrap_or` was found in 1 of its 8 runs. Six of the seven misses are one line, copied from repository to repository:
  `lock(&self.inner).rows.get(&id).map(..).unwrap_or_default()`. nagz didn't look at `unwrap_or_default`, nor through the lock.
  Now it does both: run on 2026-12-24 on one commit of each of the five repositories whose history on main has the line (the parents of
  2da752bc in mek, f47942cc in reseetz, 1ef8d6e7 in rust-build, d1da422 in erk and 7da43a2 in tot, `nagz . --preview
  clippy::map_unwrap_or`), it finds the line in all five, and the version before found it in none. In ci-setup the receiver is a local
  that a `match` gave its value, with an `Err(..)` in one arm: a fixture has that shape, as the commit that failed isn't on its
  main. The failed runs themselves weren't read again, so the table above still has what 43eecec found.
- That nagz checked every lint by default. Since 0.2.0 a repository needs `preview` in its `Cargo.toml`, with `["all"]` or the
  lints it wants ("Proven and preview"). Without it three lints are checked, and a repository that denies others by name gets exit 4 (seen on tot).
- "Nothing found" is only as good as the logs: a lint that a hook caught before the push, or a run that passed when tried again,
  isn't in them. The logs after 2026-12-23 haven't been read.

**Where nagz runs today.** Read on 2027-01-01 (UTC) from the files and the history of each repository's main. A finding fails nagz's own build and mek's
`nagz()` job; the calls of nagz and spectra are `advisory`, and elsewhere clippy still decides. Each `ci.yml` below has an advisory step for pull requests, `nagz . -D warnings --base HEAD^1` with a pinned release, which warns and never fails the job:

| repository | the pull request that added it | release | table in `Cargo.toml` |
|---|---|---|---|
| brrrlift | #89 | 0.1.0 | none |
| ci-setup | #131 | 0.1.0 | none |
| ci-verdict | #153 | 0.1.0 | none |
| erk | #200 | 0.1.0 | none |
| kae-spectra-host | #32 | 0.1.0 | none |
| kae-spectra-proc | #31 | 0.1.0 | none |
| kae-spectra-sys | #18 | 0.1.0 | none |
| lock-rules | #102 | 0.1.0 | none |
| mek | #513, `nagz()` in its `mek/pull-request.js`; #595, its pre-push hook; no step in `ci.yml` | 06c7d635; 0.1.0 | none |
| nagz | #127, its own build, and a finding fails the job; #217, `nagz()`, advisory | its own; mek's | yes |
| one-unit | #137 | 0.1.0 | none |
| perf-report | #33 | 0.1.0 | none |
| pgmem | #668 | 0.1.0 | none |
| pgmig | #317 | 0.1.0 | none |
| release-plan | #159 | 0.1.0 | none |
| repo-rules | #120 | 0.1.0 | none |
| repo-upkeep | #52 | 0.1.0 | none |
| reseetz | #169 | 0.1.0 | none |
| rok | **runs no nagz** | | none |
| rune-a11y-lint | #45 | 0.1.0 | none |
| rune-goldens | #36 | 0.1.0 | none |
| rune-i18n-lint | #49 | 0.1.0 | none |
| rune-render-lint | #44 | 0.1.0 | none |
| rune-web-build | #37 | 0.1.0 | none |
| rust-build | #401 | 0.2.0 | yes |
| spectra | #1457; #1458, `nagz()`, advisory | 0.1.0; mek's | none |
| tlala | #138 | 0.2.0 | yes |
| tot | #236 | 0.1.0 | none |

- 0.1.0 has no preview and doesn't read the table; 0.2.0 does both. So the pull request that moves a repository to 0.2.0 or later has to add its table.
- **What the table needs.** On 2027-01-01 (UTC), on a Linux x86_64 VM with 4 cores, nagz at 20496bf ran as `nagz . -D warnings` on the main of each
  repository above, with the table below added to its root's `Cargo.toml` (rust-build, tlala and nagz have theirs). All exit 0 with no finding, mek and
  spectra after `cargo fetch --locked`. So do the nested workspaces `desktop/` of spectra and rust-build and
  `fuzz/` of tot and reseetz, with `--preview all`. A nested workspace needs a table of its own: the steps of spectra (`desktop/`), tot and reseetz (`fuzz/`) run nagz
  there too, and none of the three has one. Beside `preview = ["all"]`:

  | repositories | in the table |
  |---|---|
  | mek, pgmem, pgmig, spectra, erk, tot, reseetz | `off = ["clippy::await_holding_lock"]`, which they deny and only `--types` checks |
  | rust-build | the same and `clippy::multiple_unsafe_ops_per_block` |
  | rok | `skip = ["bench"]` |
  | brrrlift | `skip = ["patches/checks"]` |
  | rune-a11y-lint | `skip = ["tests/fixtures", "scripts/scoreboard"]` |
  | rune-i18n-lint, rune-render-lint | `skip = ["tests/fixtures"]` |
  | the others | nothing |

  Since the same run on 2026-12-25, three needed more in `skip`: nagz has more lints, and they have files that no crate loads, such as fixtures that are wrong on purpose.
  That is one run on a clean main: it shows no false finding there, not that a failure would be found. pgmem and pgmig pass
  `cognitive_complexity` as a flag, which a run without options doesn't have (#105). What `off` names stays with the clippy step.
- **mek and spectra exit 4 where cargo's sources aren't there**, as in mek's `nagz()`, which gives nagz the files in memory and no cargo directory. Both
  disallow methods of std's, and nagz can't tell whether `tokio::time::sleep` is `std::thread::sleep` handed on (the last but one of what exits 4, in "Use"): 16 files in mek and
  2 in spectra, in the same runs with an empty `CARGO_HOME`. The other repositories exit 0 there too. With `clippy::disallowed_methods` in `off` both exit 0,
  and the lint stays with clippy. Until then the exit 4 would fail mek's own `nagz()` job once its pin moves; spectra's is advisory.
- **mek's `nagz()` is still 06c7d635** (its main at a131eec), which has none of the above. At 20496bf, in a copy of mek, `cargo check -p mek-github` passes with no
  change to its source. Of the 36 tests that `cargo test -p mek-github --lib nagz` runs, 14 fail, 13 of them because they expect lints that are in preview now: with
  `nagz::Config::with_every_preview()` for `Config::default()` in `crates/mek-github/src/nagz.rs` they pass. The last one compares the commit in `Cargo.lock`, which a copy
  with a path has not. So mek has to choose: turn every lint on for all, or leave it to each repository's table.
- nagz's own `nagz()` stays `advisory` until mek's pin moves: 06c7d635 gives `needless_range_loop` once on nagz's main at ad1f85a, in
  `spike/hir/patched/`, and nagz at ad1f85a gives nothing there (`nagz . -D warnings` with each, 2026-12-25, on a Linux x86_64 VM with 4 cores).
  mek also counts one file as not checked, for an `include!` of a computed path: `tests/doc-links-workspace/links/src/lib.rs` (its check on #217).

### A change against its base

`--base` lints, on both sides, only the files the change can reach: the files it changed, every file under a changed
`Cargo.toml` or `clippy.toml` or in the package of a changed crate root, and every file in and below the directory of
a changed file whose `mod`s or inner attributes changed (the whole package when its `mod`s have a `#[path]`), with the files
that those load, however many `#[path]`s away, and in a changed file's package the files that are no
target though they are in one of the usual places. It lints two more kinds of files of those packages: one that another module of a
build script's, or none, is guessed to load now, and one in which a name such as `dbg!` may be another macro now, because the file that
has this macro became a crate's or is none's any more. When what a macro writes changes, the packages that depend on its own by a path are
read too, as it may use a function or build a variant of theirs, and a file whose finding that decides is linted. A symbolic link's file changes with the one it leads to. A base file git
can't give is an error (exit 3), and a module or a `clippy.toml` in the root that git ignores isn't seen. A `clippy.toml` above the
root, or where `CLIPPY_CONF_DIR` says, reaches every file when it differs from the base's; one outside the repository, which has no
base, is read from the disk for both sides, and so is one that is a symbolic link outside of the root. The base side is read from git's object store, the head side is the working tree with untracked files. Findings are counted by lint, file and item path
(`impl Foo::bar`), not by line, so a finding that an edit above it moved isn't new; a finding is printed when its
count under that key rose. A renamed file is a deleted one and a new one. `lint_change` does the same on any two
`Files`, such as `Memory` for a caller holding the change's texts. A property test (`tests/change.rs`) checks that it
equals a full run on the head minus a full run on the base, over random workspaces and edits, four edits in a row on
each; `NAGZ_PROPS=weekly` runs 25 times the cases at a random seed, weekly in `scoreboard.yml` ("Property tests"). It doesn't when a crate of
another package, which the change doesn't reach, loads a changed file by a `#[path]` or an `include!`: `--base` reads every package
to look for such a crate only when no crate that it sees has the file, so that the file is left out or linted by a guess, and the file,
its levels or that guess isn't the same on both sides; or when a file in one of the usual places that is no target has a macro that
a call in a file that is linted may be of, or a `#[macro_use]` that may hand one on. Nor does it when a change makes a crate load, by an `include!` or a macro, or name in an attribute, a file of another
package that didn't change and that no crate loaded before.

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

It goes with `-D warnings`, not with `--base`, `--cache`, `--preview`, `--force-warn` or `--skip`, which are a bad argument here (exit 2): none of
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
  - a link that rustdoc 1.101.0 crashes on: in the docs of an `extern` block, which it gives to each item in the block, when
    private items aren't documented and no other docs in the module have the link, or in the `#[deprecated]` note of a glob
    `pub use` of another crate's module (rustdoc gets through it when that crate is in the workspace; nagz says this too);
  - in an impl inside a body, a link that names something else there than in the module around it, or docs with a link when
    the impl is in a module there or rust-analyzer doesn't know it (in an array length);
  - a workspace crate with a `#[cfg]` on `debug_assertions` that others depend on, when more than that crate is checked
    and the `dev` profile or `RUSTFLAGS` turn that off: rustdoc has it on for the crate's own docs, whatever the profile
    says, and off in what links to it.

`tests/doclinks.rs` compares it with rustdoc in both passes on the shapes of links and docs in `tests/doc-links-workspace`:
the 422 findings of the public pass and the 456 with private items are the same (2027-01-02, rustdoc 1.101.0). Among them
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
- follow the rules of each rustdoc version: they are 1.101.0's.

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

### Types

`--types` answers `clippy::unwrap_used`, `clippy::expect_used`, `clippy::disallowed_macros`, `clippy::disallowed_methods`, `clippy::disallowed_types`, `clippy::modulo_one`,
`clippy::chars_next_cmp`, `clippy::chars_last_cmp`, `clippy::manual_map`, `clippy::unneeded_struct_pattern`, `clippy::erasing_op`,
`clippy::identity_op`, `clippy::iterator_step_by_zero`, `clippy::reversed_empty_ranges`, `clippy::out_of_bounds_indexing`,
`clippy::absurd_extreme_comparisons`, `clippy::bad_bit_mask`, `clippy::ineffective_bit_mask`, `clippy::manual_range_contains`,
`clippy::impossible_comparisons`, `clippy::redundant_comparisons`, `clippy::iter_nth_zero`, `clippy::iter_skip_zero`,
`clippy::min_max`, `clippy::zero_divided_by_zero`, `clippy::repeat_once`, `clippy::is_digit_ascii_radix`, `clippy::suspicious_splitn`,
`clippy::map_unwrap_or`, `clippy::await_holding_lock` and `clippy::await_holding_refcell_ref` with the types of the workspace, in a build with
the `types` feature (`cargo build --release --features types`; the default build says so and exits with 2). It needs rustc's standard
library source: `rustup component add rust-src`.

```bash
nagz [root] --types        # with every other option but --base, --skip and --doc-links; `skip` in nagz's table counts
nagz [root] --types --max-memory 6144   # stops with exit code 4 when nagz has more MiB than this
```

For fourteen more it adds what macros make to what the syntax gives: `clippy::approx_constant`, `clippy::cmp_null`,
`clippy::default_instead_of_iter_empty`, `clippy::explicit_write`, `clippy::manual_c_str_literals`,
`clippy::needless_parens_on_range_literals`, `clippy::print_literal`, `clippy::print_with_newline`, `clippy::println_empty_string`,
`clippy::useless_concat`, `clippy::write_literal`, `clippy::write_with_newline`, `clippy::writeln_empty_string` and `clippy::zero_ptr`.

- **It turns no lint on.** All 45 lints are in preview, and the levels, `clippy.toml` and `#[allow]`s are those of a run without
  the flag. With none of them on, it says so and loads nothing.
- **Twenty-two have an answer here alone:** `manual_map` asks for the types of both sides and for what a closure would capture,
  `unneeded_struct_pattern` for what a path names in any crate, and `erasing_op`, `identity_op`, `iterator_step_by_zero`, `iter_skip_zero`, `iter_nth_zero`,
  `repeat_once`, `is_digit_ascii_radix`, `suspicious_splitn` and `reversed_empty_ranges` for the value of a constant and the types beside it (`src/types/constants.rs`), `out_of_bounds_indexing`
  for an array's length too (`src/types/bounds.rs`), `absurd_extreme_comparisons`, `bad_bit_mask`, `ineffective_bit_mask`, `manual_range_contains`,
  `impossible_comparisons` and `redundant_comparisons` for the value that something is compared with (`src/types/comparisons.rs`), `min_max` and `zero_divided_by_zero` for that of two operands (`src/types/results.rs`), and `await_holding_lock` and `await_holding_refcell_ref` for what a future keeps while it waits (`src/types/awaits/`). A run without `--types`
  checks none of them. When one is on, it says so in a `note:`, and when a manifest or the command line has it by its name at deny, the exit code is 4.
- **What changes:** without types nagz goes by the syntax. It reports another type's `unwrap` as if it were std's, and it misses
  an `expect` whose argument it can't see to be a message, such as `x.expect(msg::MSG)`, and a call by path through another
  file's alias, such as `msg::Opt::unwrap(x)`. With `--types` the type of the receiver decides, by clippy's rules. So it does for
  `s.chars().next() == Some('a')`, which nagz reports only of a string literal without types, and the value of a divisor decides
  for `x % ONE` or `x % (2 - 1)`, which it misses: `src/types/consts.rs` folds what clippy folds, and rust-analyzer has the value
  of a named constant. These three see the arguments of any macro too.
- **Which values count:** `identity_op` and `erasing_op` take a value from the expression alone, as clippy does: `x + (1 - 1)` and
  `x & u8::MAX` are findings, `x + ZERO` and `x + zero!()` aren't. The others take that of a named constant too.
- **`out_of_bounds_indexing`:** the array's length has to be known, so nothing is said of a `[u8; N]` whose `N` is a parameter. As in clippy, an end
  of a range is reported where it is, in a macro's definition too, `a[const { 9 }]` is left to rustc, `$a[9]` with an `$a:ident` has no finding,
  and `suppress-restriction-lint-in-const` keeps it out of constants and `const fn`s.
- **`manual_range_contains`:** both bounds need a value, of any type that clippy orders: numbers, `char`s and strings that are written out, a named `&str`,
  and tuples and arrays of these. As in clippy, a named `char` has none, `x < 0.0 || x > 1.0` is left alone for its NaN, and so is what is in a constant or
  a `const fn`. `absurd_extreme_comparisons` looks at nothing that a macro's definition writes, and the two on masks at nothing that another crate's does.
- **`impossible_comparisons` and `redundant_comparisons`:** both sides of the `&&` have to compare the same thing for clippy (`src/types/same.rs`), so `v[i + 1] < 1 && v[1 + i] < 2`
  is a finding, and a call such as `v.len()` is none. Where only a value makes two array types in casts the same (`[u8; 2]` and `[u8; 1 + 1]`), or both have a block, a `match`
  or a `?` in an index, there is no answer, which is an error.
- **`iter_skip_zero` and `iter_nth_zero`:** the 0 has to be written there: a named constant's is no finding. As in clippy, `skip(0 /* none */)` is left alone, and so is `nth(0)`
  in a method, on `bytes()` or `cloned()`, and on the `iter()` of a slice, a `Vec` or a `VecDeque`, for which clippy has other lints.
- **`min_max` and `zero_divided_by_zero`:** the bounds and the zeros have to be written there: `min(1, max(LARGE, x))` is no finding, and neither is `0.0 / -0.0`. As in
  clippy, one of the two operands of each `min` and `max` has a value and the other hasn't, so of `min(1, max(3, LARGE))` the `LARGE` is what varies, and that is a finding.
- **`repeat_once`, `is_digit_ascii_radix` and `suspicious_splitn`:** the first two want the number written there too, and the third takes a named constant's.
  As in clippy, `repeat(1)` of a `Vec` is left alone, `is_digit` needs an `msrv` of 1.24, and `splitn` of a `""` or a `[]` that is written there is meant so.
- **`map_unwrap_or`** goes by the type of what `map` is called on, wherever that comes from: without types nagz finds one only where the
  file says that it is an `Option` or a `Result`. Clippy's other rules are there too: nothing where `map_or` would move or borrow a variable
  twice (by what each use does to it, and how a closure captures it), nor where a macro has written a part of it (`src/types/map_unwrap_or.rs`).
  A finding has clippy's suggestion where one without `--types` would.
- **`disallowed_methods`:** each path of a `clippy.toml` is looked up as clippy does it (`src/types/disallowed.rs`), and compared with the
  function that a call or a path names. So a call on a field, a return value or a closure's argument counts (`self.start.elapsed()`), and so
  does one by an alias, by any crate's `pub use`, or of a method that a trait has; and a path may be one of the crate itself. A package without a list
  has none, and with no list at all nothing is loaded for it. What a macro writes is reported as below, and what a proc macro does at its call,
  which a `macro_rules!` may have.
  As in clippy, a path is looked up in the crates that a build has: a `no_std` library has no `std::`, unless a dependency brings it, and a dev-dependency does so only
  for the package's own tests, examples and benches. One that the source never names counts here, and for clippy it doesn't.
- **`disallowed_types`:** a type, a bound, a `use` of one item and the type in `Vec::new` count by the item that they name, so by an alias
  of a `use` in any file or crate too; a `type` is an item of its own. As in clippy, nothing is said of a `use` in a `{ .. }`, of the trait of an `impl`, of an
  `Enum::Variant`, of `T::Item` (`<T as Iterator>::Item` counts) or of `Self`, and an attribute on a parameter has no say. It infers no types.
- **`disallowed_macros`:** a call, a `derive` or an attribute counts by the macro that it names, of any crate, by an alias or a `pub use` too. Clippy looks at
  what the calls leave, so one that leaves nothing of what its macro wrote has no finding: `same!(1)` of a macro that gives its arguments back, an empty
  `thread_local! {}`, a `line!()`, or a `concat!` in an `env!`. One that another macro's definition has is reported there. The levels are those of the call, but for a
  macro that writes an attribute, such as `matches!`, `thread_local!` and all of std's derives: clippy has the crate's own for those, so only an
  `#![allow]` at the crate's root silences one, or clippy.toml. Syntax alone knows only std's macros, and goes by an `#[allow]` around the call.
- **What a future keeps:** clippy asks rustc, and rust-analyzer lowers no `.await`. So nagz follows the guards in an `async` body by
  rustc's rules: how long each temporary lives, in the edition of the code that has it, and what moves or borrows a guard. A guard that was
  borrowed and then given to `drop` is a finding, as for clippy: rustc keeps its place. The levels are those of the `async` body, so an
  `#[allow]` on the `let` changes nothing. A value without a type that is kept is an error.
- **What macros make:** clippy looks at the code after expansion, so it reports the `3.14159` in the body of a `macro_rules!` that is
  called, and the one in the arguments of a macro that isn't std's. So do `modulo_one`, `reversed_empty_ranges`, `out_of_bounds_indexing`, `manual_range_contains`,
  `impossible_comparisons`, `redundant_comparisons`, `min_max`, `zero_divided_by_zero`, `bad_bit_mask`, `ineffective_bit_mask` and the fourteen lints above with `--types`: where the definition has the code, in another crate too (`zero_ptr` only in the same crate, as clippy; by its whole path when it is
  outside of the directory), and at the levels of the call. Of `$x % 1` the definition has the `%`, so it is reported there, at its `$x`: `src/types/spans.rs` ports rustc's
  rules for that. A definition that no build calls has no finding, for clippy either. `manual_c_str_literals` and the six on `print!` and
  `write!` have only what is all from the arguments, as in clippy: a `print!("a\n")` in a definition has none, nor has one that the
  definition puts right in an expression of its own, such as `drop($e)`.
- **What proc macros write:** a proc macro says where each token is that it writes, and clippy goes by that. What it puts at its call with names of its own
  (`Span::call_site()`, all of a plain `quote!`) is code of a macro, and only the lints that look at a definition report it, at the call. What it puts at a token
  that it was given (`quote_spanned!`), or at the call with the names there, is code of the file for clippy: the `expect` that a macro writes at a test's last statement is
  a finding there, and so is what a derive writes at a field. nagz has these for the 45 lints, at the levels of the call or the item and not of what is at the place. `bad_bit_mask`, `iter_skip_zero`
  and others compare the text there with the code, as clippy does. Nothing in a file says what a proc macro writes, so each body that names one is read, and
  each that calls a macro when a `macro_rules!` names one. What is put at an argument that came by a `macro_rules!`'s `$e:expr` or the like is an error:
  rustc may have that in the definition, and rust-analyzer doesn't tell.
- **What it does:** it runs `cargo metadata`, builds the build scripts and proc macros with `cargo check` in the workspace's
  `target`, and runs them. Without flags of cargo's, rust-analyzer then reads the workspace with its default features, for this machine's target, with
  `cfg(test)`. A crate whose text may tell the build without it apart, by a `not(test)` say, is read a second time without it, and so
  are those that depend on it (`src/types/builds.rs`). It infers the types of a body only when a call of one of the names is in it, a comparison, a divisor or another
  constant that needs them, or a `match` or `if let` with the shape of a `map`.
- **With cargo's flags or `--config-set`**, each configuration is asked for its types: rust-analyzer gets the target, and for each crate of the workspace
  the features, the profile's `debug_assertions` and the builds that the run has ("One configuration, or several"); a crate that the run doesn't
  compile isn't read. Another target needs no `std` of its own, only the source. Build scripts and proc macros are built for the whole workspace, also where `-p` names
  one package. What nagz can't tell of a build stays an error: a finding under a name that a build script sets is one, though
  rust-analyzer ran the script. A package outside of the workspace has the features that all members together ask of it. Each
  configuration and target is loaded for itself, and read in two ways where `debug_assertions`, `panic` or a feature isn't known: a finding that is
  there in one of them alone, as where a `cfg` in another crate decides a type, is an error (exit code 4) and not a finding.
- **What a build script writes** to `OUT_DIR` is linted for these 45 lints, as clippy does: a file that an `include!` loads, by a macro such as
  `tonic::include_proto!` too, and one that a `mod` in such a file does. It has the levels, the `cfg`s and the `clippy.toml` of the place that loads
  it. A finding there is by its path from the directory (`target/debug/build/<package>/<hash>/out/made.rs`), or by its whole path when cargo's `target` is
  elsewhere, and has no suggestion: the next build writes the file again. A lint that only an attribute in such a file turns on isn't checked.
- **What has no answer is an error** (exit code 4, with the file and line): a receiver, an operand or an `Option` without a type, a divisor or a bound whose
  constant rust-analyzer can't compute, a macro that can't be expanded and has one of the names in its arguments, a place in a macro's
  definition that nagz can't tell. That goes for calls that nagz misses without types too. A workspace that
  can't be loaded, or a file that nests too deep, gives that error and no findings.
- **Not seen**, with nothing said and whatever `check-cfg-off` says: code behind a feature that is off or for another target than those of the run, as with `cargo clippy
  --all-targets`. And these that clippy reports: a call of a disallowed method that one of std's own macros writes (`std::io::_print` of a `println!`)
  or that a `derive` of std's does (`Clone::clone` of a `#[derive(Clone)]`), and so a disallowed type that one of these writes (the `Vec` of a `vec![]`; `fmt::Formatter`,
  `fmt::Result`, `bool` or `Option`) and the `Future` that an `async fn` gives; a disallowed macro that one of std's calls (the `cfg!` of a `debug_assert!`, which
  clippy reports in std's source), and `#[test]` itself, listed as `core::prelude::v1::test`; an `explicit_write` whose result a block names
  (`{ let r = writeln!(stderr(), "a"); r }.unwrap()`), which nagz misses without the flag too; and an `include!` in a function that a macro
  of a crate outside of the workspace writes, when nothing else in that function is looked at.

- **On another line than clippy's:** what an attribute macro puts at a statement after an `if a { .. }`, a `for` or a `match` without a `;`. rust-analyzer gives the macro one there, so
  for `#[tokio::test]`, which splits a body at each `;`, the last statement starts later than for rustc.

`tests/types.rs` compares it with clippy, on the fixtures of the twenty-two lints that need types too: in the scoreboard, whose runs are
without `--types`, clippy alone has what they mark. The runs below are of `unwrap_used` and `expect_used` alone. On an
M-series Mac with other work on it, 2 threads or jobs for each, 2026-12-23, with
`-W clippy::unwrap_used -W clippy::expect_used`, every finding was one of `cargo clippy --all-targets`'s and the other way
around, by place, level and message:

| | findings | `nagz --types` | peak memory | clippy, dependencies built | clippy, nothing built |
| --- | ---: | ---: | ---: | ---: | ---: |
| tinkworks/mek at 619a442, nothing built | 4,110 | 24.8 s | 2.9 GB | | 57.4 s |
| the same, build scripts and proc macros built | 4,110 | 16.6 s | 2.9 GB | 5.7 s | |
| nagz itself, build scripts and proc macros built | 224 | 6.9 s | 1.1 GB | 1.7 s | |

With cargo's flags too, compared by file, line and lint on `cargo clippy` with the same flags and `--force-warn` for ten of the lints (`unwrap_used`,
`expect_used`, `manual_map`, `unneeded_struct_pattern`, `chars_next_cmp`, `modulo_one`, `identity_op`, `erasing_op`, `iterator_step_by_zero`,
`reversed_empty_ranges`), on 2026-12-25 on a cloud VM with 4 cores, x86_64 Linux:

| | flags | both | nagz only | clippy only |
| --- | --- | ---: | ---: | ---: |
| tinkworks/tot at 65b1dc8 | `--locked --all-targets --profile ci` | 376 | 0 | 0 |
| tinkworks/waaagh at 22c8596 | `--locked --all-targets --all-features --profile ci` | 457 | 0 | 14 |
| the same | `--workspace --exclude waaagh --lib --release` | 5 | 0 | 0 |
| the same | `-p waaagh-db --features postgres` | 2 | 0 | 0 |

**In CI**, on a machine that starts cold, against `cargo clippy --all-targets --workspace` for `unwrap_used`, `expect_used` and `disallowed_methods`: one run
each on 2026-12-26 on a cloud VM with 4 cores (Intel Xeon @ 2.30GHz, 15 GB, x86_64 Linux), nagz with 4 threads, by
`scripts/cold.py <release nagz> <simee at its pin> <waaagh at 190af4e> <clap_builder 4.6.10>`. "Dependencies built" is a target directory without the
workspace's own crates, as a CI cache has it. The memory is that of all processes of the tool together.

| | built before | `nagz --types` | peak memory | `cargo clippy` | peak memory |
| --- | --- | ---: | ---: | ---: | ---: |
| simee, 170 crates | nothing | 54.5 s | 5.9 GB | 71.2 s | 4.6 GB |
| the same | dependencies | 42.9 s | 5.9 GB | 60.1 s | 4.0 GB |
| tinkworks/waaagh | nothing | 25.1 s | 1.9 GB | 23.3 s | 1.7 GB |
| the same | dependencies | 18.8 s | 1.9 GB | 2.2 s | 1.5 GB |
| clap_builder | nothing | 5.7 s | 0.7 GB | 3.4 s | 1.1 GB |
| the same | dependencies | 3.4 s | 0.7 GB | 1.0 s | 0.7 GB |

Findings, by file, line, column and message: 27,536 on simee and 72 on clap_builder, the same for both tools; on waaagh both have 464 and clippy 11 more, all the
`expect` that `#[tokio::test]` writes, which nagz has since (below). Only waaagh has a `disallowed-methods` list: 29 of the 464 are of it.

- **`--max-memory MIB`** ends a run when nagz itself has more than that, with exit code 4 and no findings, where a full machine would
  kill some process. It is looked at once the workspace is loaded, and then before every 8 bodies of a thread, at most every 50 ms, so a
  run can go over by what the loading or up to 8 bodies on each thread take: with 4096, simee
  stopped at 4,100 MiB after 33.6 s. Cargo, the build scripts and the proc macro server aren't counted. The line `types:` on stderr has the peak
  as `peak_mib` on Linux, to choose a limit by.
- **Threads** are as many as the runner gives the process (`--threads N` for fewer). Fewer don't save memory: with one, simee took 81.5 s and 6.0 GB.
- **A build for a release** (`--target x86_64-unknown-linux-musl --features types`) gives the same findings, and with mimalloc in place of
  musl's allocator is as fast as one for glibc ("Speed" has the table).
- **On nagz itself** CI's job `types` runs `nagz . --types -D warnings`, with the binary that its tests ran, and fails on a finding or on what has no answer.
- It needs none of the spike's patched crates: a run reads each database once and edits nothing after it asked, and the hole in
  rust-analyzer's solver cache needs an edit.

`map_unwrap_or` alone, compared the same way on 2026-12-26 on such a VM, by file, line, column and message, with `--lib` for the crates of crates.io:

| | clippy | `nagz --types` | nagz only | nagz without `--types` |
| --- | ---: | ---: | ---: | ---: |
| tinkworks/tot at 65b1dc8, `--locked --all-targets --profile ci` | 2 | 2 | 0 | 0 |
| cc 1.15.0, ci-verdict 0.4.3, clap_builder 4.6.10, jiff 1.1.1, opentelemetry_sdk 0.33.1, pgmem-exec 0.2.1, pgmem-types 0.2.1, tracing-subscriber 0.3.24 | 93 | 93 | 0 | 28 |

Each suggestion that nagz gave for one of the 95 is clippy's; those in a macro's arguments and some others have none (above).

All 14 of the first table are the `expect` that `#[tokio::test]` writes, which nagz has since. On tinkworks/waaagh at a127110, on 2026-12-31 on such a VM, with 42 of the
45 lints (all but the three with a list) forced on by `--force-warn` for `cargo clippy --workspace --all-targets` and `nagz --types`, both have 544 findings: 541 are the same, and 3 of these `expect`s are on another line. To compare again: `cargo test --features types --test props types::`, on
random workspaces.

Without the flag nagz has 3,777 of the 4,010 places that clippy reports on mek, and 312 that it doesn't. `--types` beats
clippy only where nothing is built, and it isn't the check for every edit: each run reads the whole workspace again.

`disallowed_types` with 35 common types listed (`String`, `Option`, `bool`, `fmt::Formatter`, ..), on a cloud VM with 4 cores (x86_64 Linux), 2026-12-25, against
`cargo clippy --all-targets --workspace -- -W clippy::disallowed_types`: on nagz at 4a422a3 it has 13,081 of clippy's 13,562 findings, and on tinkworks/waaagh at d0ff878
3,600 of 4,048, with none that clippy doesn't have. The others are the kinds under "Not seen".

`disallowed_macros` with 44 common macros listed (`println!`, `format!`, `matches!`, `Clone`, `serde::Serialize`, `tokio::test`, ..), on the same kind of VM,
2026-12-26, against `cargo clippy --all-targets --workspace -- -W clippy::disallowed_macros`, by file, line, column and message:

| | clippy | of these in std's source | `nagz --types` | nagz only | clippy only, not in std's |
| --- | ---: | ---: | ---: | ---: | ---: |
| nagz at 54e24b9 | 8,198 | 7 | 8,191 | 0 | 0 |
| tinkworks/waaagh at 6e3e202 | 2,417 | 9 | 2,408 | 0 | 0 |

### What a file's macros write

clippy looks at the code after expansion. Of a macro of the same crate it reports most lints where the definition has the code, once
for all calls; others only in what the call gives, and nothing in what a definition writes. nagz does the same for the calls of a
file's own `macro_rules!` (`src/expansion.rs`) and of those of the crate's other files (below), for the lints that `Lint::within` in `src/lints.rs` names:

- **`Written`** and `OneOf` (142 lints, `allow_attributes`, `integer_division`, `question_mark_used` and `unsafe_code` among them): in the definition and in what the call gives. With `OneOf`, such as `needless_lifetimes` and
  `suboptimal_flops`, nothing that the two write together: clippy has nothing for `<$t>::min_value()`, or nagz can't tell. For `mixed_read_write_in_expression` that is the statement with the read and the write: a definition's `x` isn't the call's. For `enum_variant_names` and `struct_field_names` it is the whole type, and for `path_statements` the whole statement.
- **`OfFunction`** (`collection_is_never_read`, `exit`, `float_cmp_const` and `tuple_array_conversions`): the same, where the call writes the function around it too: what comes after the call may read what it makes, and `main` may call `exit`.
- **`InBlock`** (`items_after_statements`): the same, where the item and the block around it are both the definition's or both the call's. clippy stops at the first item of a block that isn't.
- **`Given`** (126 lints, `collapsible_if`, `infinite_loop`, `unreadable_literal` and `unwrap_used` among them): only in what the call gives and the macro keeps in one piece. Of the type of a field, where the call gives the whole field.
- **`AtBothEnds`** (`too_long_first_doc_paragraph`): the same as `Written`, where the definition wrote both ends of the item or the call did. clippy takes a definition's `$vis struct A;` for a proc macro's.
- **`InFunction`** (`needless_return`) and `GivenWhole` (`too_many_arguments`, `unused_async_trait_impl` with its `impl`, and `as_pointer_underscore` with its cast): the same, where the call gives the function (or the closure or `async` block) too. What comes after a call isn't in what it writes,
  so a `return` at the end of that may be needed.
- **`InGivenFunction`** (13 lints, the three `shadow_*`, `only_used_in_recursion`, `needless_range_loop`, `assertions_on_result_states`, `missing_asserts_for_indexing` and `unused_unit` among them): the same, on an `fn` or in one that the call gives. A closure isn't enough: the names around it
  aren't in what the call writes.
- **`Kept`** (18 lints, most on the calls of std's macros, `missing_assert_message`, `print_stdout` and `panic` among them): the same, where the definition doesn't put it right in an
  expression or a block of its own, such as `drop($e)`.
- **`Defined`** (14 lints on docs, `doc_markdown`, `doc_lazy_continuation` and `empty_docs` among them): only in what the definition writes, where all the docs of the item are the definition's comments. With a `///` of the call's or a
  `#[doc = ..]` among them nothing is said: clippy puts a finding in docs that came through a macro in another place. In what a macro writes for another one's call nothing is said either.
- The others say nothing there: they ask what a name means, which type something has, or what is written between the tokens (a
  comment, a space), and an expansion doesn't have those; or they have findings there that clippy doesn't. `modulo_one` is wrong where a `$x` is one side of the `%` with an operator before it (`-$x % 1`), and where a `$x:ident` begins it,
  so what macros write of it is `--types`' alone.

Some of `Given` are reported by clippy in a definition too, `as_conversions` and `float_arithmetic` among them. nagz misses those: with `Written` they would have findings that clippy doesn't.

`missing_inline_in_public_items`, `exhaustive_enums` and `exhaustive_structs` ask what the crate exports, so they aren't in `Lint::within`: the outline that is made for
them (`src/outline.rs`, `Reader::written`) has what a call of one of the file's own macros writes in the place of the call, in an `impl` or a trait too, and they report it as `Written` does.
Ten more wait for the crate too and are in `Lint::within`: `enum_variant_names`, `inherent_to_string`, `inherent_to_string_shadow_display`, `manual_non_exhaustive`, `missing_errors_doc`, `missing_safety_doc`, `module_inception`, `too_long_first_doc_paragraph`, `unnecessary_safety_doc` and `upper_case_acronyms`
(`OF_CALLS` in `src/exported_items.rs`). Such an outline is made for them only of the files that define a macro and have a word that one of these lints is about, and the crate is asked again only where a macro
wrote something that may be a finding. So what a crate may export is looked at when a macro of the same file writes it, and not when one of another file or a library does.
`useless_attribute` has clippy's odd place for an attribute that a definition has: clippy looks for its line at the call, so the finding is where the attribute ends, and is there only when another `#[` is between that and
the line of the call. Of a definition in another file there is none.
`unused_async` is silent on a function that a call gives when something beside the call names it as a value, or when a module of a file of its own, or a macro that may load one, is beside the call.
It is in `OF_CALLS` too, for the crate to take the finding back when a macro of another file that the file calls may name the function: one in the place of an item, of a macro of the same file.

The rule of each lint is what clippy did (`scripts/in_macros.py`, 2026-12-31, 4 vCPU on Linux, clippy 1.100.1): 254 of the fixtures, each with all its
code in a macro's definition, in the arguments of one that takes `$($t:tt)*` and in those of one that takes `$($i:item)*`, with the macro in the file of its call, in another one and in a library. nagz gives no finding there that clippy doesn't, by
line and column; the script says so of a lint before it is named in `Lint::within`.
That has each side write whole items. 97 of the lints were compared on code that the two write together as well (2026-12-31): the fixtures with parts of their items, picked at random,
given by a call as `$e:expr`, `$t:ty`, `$x:tt` and the like, 3,127 crates that compile. nagz has 109,591 of clippy's findings there, where it had 81,489, and as many that clippy doesn't have as before (178). `modulo_one` was among the 97, and is out since: the tests of `--types` have cases that those crates don't.
`scripts/in_macros.py --parts SEED` makes such crates since, by a seed: one macro that is given parts of a fixture, the same in a library, and one call for each part, which leaves the rest of the file, its
names and its locals outside. 29 more lints were added by it (2026-12-31, 4 vCPU on Linux, clippy 1.100.1). With seed 31, which no rule was chosen on,
nagz has 25,047 of clippy's findings in 724 crates where it had 24,093, and the same 76 that clippy doesn't have.
18 more came by the same two (2026-12-31, the same VM and clippy): in the fixtures with all their code in a macro, 2,484 crates, nagz has 102,549 of clippy's findings where it had 94,917, and none that clippy doesn't have. The rules were chosen on seed 41. With seed 57
it has 25,197 in 740 crates where it had 24,900, and the same 105 that clippy doesn't have. That seed found one false `string_add`, which was fixed, so it isn't fully held out for that lint. The `shadow_*` lints are among them, in functions that a call gives whole: elsewhere they need rustc's hygiene, by which a name of the call's isn't the definition's.
26 more came by the same two (2026-12-31, 4 vCPU on Linux, clippy 1.100.1): in the fixtures with all their code in a macro, 2,511 crates, nagz has 105,854 of clippy's findings where it had 103,578, and none that clippy doesn't have. The rules were chosen on
seed 101. With seed 977 it has 25,824 in 730 crates where it had 25,510, and 62 that clippy doesn't have where it had 66. An expansion has no comments, so for `undocumented_unsafe_blocks` a `SAFETY:` comment is looked for where the `unsafe` is written, in
the definition or the call (`may_be_explained` in `src/syntax/blocks/unsafe_comments.rs`): from there to the end of the statement or the item before. That may take one that clippy doesn't, so some findings are missed. A comment above a call says nothing of an `unsafe` in the definition, as clippy has it.
Until then the script left out each fixture with a macro of its own, and so most of the lints that had no rule were never compared. Now it leaves out only the items that have one or call one, and those that don't compile without them: 4,212 crates of 468 fixtures. 43 more lints
came by that (2026-12-31, 4 vCPU on Linux, clippy 1.100.1): nagz has 193,342 of clippy's findings there where it had 187,113, and the same 24 that clippy doesn't have: 12 in code under a `cfg` that the script's run of clippy doesn't know, and 12 of
`too_many_arguments` at the function's name, where clippy has the start of the function. The rules were chosen on seeds 211, 5003 and 9107. With seed 31415, which none was chosen on, it has 50,225 in 1,082 crates where it had 49,860, and the same 176 that clippy doesn't have.
10 more came by the same two (2027-01-01, 4 vCPU on Linux, clippy 1.100.1): `empty_line_after_outer_attr`, `four_forward_slashes`, `items_after_test_module`, `literal_string_with_formatting_args`, `missing_asserts_for_indexing`, `missing_trait_methods`,
`single_component_path_imports`, `suspicious_else_formatting`, `too_many_lines` and `unused_parens`. With all the code in a macro, 4,221 crates of 470 fixtures, nagz has 196,064 of clippy's findings where it had 193,688, and the same 24 that clippy doesn't have. The rules were chosen on
seeds 7411, 7412, 7413 and 90210. With seed 5150, which none was chosen on, it has 49,878 in 1,094 crates where it had 49,732, and 173 that clippy doesn't have where it had 174. A gap, a comment or a line break is only there in what the call gives as one piece, such as an item or what is in
braces: of code that it gives token by token nothing is said of those. `too_many_lines` is missed in a definition.
5 more came by the same two (2027-01-01, 4 vCPU on Linux, clippy 1.100.1): `manual_non_exhaustive`, `missing_errors_doc`, `missing_safety_doc`, `too_long_first_doc_paragraph` and `unused_async`. With all the code in a macro, 4,230 crates, nagz has 197,232 of clippy's
findings where it had 196,066, and 18 that clippy doesn't have where it had 24. The rules were chosen on seeds 12001 and 12002. With seed 424243, which none was chosen on, it has 50,282 in 1,101 crates where it had 50,110, and 180 that clippy doesn't have where it had 181. One of those is new:
a `missing_safety_doc` on a function that two globs of a module give, where a macro writes one of the two.
3 more came by the same two (2027-01-01, 4 vCPU on Linux, clippy 1.100.1): `inherent_to_string`, `module_inception` and `useless_attribute`. With all the code in a macro, 4,248 crates, nagz has 197,411 of clippy's findings where it had 197,232, and the same 18 that clippy doesn't have.
With seed 31109, which no rule was chosen on, it has 49,501 in 1,101 crates where it had 49,466, and the same 134 that clippy doesn't have.
What is outside of a call isn't in what it writes, so three things are asked of most lints where the call is, and where each call around it is: whether that is in a constant, for the lints that say nothing there; whether the file has a name that a lint takes for
std's, such as an `Option` of its own (`Lint::names_of_std`); and whether it has the function or the constant that `let_underscore_untyped` and `non_snake_case` find named there. Some ask one thing more there (`src/syntax/around_calls.rs`): what a path starts at
(`absolute_paths`), whether a call in a loop returns and whether the function around the loop does (`infinite_loop`), whether a pattern is a constant's name (`shadow_*`), whether a type of the file may have no value (`unused_async_trait_impl`), whether an `impl Debug` is around it (`use_debug`),
which items are beside it, as far as the module that it is in goes (`items_after_test_module`, which is at the first in the file of the test module and the items after it, as rustc sorts them), whether its module is `pub` or needs the import (`single_component_path_imports`), whether the file may have another trait of the name (`missing_trait_methods`), whether a `;` comes after it (`unused_parens`, `unused_braces`), and
whether what looks like a function is a method (`exit`, `only_used_in_recursion`, and the lints on a `Box`, an `Rc` or an `Arc` of a collection). The doc lints
look at no docs that a call gives, though some agree on the fixtures: on real crates clippy reads docs of several lines that a macro is given in another way. The script takes each `clippy::msrv` out
of the fixtures, as nagz expands nothing in a file that has one.
`fixtures/seeded/expansions.rs.txt`, `expansions_of_functions.rs.txt`, `expansions_of_values.rs.txt`, `expansions_of_docs.rs.txt`, `expansions_by_place.rs.txt`, `expansions_beside_calls.rs.txt`, `expansions_of_exports.rs.txt`, `expansions_of_names_and_attributes.rs.txt` and `more_expansions.rs.txt` have the cases where a definition and a call write something together, `shared_macros.rs.txt` those of several files, `macros_by_path.rs.txt` those by a path.

A call is expanded when it is by the macro's name alone, after the definition and in its scope, and nothing else in the file has the name, or when a path names the macro (below).
The levels are those at the call and in what the macro writes, and it is test code (`allow-unwrap-in-tests` and its kin) by what is around it in both: a `#[cfg(test)]` on the call itself is gone with the call, as clippy has it (#42). What a call in there that isn't expanded makes of its arguments isn't known, so those may be a test where only a test build has the call. What nagz isn't sure of it leaves alone, without a word: a rule with
`${..}`, a definition under a `cfg`, a call in the place of a type or a pattern, a fragment that it can't tell the end of. A file's calls may write four times
its length and 16 KiB, at most 256 KiB, and what comes after that isn't looked at. Of calls that differ only in the types of integers (`imp!(u8); imp!(u16);`), one is, unless a rule in the file asks for such a type by its name.

A call after a `#[macro_use] mod` that may give the name to another definition is left alone too, and so is a finding on an item or a field that a `$vis` or a
`$name` begins, which rustc has in the definition at that. After a `mod b;` whose own file has `#![macro_use]` at its top and a macro of the same name, the call is of that one.

**A macro of another file.** rustc has a `macro_rules!` from its definition on, in the modules after it too, and past the end of its module when the `mod` has a
`#[macro_use]`. nagz follows the `mod`s of each crate with the names that they have (`src/shared_macros.rs`) and expands a call by the last definition before it, in whichever
file. A finding in the definition is in its file, once, at the levels of the call; one in what the call gives is in the caller's.

**A macro by a path.** A `pub(crate) use m;` after a definition gives the macro to its module, and a `#[macro_export]` gives it to the crate's root. nagz follows both, and the `use`s that hand
one on, under another name or by a `*` too (`src/shared_macros/paths.rs`), so it expands `crate::macros::m!()`, `$crate::m!()` in what a macro writes, and `m!()` after a `use crate::macros::m;` or a
`use crate::macros::*;` in the block or the module around it (`src/expansion/paths.rs`).

**The modules that a macro writes.** `cfg_rt! { mod a; }`, `modules!(a, b);` and a `cfg_if!` of the crate's own load files. nagz puts what such a call writes
in its place (`write_modules` in `src/tree.rs`), so `a.rs` has the levels and the `cfg`s of the modules above the call and those that the macro writes around
the `mod`, and may call the crate's macros. It does so again until nothing changes, at most 16 times, as the next macro may be in a file that the last one loads: what is further down is linted by itself. It keeps the answer in the cache by the
text of the definitions. An attribute on the call itself hands down no level, as rustc has it, but a `cfg` counts. A call may be 64 deep: a `cfg_if!` with more branches than
some 60 has the rest of its files linted by themselves. With `--base`, a file whose place in the tree differs between the two sides is linted on both.
`fixtures/seeded/written_modules.rs.txt` has the cases.

On the 300 most downloaded crates of crates.io (299 on 2026-12-30, 4 vCPU on Linux, each ported lint forced on, against the build before), this took away 31,027 findings in 8 crates (`libc`
22,294, `tokio` 6,296, `mio` 774), in files that clippy's build leaves out, and added 195 in 8. Clippy 1.100.1 has none of the first by line and column and 149 of the others; the other 46 are in code
under a `cfg` or in targets that its build left out. `libc`, nearly all of whose files are loaded so, takes 0.9 s where it took 0.3 s, and 0.1 s with a cache.

**A macro of a library.** Of what a `macro_rules!` of another crate writes itself clippy says nothing, and of what the call gives it the same as for a macro of the crate, but for
an item or a function that the macro has a part in. nagz expands a call of a macro that a library exports (`src/library_macros.rs`), by its path (`cfg_if::cfg_if! { .. }`) or after a `use` of it in the
file, and so finds the `unwrap` in a `json!`, the `return` in a `cfg_if!` and the `1u32` in a `bitflags!`. The library is another package of the tree, or one of `Cargo.lock` whose source cargo has in its
own directory: nothing is fetched, and where a source isn't there, its macros' calls are left alone. A file in a `mod` that a library's `cfg_if!` writes has its place in the module tree. A library is read only when a file
that has to be linted names one of its macros, and a call that gives nothing which a lint is about (`json!({ "a": 1, "b": name })`) isn't expanded (`src/expansion/telling.rs`).
Where a lint is on that may be about a plain name or value, such as `min_ident_chars` or `indexing_slicing`, each call is (`OF_ANY_CALL` in `src/source.rs`): such a run takes longer. With none on, a name
that a library's macro makes a type's or a constant's isn't seen by `non_camel_case_types` or `non_upper_case_globals`.
The calls of libraries' macros may write eight times the file's length and 64 KiB, at most 256 KiB. The cache keeps a file's answer by `Cargo.lock`, by which of its packages are there, and by what the package's libraries in the tree export
by the names that the file calls: whose each macro is, its text, and whether nagz can tell which one it is. With `--base`, a change to a macro that a package of the tree exports is asked of its callers in the packages that depend on it, but another version of a library in `Cargo.lock` isn't.

Left alone, without a word:

- of a library's macros: those that `#[macro_use] extern crate` brings in, that a library hands on from another by a `pub use`, that it defines twice or by another macro, and those that a file calls before edition 2018, in
  a module of a glob import that nagz doesn't know, or in a file that two packages have;
- a token that a `$t:tt` puts somewhere for the second time, in the same macro or in one that it is handed on to: rustc has it at that `$t`, and not in the call;
- a call by a name that the calling file's own `use` gives the macro (`use crate::m as n;`), or by what a module above it has from a `use` without a visibility,
  which comes before what a `*` there has by the name;
- by a path, a macro whose name starts with a capital;
- what a file hands on that has no `mod name;` and no `macro_rules!` itself, such as a `prelude.rs` of `use`s;
- a name after a `*` of something that nagz doesn't know, in a scope nearer to the call;
- a name where a `cfg` or a file that isn't there decides which macro it is, or that the crates or the ways that have the file give to different ones;
- in the definition, what only a call says that no build is sure to have, such as one under a `cfg` with a name that nagz doesn't know;
- a definition with a `clippy::msrv` in it, and a macro that another macro writes.

What a file has by such macros is kept in the cache by the text of the definitions that it calls, so a change to one is asked of its callers alone. `--base` lints each caller in the packages
that it reads, as a change to a macro is a finding of files that didn't change. On the 300 most downloaded crates of crates.io (`scripts/registry.py fetch`, 2026-12-30, 4 vCPU on Linux, each ported lint
forced on), this added 463 findings in 29 crates and took none away. Clippy 1.100.1 has 444 of them by line and column; the other 19 are in code under a `cfg` that its build leaves out and nagz can't tell (`nix`,
`portable-atomic`). The calls by a path added 43 more in 8 crates (299 of the 300 on the same day, as `unicode-width` takes too long), each of them clippy's, and took none away. Libraries' macros took
1,975 findings away in 5 crates (299 on 2026-12-31, with their dependencies fetched), in files that a `cfg_if!` or a macro of the crate leaves out here, none of them clippy's; and added 464 in 41, of which clippy has 162. The other 302 are
167 in tests that clippy's run couldn't build and 135 in a branch or a file under a `cfg` that its build left out. The 97 lints of 2026-12-31 added 1,903 findings in 73 of the 200 most downloaded crates
(22 more have a lint at deny that nagz doesn't check, and weren't compared) and took none away.
Clippy has 1,677 of them, and the other 226 are in code that its build left out. The 29 that came after those added 1,003 in 30 of the 200 and took none away: clippy has 851 of them. Of the other 152,
105 are in `serde`'s copy of files that clippy confirms in `serde_core`, and 47 in tests, benches and code under a `cfg` that its build left out. The 18 that came next (2026-12-31)
added 171 in 23 of the 200, 164 of them `absolute_paths`, and took none away: clippy has 125 of them, and the other 46 are in tests, benches and code that its build left out. The 26 that came after those added 345 in 30 of
121 popular crates, picked by hand from crates.io on 2026-12-31 (nagz refuses 3 of them), 339 of them `undocumented_unsafe_blocks`, and took none away: clippy has 287 of them. Of the other 58, 13 are in crates that didn't build here (`rkyv`, `http`, `subtle`), and the rest in tests and code under a `cfg` or a feature that its build left out. The 43 after those added 3 in 2 of the 200 most downloaded (2026-12-31; nagz refuses 4 of them) and took none away: clippy has 2, and the other is in a test that its build left out. The 10 after those added 52 in 16 of the 200 (2027-01-01), all of them `missing_trait_methods`, and took none away: clippy has 51 of them, and the other is in `serde`'s copy of a file where clippy confirms it in `serde_core`. The 5 after those added 12 in 6 of the 200 (2027-01-01; nagz refuses 4 of them, and `unicode-width` takes too long), 10 of them `missing_errors_doc` and 2 `too_long_first_doc_paragraph`, all of them clippy's, and took none away. The 3 after those added none and took none away in 199 of the 200 (2027-01-01; `unicode-width` takes too long), so they rest on the fixtures alone. Most crates take the same time as before; `winapi`, nearly all of whose code is in macros of one file, takes five times as long (2.0 s, then 10 s, with one thread).

### Which engine answers a lint

For some lints clippy asks rustc for more than types: the value of a constant or an array's length, the MIR of a body, or a type's layout.
`scoreboard/engines.toml` has a line for each of the 150 (#111): what clippy asks and in which file, and what answers it in nagz, now or
once it is ported. A search of clippy's source at `rust-1.100.0` found them, and each was then read by hand:

| engine | in clippy's default groups | in the others | |
| --- | ---: | ---: | --- |
| `syntax` | 3 | 2 | ported, from the text |
| `types` | 12 | 7 | rust-analyzer's types are enough: the search found the name of a type or a walk over expressions |
| `const` | 61 | 25 | `src/types/consts.rs`, which has no null pointers yet: a lint that is about one says so in `why` |
| `mir` | 10 | 1 | what a body does, step by step |
| `const` and `mir` | 1 | 1 | |
| `layout` | 11 | 8 | rust-analyzer's layouts, or rustc's own from a probe, as `spike/hir` does (#32) |
| `const` and `layout` | 2 | 1 | |
| `rustc` | 1 | 4 | not in nagz, below |
| **all** | 101 | 49 | |

**rust-analyzer's MIR has what clippy's lints on MIR ask for, but for four that stay with rustc.** `needless_borrows_for_generic_args` and `assigning_clones` use clippy's map of
who may borrow a local, which is no borrow checker: it follows the assignments and calls of a body, and rust-analyzer's MIR has those. `readonly_write_lock`
asks how a local is used, and `regex_creation_in_loops` whether a call is on a cycle. Seven more (`box_default`, `derivable_impls`, `manual_unwrap_or_default`,
`mem_replace_with_default`, `or_fun_call`, `replace_box` and `unwrap_or_default`) ask what the type's `Default::default` calls: a body that is often in std,
which rust-analyzer lowers too. That is from reading what `ra_ap_hir_ty` 0.0.372 makes of a few small functions and of the `default` of `Vec`, `String`
and `Cell`, not from a comparison with clippy: none of these is ported yet. What isn't there has to be a gap of the lint: an `async` body isn't
lowered at all, a closure is a body of its own, and a local that was moved out is dropped all the same.

**What stays with rustc.** Each is in the table with its reason. Only `missing_const_for_thread_local` is on by default. A repository that
wants them keeps clippy for them alone, on its main branch say:

```bash
cargo clippy --all-targets -- -A clippy::all -A clippy::pedantic -A clippy::nursery -A clippy::restriction -A clippy::cargo -W clippy::large_futures -W clippy::large_stack_frames -W clippy::missing_const_for_fn -W clippy::missing_const_for_thread_local -W clippy::redundant_clone
```

Leave out those that the repository doesn't turn on, and add `-D warnings` to fail on a finding. A level in the source still counts, as always. This
is what won't be ported, of the 150. A lint that isn't ported yet needs clippy too: nagz names those that a manifest turns on ("Proven and preview").

With a new toolchain, `python3 -I scripts/engines.py <rust-clippy checkout at its tag>` says which files of clippy's ask for more or for less than
the table has, and which function of `clippy_utils` asks and is new to the script.

## Property tests

`tests/props` runs [tear](https://github.com/anomalyco/tear) (`tear-pbt`, a dev-dependency pinned by commit: it isn't on
crates.io) over generated crates. A crate is one package or two in a workspace, with a library and up to three more
targets (a bin, an integration test, an example), editions 2015, 2018, 2021 and 2024, a `[lints]` table (or the workspace's) with
groups and priorities, a `clippy.toml`, and modules that are inline, files, `mod.rs`, `#[path]`, nested, or loaded twice, with
glob and named imports, `cfg` and `cfg_attr`, lint attributes at every level, macros and tests, holding code that triggers or
nearly triggers the ported lints: kinds of code with parts that vary (`Kind` in `tests/props/model.rs`), and one small text for each of 196
(`tests/props/snippets.rs`), which a test holds to a finding of nagz and of clippy. 313 of the 362 have a finding in 1,000 generated crates,
at the levels they have there (`GENERATED`). A failure is shrunk to the fewest modules, items and attributes and printed with the crate
and a `PBT_REPLAY=tpbt2_...` line.

- **Against clippy** (`vs_clippy`): nagz and the pinned toolchain's `cargo clippy --all-targets` run on the same crate (many modules
  in one, so that clippy's start-up is paid once) and must give the same findings by lint, file and line. A crate that doesn't
  compile fails as a generator error. A difference passes only where an entry of `KNOWN` (the gaps of `Lint::gap` and the
  differences filed in #42) tags its line, excuses its lint and its direction (nagz silent, or nagz extra); every other
  difference fails. The smallest crate of each entry is pinned with the findings clippy and nagz give on it, and an entry
  whose difference is gone fails the test, so the list only shrinks.
- **With cargo's flags, against clippy** (`configured`, #105): random workspaces of up to four packages, with each `resolver`, optional, dev-, build and
  target dependencies, features that turn on others, proc macros, build scripts and `required-features`, linted with random flags by both. Each piece of code is
  under a `cfg` and has one finding. What cargo refuses, nagz refuses, and two sets of flags in one run say what each says alone.
  With the `types` feature the same is compared for `--types` too.
- **The files that clippy reads** (`targets`): packages with random `auto*` keys, editions, `[[..]]` tables, build scripts and files in
  the usual places, each file with one finding: nagz and clippy must report the same files. Then files that are no target and that
  `mod`s and macros load in 8 ways, one from another: nagz must report each that clippy does, and none that nothing names.
- **Without clippy** (`no_clippy`): the same findings with the cache cold, warm, read back from its bytes, pruned, warm after an edit and
  off (the library, then the binary with `--cache`); with 1, 2, 5 and 16 threads; from disk and from `Memory`; no panic, and every
  file answered, on a crate with a fragment put in or cut short, on any text and on bytes that aren't text; and the time of 14
  shapes (nested and chained globs, nested modules, long method and operator chains, nested blocks, parens and types, many
  functions, modules and attributes) at four times the size within 40 times, which a factorial lookup fails.
- **Paths against the kernel** (`src/files/props.rs`): random trees of directories, files and symbolic links (relative, absolute, to
  one another and out of the tree), on disk and in memory, and paths that climb through them: what nagz makes of a path must be
  the file that the kernel opens, by the name that a listing of the tree has for it.

```bash
cargo nextest run --test props                                   # a pull request: fixed seed, few cases
NAGZ_PROPS=weekly cargo nextest run --test props --profile ci    # the weekly run: many cases, a random seed
NAGZ_PROPS=weekly cargo test --profile ci --lib files::props     # 10,000 trees at a random seed, where a pull request makes 200
NAGZ_PROPS=weekly cargo test --profile ci --test change          # 4,000 changes at a random seed, which PBT_SEED= replays
NAGZ_PROPS=weekly cargo test --profile ci --test cuts            # every cut of the fixtures, where a pull request cuts within a budget
PBT_REPLAY=tpbt2_... cargo test --test props <name>              # replay a failure
```

Run on 2026-12-20 on a 4 vCPU, 3 GB VM (Intel Xeon @ 2.20GHz), `cargo test --profile ci --test props`: the seven tests (six
properties and the pinned crates) take 5.6 s (8 crates against clippy, 6 to 40 cases of each of the others) and the tear crates
and the test build 7 s more (the build as of the first commit). With `NAGZ_PROPS=weekly` (1,000 crates against clippy, 400 to
4,000 cases of each of the others, one test at a time) the six properties took 684 s, at the first commit.

## Proofs

How the levels that name a lint combine (`src/levels.rs`) is proved, for any number of flags and attributes, where the
tests try all sequences of up to five. [Aeneas](https://github.com/AeneasVerif/aeneas) translates the Rust to Lean
(`proofs/levels/Levels.lean`), and Lean checks `proofs/levels/Proofs.lean` against that:

- of attributes the last holds, unless the last `forbid` names the lint itself: then that one does (`attributes`);
- of flags the first `forbid` holds, and else the last (`flags`);
- `-D warnings` raises the level of `warnings` to deny when it is lower, and changes nothing else (`warnings_level_eq`);
- a lint at warn is reported at the level of `warnings`, and any other at its own (`reported_eq`).

Each also says that the code returns, without a panic. That these are clippy's rules is not proved: the fixtures and the
property tests compare that. Nor is `src/config.rs`, which finds what each flag and attribute says and calls these functions.

```bash
scripts/proofs.sh check     # translates again, checks the proofs and compares with what is committed; needs elan
scripts/proofs.sh update    # the same, then writes the translation and the hashes, after a change to src/levels.rs or a proof
```

Neither runs in CI. A test there fails when the code, the translation or the proofs aren't those that went through the script.

Two other parts were tried with the same Aeneas (nightly-2026.12.17, on 2026-12-24) and don't fit what it translates. It stops
with an internal error on `normalize` (`src/files.rs`), which is made of `std::path` and iterators: the property test of paths against
the kernel holds that one. The key of the cache is the `Debug` text of the whole configuration, hashed: Aeneas takes the
formatting for an unknown function, so there is nothing to prove of it. The property tests of the cache after an edit hold that one.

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
  CI fails when a lint that was at parity with clippy no longer is, or when a suggestion or a fix isn't clippy's ("Suggestions and `--fix`").
- **Corpora** (`corpus`): real public repositories, a file each. `scoreboard/<name>.pin` has the commit and the
  repository, then a line for each clippy run of the repository's own CI, `<workspace directory>: <arguments>`. Each run is
  compared with `nagz <the same arguments>` ("One configuration, or several"), so a finding in code that the run doesn't
  compile is a false one, also when another run compiles it. That is done twice: at the repository's own lint levels, and with every
  ported lint forced to warn at every site, allowed or not. Repositories allow or have fixed most sites, so the second is where a miss
  shows. `scoreboard/<name>.json` is the last accepted result, with the sites where the two disagree, and those that nagz names as
  unchecked for a `cfg` that it can't evaluate (exit 4). `--check` fails
  on a new one, or when fewer findings agree; `--update` records a result. The record is for one kind of host, since a
  `cfg` differs between them: these are from an Apple silicon Mac, as the weekly job's runner is. A `--check` that fails prints the record
  that `--update` would write there, to commit it from another machine.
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

Known limits of the numbers: clippy sees one `cfg` set, and nagz checks what it can't tell to be off in it. Those below that count findings under
a `cfg` that is off are from before 2026-12-24, when nagz reported them by default; `--check-cfg-off` gives them still.
Since 2026-12-25 nagz runs on a corpus with the arguments of each of its clippy runs; before, it ran once, and with `--check-cfg-off` where a run sets features.

Lint levels stack as rustc's do (`fixtures/levels.rs.txt`): `Cargo.toml`'s `[lints]` (group names such as
`restriction` included, in `priority` order), then the crate root's inner attributes, the `mod`s above the file
(the module tree, `src/modtree.rs`), the file's own and each item's. The innermost `allow`, `expect`, `warn`,
`deny` or `forbid` naming the lint or one of its groups decides, and nothing lowers a `forbid` of the lint by its name.
A file that several crates share (a library and a binary, tests with a `common`, a `#[path]`) is linted as each has it,
and so is a library or a binary without `cfg(test)` and with it, for a `cfg_attr(not(test), ..)`: a finding is printed
once for each level that differs, as `cargo clippy --all-targets` does, and fails the run if one is deny. A crate that
`cfg(test)`, `cfg(miri)` and the like leave the code out of gives it no level when another crate has it. One that a feature
or a target decides for does give its level, as `cfg(unix)` and a default feature are on where clippy runs, unless it is known to be
off here ("Code that is switched off"): with `check-cfg-off`, or where nagz can't tell, that can be one level too many ([`src/builds.rs`](src/builds.rs) has the whole rule). `any(test, feature = "x")` counts
outside tests only when a member of the workspace, or a package that one depends on by a `path`, turns `x` on: with
`--all-features`, clippy can find more there. A dependency of any target counts, also one that isn't built here. `any(test, has_x)` counts there only where something may set
`has_x`: a `rustflags` in cargo's configuration (`CARGO_HOME`'s too) or the environment, or the
package's build script. nagz doesn't see which names a script sets, so any name counts beside one, which can be a finding too many;
only those of other tools, such as `fuzzing`, `coverage` or `docsrs`, don't unless the script's own text has the name. `feature = "cargo-clippy"`, which clippy once set, is off in a package that doesn't declare
that feature. The lints that wait for the whole crate
(`missing_safety_doc`, `module_inception`, `macro_metavars_in_unsafe`, `unused_async` of a `pub` function) say nothing of code under one all the same. A target with `required-features` counts only when all of them are on. `dep/x` is on when the
dependency has `x` on: nagz sees that for a package in the tree, and assumes it for one from a registry.
A `cfg_attr` for a feature or a target sets its level where its predicate is known to hold here, and only for code that the same
run has: `#![cfg_attr(not(feature = "x"), forbid(unsafe_code))]` says nothing of code under `cfg(feature = "x")`. The target is
this machine's; where `CARGO_BUILD_TARGET`, or else `build.target` in cargo's configuration, names another, only what is the same for both is
known, as build scripts and proc macros are still built for this machine. Not known, so with no level, are a feature that only a
`[target]` table turns on, one that is on in a package that a build script or a proc macro needs, any of a package outside of the workspace, `debug_assertions` where more than the root's `dev` profile may set it,
`panic`, `target_feature`, what differs between the C libraries of Linux (`target_env`), and a name that something may set.
A crate of another
package of the workspace judges by its own package's `[lints]` and `clippy.toml`. A crate of another workspace isn't seen. A file
that one package has in more than 256 ways that differ, or below more than 64 others, is an error (exit 4), and so is a crate's file that isn't UTF-8.
One that no crate is seen to load, such as a test's data, is only named on stderr, though rustc refuses the crate if an `include!`
loads it after all.
`warnings` is no group but whatever is at warn: a lint that all of that leaves at warn gets the level of `warnings`
there, which stacks the same way by itself, after the last `-W`, `-A`, `-D` or `-F` of it on the command line (no later one changes
a `-F warnings`). When the last one, or without any the manifest, says `allow`, nothing is reported at warn, whatever an attribute says, but by
`--force-warn`. Under a crate root's `#![allow(warnings)]`
a `warn(warnings)` or `deny(warnings)` on an item still counts here, and for clippy it doesn't: nagz can give a false finding there.
`RUSTFLAGS` (`CARGO_ENCODED_RUSTFLAGS` first) gives `-D`, `-W`, `-A`, `-F` and `--force-warn` as cargo hands them to clippy: after the manifest's
levels and before the command line's own. `--cap-lints` there caps every level, that of an attribute and of `-D` on the command line too, but not
`--force-warn`. When `CARGO_BUILD_TARGET` or `build.target` in cargo's configuration names a target, this machine's too, cargo gives these flags to no
build script and no proc macro, and neither does nagz; that the same holds for a library that one of them needs isn't seen, nor a target that only an `include`
in that configuration names. A lint of clippy's that the flags name and nagz doesn't port is named on stderr. What rustc refuses (`--cap-lints` of no level,
`--force-warn warnings`) is a bad argument. `.cargo/config.toml`'s `rustflags` aren't read yet (#106).
`--doc-links` takes no level from `RUSTFLAGS`, as rustdoc takes none. The nearest
`clippy.toml` or `.clippy.toml`, from the package's directory up to the top of the file system as clippy looks for it, so also one above
the root, or from the directory `CLIPPY_CONF_DIR` when the environment sets it (a relative one is from the root; one that only cargo's
`[env]` sets isn't read), gives the thresholds, `allow-unwrap-in-tests`, `allow-unwrap-in-consts`, `allow-dbg-in-tests`,
`check-private-items`, `excessive-nesting-threshold`, `lint-commented-code`, `standard-macro-braces`,
`unreadable-literal-lint-fractions`, `allow-print-in-tests`, `allow-expect-in-tests`, `allow-expect-in-consts`,
`allow-panic-in-tests`, `allow-indexing-slicing-in-tests`, `suppress-restriction-lint-in-const`, `allow-one-hash-in-raw-strings`, for batch 1 (#61)
`cognitive-complexity-threshold`, `too-many-lines-threshold`, `max-struct-bools`, `max-fn-params-bools`, `max-trait-bounds`, `struct-field-name-threshold`,
`avoid-breaking-exported-api`, `accept-comment-above-statement`, `accept-comment-above-attributes`,
`literal-representation-threshold`, `semicolon-inside-block-ignore-singleline`, `semicolon-outside-block-ignore-multiline`,
`min-ident-chars-threshold`, `allowed-idents-below-min-chars`, `min-ident-chars-lint-trait-impl`, `absolute-paths-max-segments`, `absolute-paths-allowed-crates`,
`allow-renamed-params-for`, `recursive-self-in-type-definitions`, and for `arbitrary_source_item_ordering` `source-item-ordering`, `module-item-order-groupings`,
`module-items-ordered-within-groupings`, `trait-assoc-item-kinds-order` and `trait-impl-item-order` (#112) and
`disallowed-methods` (paths, tables with `reason` and `replacement`, and `allow-invalid`, which is ignored: nagz can't tell that a path names nothing;
a path through the `pub use` of a library that the package depends on by a `path` in the tree counts as std's own),
for batch 22 (#61) `disallowed-types`, `disallowed-macros` and `disallowed-fields` (as `disallowed-methods`), `await-holding-invalid-types`
(the same without `replacement`) and `enforced-import-renames` (tables with `path` and `rename`),
and an `msrv` (before 1.17
for `redundant_static_lifetimes`, before 1.81 for the two `allow_attributes` lints, and the Rust that `collapsible_if`,
`manual_noop_waker`, `manual_take` and `some_filter` need; `rust-version` in `Cargo.toml` is the `msrv` where `clippy.toml`
has none, and a `#[clippy::msrv = ".."]` is nearer than both). The package's `edition` is the edition (`block_scrutinee`,
`collapsible_if`, `single_element_loop` and `unused_unit` look at it). The lints of clippy's `restriction` and `pedantic`
groups are off until a manifest, an attribute or the command line (`-W clippy::pedantic`, after the manifest's levels and
before attributes) turns them on.

The five lints that clippy runs before it applies a `cfg` (`deprecated_cfg_attr`, `deprecated_clippy_cfg_attr`, `non_minimal_cfg`,
`nonstandard_macro_braces` and `unnecessary_clippy_cfg`) run on each file as rustc loads it, before the file is expanded. In a
file that only an `include!` loads, or that nothing is seen to load, clippy has none of them and nagz reports them: a build script or a proc macro may load it by a `mod` too. Beside the
manifest and the command line, they have the levels on the `mod` that loads the file, in a `cfg_attr` too, and those in the file that
aren't in a `cfg_attr`; a crate's own `#![cfg_attr(..)]` counts in its root. A level further out, on the crate or on a module around that `mod`, doesn't reach them. The same goes for a `mod` in
the tokens of a macro's call, where nagz takes the macro to hand on the attributes written on it.

### Last fixtures run

Run on 2026-12-25 on Linux (4 vCPU Intel Xeon @ 2.10GHz, 15 GB), toolchain 1.100.1, command above; a count of findings
doesn't depend on the machine. 212 fixtures, 4542 seeded findings; every lint is on in every fixture, so the lints of
one find what the fixtures of the others hold.

| lint | both | nagz only (false positives) | clippy only (false negatives) | |
|---|--:|--:|--:|---|
| `clippy::allow_attributes` | 460 | 0 | 2 |  |
| `clippy::allow_attributes_without_reason` | 645 | 0 | 3 |  |
| `clippy::almost_complete_range` | 16 | 0 | 0 | parity |
| `clippy::approx_constant` | 80 | 0 | 0 | parity |
| `clippy::await_holding_invalid_type` | 11 | 0 | 0 | parity |
| `clippy::blanket_clippy_restriction_lints` | 11 | 0 | 0 | parity |
| `clippy::block_scrutinee` | 8 | 0 | 0 | parity |
| `clippy::blocks_in_conditions` | 22 | 0 | 0 | parity |
| `clippy::borrowed_box` | 45 | 0 | 0 | parity |
| `clippy::box_collection` | 44 | 0 | 0 | parity |
| `clippy::builtin_type_shadow` | 10 | 0 | 0 | parity |
| `clippy::byte_char_slices` | 26 | 0 | 0 | parity |
| `clippy::chars_last_cmp` | 28 | 0 | 0 | parity |
| `clippy::chars_next_cmp` | 23 | 0 | 0 | parity |
| `clippy::checked_conversions` | 39 | 0 | 0 | parity |
| `clippy::cmp_null` | 33 | 0 | 0 | parity |
| `clippy::cognitive_complexity` | 82 | 0 | 0 | parity |
| `clippy::collapsible_else_if` | 25 | 0 | 0 | parity |
| `clippy::collapsible_if` | 20 | 0 | 0 | parity |
| `clippy::crate_in_macro_def` | 4 | 0 | 0 | parity |
| `clippy::dbg_macro` | 19 | 0 | 0 | parity |
| `clippy::decimal_bitwise_operands` | 25 | 0 | 0 | parity |
| `clippy::default_instead_of_iter_empty` | 22 | 0 | 0 | parity |
| `clippy::deprecated_cfg_attr` | 8 | 0 | 0 | parity |
| `clippy::deprecated_clippy_cfg_attr` | 10 | 0 | 0 | parity |
| `clippy::deprecated_semver` | 18 | 0 | 0 | parity |
| `clippy::derive_ord_xor_partial_ord` | 4 | 0 | 0 | parity |
| `clippy::derived_hash_with_manual_eq` | 4 | 0 | 0 | parity |
| `clippy::disallowed_fields` | 16 | 0 | 0 | parity |
| `clippy::disallowed_macros` | 47 | 0 | 0 | parity |
| `clippy::disallowed_methods` | 50 | 0 | 0 | parity |
| `clippy::disallowed_names` | 27 | 0 | 0 | parity |
| `clippy::disallowed_types` | 36 | 0 | 0 | parity |
| `clippy::doc_broken_link` | 7 | 0 | 0 | parity |
| `clippy::doc_comment_double_space_linebreaks` | 28 | 0 | 0 | parity |
| `clippy::doc_lazy_continuation` | 12 | 0 | 0 | parity |
| `clippy::doc_link_with_quotes` | 9 | 0 | 0 | parity |
| `clippy::doc_markdown` | 27 | 0 | 0 | parity |
| `clippy::doc_nested_refdefs` | 10 | 0 | 0 | parity |
| `clippy::doc_overindented_list_items` | 9 | 0 | 0 | parity |
| `clippy::doc_suspicious_footnotes` | 23 | 0 | 0 | parity |
| `clippy::double_comparisons` | 38 | 0 | 0 | parity |
| `clippy::double_parens` | 22 | 0 | 0 | parity |
| `clippy::duplicate_mod` | 6 | 0 | 0 | parity |
| `clippy::duplicate_underscore_argument` | 12 | 0 | 0 | parity |
| `clippy::duplicated_attributes` | 31 | 0 | 0 | parity |
| `clippy::elidable_lifetime_names` | 60 | 0 | 0 | parity |
| `clippy::else_if_without_else` | 79 | 0 | 0 | parity |
| `clippy::empty_docs` | 16 | 0 | 0 | parity |
| `clippy::empty_line_after_doc_comments` | 21 | 0 | 0 | parity |
| `clippy::empty_line_after_outer_attr` | 21 | 0 | 0 | parity |
| `clippy::empty_loop` | 15 | 0 | 0 | parity |
| `clippy::enum_glob_use` | 9 | 0 | 4 |  |
| `clippy::enum_variant_names` | 45 | 0 | 0 | parity |
| `clippy::excessive_nesting` | 32 | 0 | 0 | parity |
| `clippy::exit` | 9 | 0 | 0 | parity |
| `clippy::expect_used` | 30 | 0 | 0 | parity |
| `clippy::explicit_write` | 32 | 0 | 0 | parity |
| `clippy::extra_unused_lifetimes` | 31 | 0 | 0 | parity |
| `clippy::extra_unused_type_parameters` | 41 | 0 | 0 | parity |
| `clippy::field_scoped_visibility_modifiers` | 18 | 0 | 0 | parity |
| `clippy::fn_params_excessive_bools` | 10 | 0 | 0 | parity |
| `clippy::four_forward_slashes` | 25 | 0 | 0 | parity |
| `clippy::from_over_into` | 9 | 0 | 0 | parity |
| `clippy::if_not_else` | 11 | 0 | 0 | parity |
| `clippy::if_same_then_else` | 126 | 0 | 0 | parity |
| `clippy::ignore_without_reason` | 9 | 0 | 0 | parity |
| `clippy::impl_hash_borrow_with_str_and_bytes` | 2 | 0 | 0 | parity |
| `clippy::inconsistent_digit_grouping` | 15 | 0 | 0 | parity |
| `clippy::indexing_slicing` | 99 | 0 | 1 |  |
| `clippy::ineffective_open_options` | 7 | 0 | 0 | parity |
| `clippy::infallible_destructuring_match` | 13 | 0 | 0 | parity |
| `clippy::infallible_try_from` | 4 | 0 | 0 | parity |
| `clippy::inherent_to_string` | 5 | 0 | 0 | parity |
| `clippy::inherent_to_string_shadow_display` | 3 | 0 | 0 | parity |
| `clippy::init_numbered_fields` | 44 | 0 | 0 | parity |
| `clippy::inline_always` | 24 | 0 | 0 | parity |
| `clippy::inline_fn_without_body` | 6 | 0 | 0 | parity |
| `clippy::int_plus_one` | 16 | 0 | 0 | parity |
| `clippy::invisible_characters` | 54 | 0 | 0 | parity |
| `clippy::items_after_statements` | 35 | 0 | 0 | parity |
| `clippy::items_after_test_module` | 6 | 0 | 0 | parity |
| `clippy::just_underscores_and_digits` | 21 | 0 | 0 | parity |
| `clippy::large_digit_groups` | 17 | 0 | 0 | parity |
| `clippy::legacy_numeric_constants` | 59 | 0 | 0 | parity |
| `clippy::let_and_return` | 0 | 0 | 1 |  |
| `clippy::let_with_type_underscore` | 8 | 0 | 0 | parity |
| `clippy::linkedlist` | 45 | 0 | 0 | parity |
| `clippy::lint_groups_priority` | 10 | 0 | 0 | parity |
| `clippy::macro_metavars_in_unsafe` | 33 | 0 | 0 | parity |
| `clippy::main_recursion` | 12 | 0 | 0 | parity |
| `clippy::manual_assert` | 17 | 0 | 0 | parity |
| `clippy::manual_async_fn` | 12 | 0 | 0 | parity |
| `clippy::manual_c_str_literals` | 61 | 0 | 0 | parity |
| `clippy::manual_map` | 0 | 0 | 48 |  |
| `clippy::manual_non_exhaustive` | 19 | 0 | 0 | parity |
| `clippy::manual_noop_waker` | 7 | 0 | 0 | parity |
| `clippy::manual_range_patterns` | 22 | 0 | 0 | parity |
| `clippy::manual_take` | 8 | 0 | 0 | parity |
| `clippy::many_single_char_names` | 252 | 0 | 0 | parity |
| `clippy::map_unwrap_or` | 58 | 0 | 0 | parity |
| `clippy::match_as_ref` | 0 | 0 | 1 |  |
| `clippy::match_single_binding` | 58 | 0 | 0 | parity |
| `clippy::misrefactored_assign_op` | 22 | 0 | 0 | parity |
| `clippy::missing_enforced_import_renames` | 14 | 0 | 0 | parity |
| `clippy::missing_safety_doc` | 45 | 0 | 0 | parity |
| `clippy::mistyped_literal_suffixes` | 11 | 0 | 0 | parity |
| `clippy::mixed_attributes_style` | 11 | 0 | 0 | parity |
| `clippy::mixed_case_hex_literals` | 8 | 0 | 0 | parity |
| `clippy::module_inception` | 14 | 0 | 0 | parity |
| `clippy::modulo_one` | 26 | 0 | 0 | parity |
| `clippy::multi_assignments` | 5 | 0 | 0 | parity |
| `clippy::multiple_bound_locations` | 7 | 0 | 0 | parity |
| `clippy::must_use_unit` | 9 | 0 | 0 | parity |
| `clippy::mut_from_ref` | 21 | 0 | 0 | parity |
| `clippy::needless_arbitrary_self_type` | 9 | 0 | 0 | parity |
| `clippy::needless_bool` | 5 | 0 | 0 | parity |
| `clippy::needless_bool_assign` | 16 | 0 | 0 | parity |
| `clippy::needless_borrowed_reference` | 19 | 0 | 0 | parity |
| `clippy::needless_doctest_main` | 25 | 0 | 0 | parity |
| `clippy::needless_else` | 9 | 0 | 0 | parity |
| `clippy::needless_ifs` | 19 | 0 | 0 | parity |
| `clippy::needless_lifetimes` | 99 | 0 | 0 | parity |
| `clippy::needless_parens_on_range_literals` | 30 | 0 | 0 | parity |
| `clippy::needless_pub_self` | 11 | 0 | 0 | parity |
| `clippy::needless_range_loop` | 11 | 0 | 0 | parity |
| `clippy::needless_raw_string_hashes` | 19 | 0 | 0 | parity |
| `clippy::needless_raw_strings` | 91 | 0 | 0 | parity |
| `clippy::needless_return` | 11 | 0 | 0 | parity |
| `clippy::new_ret_no_self` | 7 | 0 | 0 | parity |
| `clippy::no_mangle_with_rust_abi` | 14 | 0 | 0 | parity |
| `clippy::non_ascii_literal` | 81 | 0 | 0 | parity |
| `clippy::non_minimal_cfg` | 23 | 0 | 0 | parity |
| `clippy::nonsensical_open_options` | 8 | 0 | 0 | parity |
| `clippy::nonstandard_macro_braces` | 15 | 0 | 0 | parity |
| `clippy::octal_escapes` | 10 | 0 | 0 | parity |
| `clippy::only_used_in_recursion` | 30 | 0 | 0 | parity |
| `clippy::option_env_unwrap` | 6 | 0 | 0 | parity |
| `clippy::option_option` | 32 | 0 | 0 | parity |
| `clippy::panic` | 39 | 0 | 0 | parity |
| `clippy::panic_in_result_fn` | 14 | 0 | 0 | parity |
| `clippy::partial_pub_fields` | 30 | 0 | 0 | parity |
| `clippy::partialeq_ne_impl` | 7 | 0 | 0 | parity |
| `clippy::permissions_set_readonly_false` | 8 | 0 | 0 | parity |
| `clippy::pointers_in_nomem_asm_block` | 13 | 0 | 0 | parity |
| `clippy::possible_missing_comma` | 8 | 0 | 0 | parity |
| `clippy::possible_missing_else` | 8 | 0 | 0 | parity |
| `clippy::precedence` | 16 | 0 | 0 | parity |
| `clippy::precedence_bits` | 13 | 0 | 0 | parity |
| `clippy::print_literal` | 76 | 0 | 0 | parity |
| `clippy::print_stderr` | 28 | 0 | 0 | parity |
| `clippy::print_stdout` | 382 | 0 | 2 |  |
| `clippy::print_with_newline` | 29 | 0 | 0 | parity |
| `clippy::println_empty_string` | 14 | 0 | 0 | parity |
| `clippy::pub_underscore_fields` | 11 | 0 | 0 | parity |
| `clippy::pub_use` | 60 | 0 | 1 |  |
| `clippy::pub_with_shorthand` | 53 | 0 | 0 | parity |
| `clippy::pub_without_shorthand` | 11 | 0 | 0 | parity |
| `clippy::redundant_at_rest_pattern` | 6 | 0 | 0 | parity |
| `clippy::redundant_field_names` | 1 | 0 | 0 | parity |
| `clippy::redundant_pattern` | 7 | 0 | 0 | parity |
| `clippy::redundant_static_lifetimes` | 14 | 0 | 0 | parity |
| `clippy::ref_option_ref` | 9 | 0 | 0 | parity |
| `clippy::repr_packed_without_abi` | 7 | 0 | 0 | parity |
| `clippy::reserve_after_initialization` | 24 | 0 | 0 | parity |
| `clippy::same_functions_in_if_condition` | 40 | 0 | 0 | parity |
| `clippy::self_assignment` | 24 | 0 | 0 | parity |
| `clippy::self_named_constructors` | 6 | 0 | 0 | parity |
| `clippy::self_only_used_in_recursion` | 7 | 0 | 0 | parity |
| `clippy::separated_literal_suffix` | 48 | 0 | 0 | parity |
| `clippy::serde_api_misuse` | 5 | 0 | 0 | parity |
| `clippy::should_panic_without_expect` | 8 | 0 | 0 | parity |
| `clippy::similar_names` | 31 | 0 | 0 | parity |
| `clippy::single_char_lifetime_names` | 393 | 0 | 0 | parity |
| `clippy::single_component_path_imports` | 8 | 0 | 0 | parity |
| `clippy::single_element_loop` | 29 | 0 | 0 | parity |
| `clippy::some_filter` | 30 | 0 | 0 | parity |
| `clippy::string_slice` | 20 | 0 | 0 | parity |
| `clippy::struct_excessive_bools` | 8 | 0 | 0 | parity |
| `clippy::struct_field_names` | 11 | 0 | 0 | parity |
| `clippy::suspicious_arithmetic_impl` | 15 | 0 | 0 | parity |
| `clippy::suspicious_assignment_formatting` | 7 | 0 | 0 | parity |
| `clippy::suspicious_doc_comments` | 11 | 0 | 0 | parity |
| `clippy::suspicious_else_formatting` | 7 | 0 | 0 | parity |
| `clippy::suspicious_op_assign_impl` | 12 | 0 | 0 | parity |
| `clippy::suspicious_open_options` | 3 | 0 | 0 | parity |
| `clippy::suspicious_unary_op_formatting` | 9 | 0 | 0 | parity |
| `clippy::tabs_in_doc_comments` | 10 | 0 | 0 | parity |
| `clippy::test_attr_in_doctest` | 8 | 0 | 0 | parity |
| `clippy::to_string_trait_impl` | 7 | 0 | 0 | parity |
| `clippy::todo` | 6 | 0 | 0 | parity |
| `clippy::too_many_arguments` | 2 | 0 | 0 | parity |
| `clippy::too_many_lines` | 21 | 0 | 0 | parity |
| `clippy::toplevel_ref_arg` | 13 | 0 | 0 | parity |
| `clippy::type_complexity` | 14 | 0 | 0 | parity |
| `clippy::undocumented_unsafe_blocks` | 81 | 0 | 3 |  |
| `clippy::unicode_not_nfc` | 16 | 0 | 0 | parity |
| `clippy::unimplemented` | 13 | 0 | 0 | parity |
| `clippy::unnecessary_clippy_cfg` | 14 | 0 | 0 | parity |
| `clippy::unnecessary_literal_bound` | 19 | 0 | 0 | parity |
| `clippy::unnecessary_self_imports` | 11 | 0 | 0 | parity |
| `clippy::unneeded_field_pattern` | 23 | 0 | 0 | parity |
| `clippy::unneeded_struct_pattern` | 0 | 0 | 23 |  |
| `clippy::unneeded_wildcard_pattern` | 14 | 0 | 0 | parity |
| `clippy::unnested_or_patterns` | 42 | 0 | 0 | parity |
| `clippy::unreachable` | 18 | 0 | 0 | parity |
| `clippy::unreadable_literal` | 44 | 0 | 0 | parity |
| `clippy::unsafe_removed_from_name` | 6 | 0 | 0 | parity |
| `clippy::unseparated_literal_suffix` | 102 | 0 | 0 | parity |
| `clippy::unused_async` | 36 | 0 | 0 | parity |
| `clippy::unused_async_trait_impl` | 5 | 0 | 0 | parity |
| `clippy::unused_self` | 71 | 0 | 1 |  |
| `clippy::unused_unit` | 52 | 0 | 0 | parity |
| `clippy::unusual_byte_groupings` | 8 | 0 | 0 | parity |
| `clippy::unwrap_used` | 66 | 0 | 0 | parity |
| `clippy::upper_case_acronyms` | 22 | 0 | 0 | parity |
| `clippy::useless_attribute` | 20 | 0 | 0 | parity |
| `clippy::useless_concat` | 30 | 0 | 0 | parity |
| `clippy::verbose_bit_mask` | 24 | 0 | 0 | parity |
| `clippy::wildcard_imports` | 15 | 0 | 11 |  |
| `clippy::write_literal` | 78 | 0 | 0 | parity |
| `clippy::write_with_newline` | 29 | 0 | 0 | parity |
| `clippy::writeln_empty_string` | 14 | 0 | 0 | parity |
| `clippy::zero_prefixed_literal` | 22 | 0 | 0 | parity |
| `clippy::zero_ptr` | 31 | 0 | 0 | parity |
| `unsafe_code` | 27 | 0 | 0 | parity |
| **all** | **7300** | **0** | **101** | |

Of the 101 findings that only clippy gives, 71 are of `manual_map` (48) and `unneeded_struct_pattern` (23), which only `--types` answers, and 2 of
`let_and_return` and `match_as_ref`, which nagz doesn't port. Six are under a `cfg(unix)` or in a `cfg_attr` of one (`allow_attributes` 2,
`allow_attributes_without_reason` 3 and `pub_use` 1). The two of `print_stdout` are of a `use std::println as say` in a crate where another file has a
`macro_rules!`, which may give the name. 19 are the misses of batch 1 of #61 (`undocumented_unsafe_blocks` 3 and `unused_self` 1, below) and of
batch 12 (`enum_glob_use` 4 and `wildcard_imports` 11: a glob of another file, or one a file can't tell is of its own module,
which `Lint::gap` says), and one is an `indexing_slicing` in the arguments of a macro of the file's: what type a value has, an expansion doesn't say.
Until #109 there were 32 more, in the bodies and the arguments of the fixtures' own macros.

Those lints were also compared with clippy on this repository, on tinkworks/mek, pgmig, ci-setup, one-unit and tot at
main (2026-12-20, with each one's own `clippy.toml` and CI arguments, `--force-warn` as well as `-W`), and on 212 crates of
crates.io (a lock of 240, 28 of which clippy didn't build here), as crates of their own with `--lib --bins` and, where it
built, `--tests`, and `--force-warn` of the 15: of 75,143 findings of clippy's on the crates, 74,342 are nagz's too. The 801
that only clippy gives are in the arguments of a macro that isn't std's (430), in a `macro_rules!` body that is called (152),
in a `cfg_attr(feature = ..)` or a function whose body starts with a macro of the crate's (215), and in a module directory
called `vendor` (4, which nagz has given since #64). The findings only nagz gives are in files that clippy didn't build (this target, a feature) or in
code under a `cfg`, a test that didn't build here included; the repositories gave 6 of them (3 in `tot`'s nested workspace,
#49, 3 under `cfg(feature = ..)` in mek) and mek 2 clippy-only: a string in `json!` and one in a `for` of a `#[tokio::test]`.

Time, `nagz ~/.cargo/registry/src` (23,758 files, 4 threads, no cache, release build, 4 vCPU Intel Xeon @ 2.20GHz, 2026-12-20,
four runs each, `total_ms` on stderr): 24.8 to 28.3 s at the base (the branch of #40), 26.3 to 29.6 s with these lints off
(they are off by default), 32.0 to 34.6 s with the 15 on (`-W clippy::..` for each).

`lint_groups_priority` and the lints of `src/cargo_metadata.rs` read a `Cargo.toml` fixture (`fixtures/seeded/*.toml.txt`, marks `#~ lint`).

The seven lints that keep code from panicking (#103: `expect_used`, `panic`, `unreachable`, `unimplemented`,
`panic_in_result_fn`, `indexing_slicing` and `string_slice`) were compared with clippy on 27 crates of crates.io, each with
`--lib`, its default features and `--force-warn` (2026-12-23, Apple M3 Max). Outside `#[cfg(test)]` modules, all that nagz gave
and clippy didn't is code that this build leaves out: under a `cfg` that is off, a `#[test]`, or an argument that a macro drops.
An index or a slice is reported only where the type of what it is into is written, so nagz gives 1,704 of clippy's 2,746 `indexing_slicing`
and 109 of 160 `string_slice`; the rest wait for types that are inferred or are another file's. It gives 227 of 246 `expect_used`
(the others have a constant as the message and a receiver whose type isn't written), 68 of 97 `panic_in_result_fn` (the others
return an alias of `Result` that another file defines, or are in a package that has an `assert!` of its own) and every `panic`, `unreachable` and `unimplemented`.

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
crate's `macro_rules!` that writes a `use` or a `mod`, anywhere in its arguments, or when the type of an `impl` isn't found,
or when names' rule (an item is exported unless it is proven hidden, which `missing_safety_doc` reads) exports it and a plain
reading, where a name under a `cfg` hides what a glob gives in every build, doesn't. That last one is then asked of clippy's builds
here, without `cfg(test)` and with it, as each has the names (`Names::reach_in`), unless `check-cfg-off` is set; what is still
unknown has no finding. `macro_metavars_in_unsafe`
came later (below), as it needs what the crate's own macros write.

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

The 11 lints of the third batch of #43 (`derive_ord_xor_partial_ord`, `derived_hash_with_manual_eq`, `from_over_into`,
`impl_hash_borrow_with_str_and_bytes`, `infallible_try_from`, `inherent_to_string`, `inherent_to_string_shadow_display`,
`manual_async_fn`, `must_use_unit`, `new_ret_no_self`, `self_named_constructors`) are in `src/syntax/impls/`.
`scoreboard/census.json` has them in tier `types`, since clippy asks the compiler for a type in each; what they ask is mostly
written in the head of an `impl` or in a signature, so they are ported as far as the file's own items and `use`s say what the
names there mean. An alias, but of the type that an `impl` is for or that `PartialEq` and `PartialOrd` are given there, an import that isn't std's, `impl Trait` in a result or an attribute that may be a macro is no
finding. `from_over_into` and `inherent_to_string` ask that the crate has no `impl<T> From<T>` or `Display` for the type: each
file's outline has those, and the crate's pass gives the finding if no file has one for a type of that name, no macro called
in the place of an item names it, and every file of the crate was found (`src/gated.rs`, `Gate::Lacks`). The outlines leave out what is
in bodies, where rustc takes an `impl` for a type outside too (`const _: () = { impl Display for S { .. } };`): each file of the crate that
names the type is parsed for them, and for the macros called there with the type's name, but std's (`src/syntax/impls/written.rs`). An `impl`
under a `cfg` takes the finding away in the builds that may have it: the one with `cfg(test)` and the one without it are asked apart, and so does a macro's call.
A `#[test]` function around either counts as a `cfg(test)`: rustc leaves it out of the other build.
`inherent_to_string_shadow_display` is the other way round (`Gate::Has`): it needs a `Display` that is sure to be the type's, beside it, in a body of the
file, or in another module, whose path to the type the crate's pass follows, through aliases too, in each build by itself. An `impl` for a type of another module, named by a path, an import, a glob or an
alias, waits for the crate too (`Gate::Elsewhere`): its pass finds the type in each build and reads the type's file for the `Display` beside it and for the derives
that may give one. So does one where a glob may give another `String`: not one of a module whose macros are the file's own and have no type and no `use` in them, nor in what they are given. Code under a `cfg` that
isn't known to be on here has no finding of theirs. Of the 115 lints that the census has on by default in the tiers `items` and
`syntax`, two aren't ported there: `manual_map` and `unneeded_struct_pattern`, which need `--types` (#55, "Types").

These were compared with clippy 1.100.1 on the crates of a local cargo registry (2026-12-23, Apple M3 Max, macOS) with
`scripts/offline_registry.py run --lints <the 11>`: the 80 crates of its 2,944 in which nagz has one of these findings at any level (175 findings), and
others picked at random from those with code that looks like one of them, 345 in all. 109 built offline (2,327 files read), 18 of the 80 among them. 19 findings
agree on line, column and message (15 `derived_hash_with_manual_eq`, 2 `from_over_into`, one each of `derive_ord_xor_partial_ord` and
`inherent_to_string_shadow_display`). nagz gives 4 that clippy doesn't: two in a `#[cfg(test)]` module of `lru`, whose tests
don't build without its dev-dependencies, and two in files that the build on macOS doesn't load (`instant`, `same-file`). clippy gives 3 that nagz
doesn't: a type that is itself called `Hash` (`blake3`), a result that is an imported type (`generator`), and code under a
feature that isn't a default (`managed`). The other 152 are in crates that don't build offline, the 95 of
`new_ret_no_self` among them: those of one version of each crate (104) were read by eye, not compared with clippy. Only the seeded fixtures
compare those lints with it. That run was before bodies were read for `impl`s; since then two of
the 175 are gone, both right (`from_over_into` in `termwiz`, for a type that a macro's call in an `impl` names).

`macro_metavars_in_unsafe`, the last of #43 that needs no type, looks at what a call of an exported macro writes, as clippy does, so a macro
that nothing in its crate calls has no finding. A file's outline has the `unsafe` blocks of its `macro_rules!` with a metavariable in
them. For a crate that has one, the files with that macro's name are parsed (`src/metavars.rs`), each call is matched against the macro's
rules and written out (`src/expansion/rules.rs`), and a walk over that says which arguments are only in an `unsafe` block of the macro's
(`src/metavars/walk.rs`). What clippy takes for an argument's place was tried on real clippy, not read off rustc: a `$x:ident` is never
one, `$a + $b` is one place when both are `tt`, a closure is a body of its own, and so is a constant in a type or a generic argument (`[u8; $x + 1]`), and an argument that is written outside of every statement
counts only when the call is a statement or a body's whole value. An argument that the macro hands to a macro that isn't std's isn't known,
and has no finding. `Lint::gap` has the rest. `warn-unsafe-macro-metavars-in-private-macros` is read.

It was compared with clippy 1.100.1 on 2026-12-24 (4 vCPU Intel Xeon @ 2.10GHz, Linux) with `scripts/registry.py compare DIR macro_metavars_in_unsafe`, on
crates of the 600 that `registry.py fetch DIR --count 600` gave. Of the 24 with an exported macro that a search of the text takes for a candidate, 22 were
compared: neither tool has a finding there. With `warn-unsafe-macro-metavars-in-private-macros` in each crate's `clippy.toml`, 60 of
the 65 with any such macro were compared: 9 findings agree, none is nagz's alone, and 27 are clippy's alone. Those read
were of macros that hand the argument to another macro, that have a second definition under a `cfg` or an attribute for a lint, or in a module that `cfg_if!` loads.

### Batch of #112: 12 lints of clippy's `restriction` group

`else_if_without_else`, `field_scoped_visibility_modifiers`, `partial_pub_fields`, `precedence_bits`, `pub_use`, `pub_with_shorthand`,
`pub_without_shorthand`, `separated_literal_suffix`, `single_char_lifetime_names`, `unnecessary_self_imports`, `unneeded_field_pattern`
and `unseparated_literal_suffix`, ported from clippy's source at its `rust-1.100.0` tag, in `src/syntax/restrictions.rs`
(`precedence_bits` beside `precedence`). What is written decides each of them. They are off, as clippy's are, until something turns
one on, and in preview.

**crates.io**: `python3 -I scripts/offline_registry.py run --nagz target/release/nagz --lints <the 12> --work DIR --target DIR --out
result.json -- <112 crates of a local cargo registry>` (2026-12-23, Apple M3 Max, clippy 1.100.1); 109 of them build offline. Both give 7,407
findings on the same line and column with the same message.

- nagz alone gives 7,226. The script puts 6,138 of them down to a `cfg` that is off, test code or a file that the build didn't read. The other 1,088
  are 1,084 in files of `tokio` and `hyper` in which clippy finds nothing at all (those two build here without their features, and
  macros of theirs such as `cfg_rt!` declare the files), and 4 in a `#[cfg(test)]` module of `tlx-eval`.
- clippy alone gives 139. They were read by their lines, about 20 with the code around them, and are of three kinds: what a macro writes or gets as its arguments, code under a `cfg` that the
  target decides, and code under a feature that isn't a default. `Lint::gap` says so.
- `pub_without_shorthand` has no finding in those crates and `unnecessary_self_imports` has one: only the fixtures speak for them.

**Time**, `scripts/speed.py table --reps 7 --threads 4` against main at 97730b1, same machine and day, load 4 to 6, findings the same: with the lints
off, simee's 1,833 files with no cache take 106.4 to 106.5 G instructions on 4 threads (+0.1%) and 2117 to 2121 ms, and tot's 73 files 2,285 to
2,283 M (-0.1%) and 63.0 to 62.3 ms. With the 12 on (`-W` each, 5,888 findings on simee), simee takes 1.0% more instructions than with them off
(`/usr/bin/time -l`, median of 5 runs, no cache, 4 threads).

### Second batch of #112: 11 lints on what is used and how it is written

`as_conversions`, `as_underscore`, `cfg_not_test`, `decimal_literal_representation`, `impl_trait_in_params`, `inline_trait_bounds`,
`question_mark_used`, `ref_patterns`, `semicolon_inside_block` and `semicolon_outside_block` of clippy's `restriction` group, and `unused_rounding`
of its `nursery`, ported from clippy's source at its `rust-1.100.0` tag, in `src/syntax/usages.rs`. Seven of them are late passes in clippy, but ask
for no type. They are off, as clippy's are, until something turns one on, and in preview. `-W clippy::nursery`, which was refused as a group of no ported lint, is taken now.

As clippy does, `as_conversions` leaves a cast alone whose text starts with `line!`, `column!` or `file!` or with a raw name (`r#type as u8`): clippy takes it
for what a proc macro makes. A `ref_patterns` that is on takes the places of `toplevel_ref_arg`, as before.

Fixtures, `python3 -I scripts/scoreboard.py fixtures --check` (2026-12-26, Linux, 4 vCPU, toolchain 1.100.1; 243 fixtures, with every lint on in each):

| lint | both | nagz only (false positives) | clippy only (false negatives) |
|---|--:|--:|--:|
| `clippy::as_conversions` | 246 | 0 | 3 |
| `clippy::as_underscore` | 6 | 0 | 0 |
| `clippy::cfg_not_test` | 20 | 0 | 0 |
| `clippy::decimal_literal_representation` | 24 | 0 | 0 |
| `clippy::impl_trait_in_params` | 26 | 0 | 0 |
| `clippy::inline_trait_bounds` | 89 | 0 | 0 |
| `clippy::question_mark_used` | 16 | 0 | 0 |
| `clippy::ref_patterns` | 59 | 0 | 0 |
| `clippy::semicolon_inside_block` | 16 | 0 | 0 |
| `clippy::semicolon_outside_block` | 31 | 0 | 0 |
| `clippy::unused_rounding` | 9 | 0 | 0 |

The 3 `as_conversions` that only clippy gives are in the text of a `macro_rules!`, or in an argument that one is given.

**crates.io**: `python3 -I scripts/offline_registry.py run --nagz target/release/nagz --lints <the 11> --work DIR --target DIR --out result.json --
<170 crates of a local cargo registry, picked at random>` (2026-12-26, Linux, 4 vCPU, clippy 1.100.1); 81 of them build offline. Both give 2,711 findings on the same line
and column with the same message.

- nagz alone gives 1,564. The script puts 1,164 of them down to a `cfg` that is off, test code or a file that the build didn't read. The other 400 are
  in files of `tokio` in which clippy finds nothing at all: it builds here without its features, and macros of its own declare the files.
- clippy alone gives 379: what a macro writes or gets as its arguments (an attribute macro too, `#[pinned_drop]`), code under a `cfg` that the target, a build script or a feature that isn't a default
  decides, and one file that nagz names by its path without `..`. `Lint::gap` has the first two.
- `unused_rounding` has no finding there: only the fixtures speak for it.

**Time**, against main at 85e5e42 with the lints off (2026-12-26, 4 vCPU Intel Xeon @ 2.10GHz, 15 GB, Linux 6.18): waaagh's 89 files with no cache take 2,582 to 2,585 M instructions
on one thread (+0.1%, `valgrind --tool=cachegrind --cache-sim=no`), and `scripts/speed.py table --reps 9 --threads 4` finds no change in time on this repository's 645 files or on those 89 that it can
tell, and the same findings. In the speed record the meter `usages` has 9,824 allocations for the 11 lints.

### Third batch of #112: 9 lints on what a few constructs say

`as_pointer_underscore`, `empty_drop`, `empty_structs_with_brackets`, `map_err_ignore`, `missing_assert_message`, `redundant_test_prefix`,
`string_lit_chars_any`, `suspicious_xor_used_as_pow` and `tests_outside_test_module` of clippy's `restriction` group, ported from clippy's source at its
`rust-1.100.0` tag, in `src/syntax/constructs.rs`. All are late passes in clippy; what is written decides them, but for `map_err_ignore`, which is about a
`Result`: a receiver whose type the file doesn't show is taken for one, unless it is awaited after the call or comes from a method named `poll..`. They are off,
as clippy's are, until something turns one on, and in preview. With `--check-cfg-off` they look at code that the run is known to leave out too.

- `tests_outside_test_module` finds each test of an integration test's file, as clippy does: only a `#[cfg(test)]` with nothing more in the `cfg` is a test module's.
- `missing_assert_message` leaves tests alone, and `assert_eq!` and `assert_ne!` where the module imports them from `pretty_assertions`.
- An assertion that is a whole argument of `vec!`, `dbg!` or a macro that prints is left alone, as clippy does.

Fixtures, `python3 -I scripts/scoreboard.py fixtures --check` (2026-12-26, Linux, 4 vCPU, toolchain 1.100.1; 253 fixtures, with every lint on in each):

| lint | both | nagz only (false positives) | clippy only (false negatives) |
|---|--:|--:|--:|
| `clippy::as_pointer_underscore` | 11 | 0 | 0 |
| `clippy::empty_drop` | 9 | 0 | 0 |
| `clippy::empty_structs_with_brackets` | 12 | 0 | 0 |
| `clippy::map_err_ignore` | 9 | 0 | 0 |
| `clippy::missing_assert_message` | 178 | 0 | 3 |
| `clippy::redundant_test_prefix` | 8 | 0 | 0 |
| `clippy::string_lit_chars_any` | 9 | 0 | 0 |
| `clippy::suspicious_xor_used_as_pow` | 14 | 0 | 0 |
| `clippy::tests_outside_test_module` | 36 | 0 | 0 |

The 3 that only clippy gives are in the arguments of a macro of the fixture's own.

**crates.io**: `python3 -I scripts/offline_registry.py run --nagz target/release/nagz --lints <the 9> --work DIR --target DIR --out result.json --
<177 crates of a local cargo registry: 170 picked at random, and tokio, mio and others by name>` (2026-12-26, Linux, 4 vCPU, clippy 1.100.1); 85 of them build offline. Both give 523 findings on
the same line and column with the same message.

- nagz alone gives 2,521. The script puts 2,258 of them down to a `cfg` that is off, test code or a file that the build didn't read. The other 263 are 261 in
  `tokio`, which builds here without its features and whose own macros declare its files, and 2 in a file of `mio` that its `cfg_net!` leaves out.
- clippy alone gives 18, all read: code under a `cfg` that the target, a build script or a feature decides, and code in the text of a macro.
- `empty_drop`, `string_lit_chars_any` and `suspicious_xor_used_as_pow` have no finding there: only the fixtures and the property tests speak for them.

**Time**, against main at 477a3a0 with the lints off (2026-12-26, 4 vCPU Intel Xeon @ 2.30GHz, 16 GB, Linux 6.18): waaagh's 89 files with no cache take 2,588 to 2,590 M instructions on one
thread (+0.07%, `valgrind --tool=cachegrind --cache-sim=no`), and `scripts/speed.py table --reps 9 --threads 4` on this repository's 694 files and on those 89 finds no real difference in 15 of its 16
metrics and can't tell for one, with the same findings.

### Fourth batch of #112: 9 lints on calls that std has something else for

`big_endian_bytes`, `create_dir`, `host_endian_bytes`, `little_endian_bytes`, `map_with_unused_argument_over_ranges`, `try_err` and `use_debug` of clippy's
`restriction` group and `empty_enums` and `string_lit_as_bytes` of its `nursery`, ported from clippy's source at its `rust-1.100.0` tag, in `src/syntax/calls.rs`. All are
late passes in clippy; what is written decides them, but for the three on the order of bytes, which are about a number: a value whose type the file doesn't show is taken for
one, unless the file has a function of that name. They are off, as clippy's are, until something turns one on, and in preview. With `--check-cfg-off` they look at code that the run is known to leave out too.

- `use_debug` reads the format strings of `print!`, `write!` and their kin, as clippy does, and not those of `format!` and `panic!`. An `impl Debug` may have what it
  likes. `allow-print-in-tests` is for `print!` and its kin, and not for `write!`.
- `string_lit_as_bytes` leaves a string alone that a `match` looks at, which `dbg!` and `matches!` have too.

Fixtures, `python3 -I scripts/scoreboard.py fixtures --check` (2026-12-26, Linux, 4 vCPU, toolchain 1.100.1; 262 fixtures, with every lint on in each):

| lint | both | nagz only (false positives) | clippy only (false negatives) |
|---|--:|--:|--:|
| `clippy::big_endian_bytes` | 15 | 0 | 0 |
| `clippy::create_dir` | 9 | 0 | 0 |
| `clippy::empty_enums` | 8 | 0 | 0 |
| `clippy::host_endian_bytes` | 15 | 0 | 0 |
| `clippy::little_endian_bytes` | 15 | 0 | 0 |
| `clippy::map_with_unused_argument_over_ranges` | 10 | 0 | 0 |
| `clippy::string_lit_as_bytes` | 17 | 0 | 0 |
| `clippy::try_err` | 14 | 0 | 0 |
| `clippy::use_debug` | 57 | 0 | 1 |

The one that only clippy gives is in the arguments of a macro of the fixture's own.

**crates.io**: `python3 -I scripts/offline_registry.py run --nagz target/release/nagz --lints <the 9> --work DIR --target DIR --out result.json --
<170 crates of a local cargo registry, picked at random>` (2026-12-26, Linux, 4 vCPU, clippy 1.100.1); 83 of them build offline. Both give 109 findings on the same line and column with
the same message.

- nagz alone gives 70. The script puts 66 of them down to a `cfg` that is off, test code or a file that the build didn't read. The other 4 are false: `to_le_bytes` of a trait
  of `rand_core`'s own, on a value whose type its file doesn't show.
- clippy alone gives 42, all read: 39 in what a macro writes or gets as its arguments (`der`, `borsh`, `byteorder`, `rustc-stable-hash`), 2 in `bytemuck` under a `cfg` that the target decides, and one in a
  file of `libc` that nagz names by its path without `..`.
- `create_dir`, `string_lit_as_bytes` and `try_err` have no finding of both there: only the fixtures and the property tests speak for them.

**Time**, against main at e2a069f with the lints off (2026-12-26, 4 vCPU Intel Xeon @ 2.30GHz, 16 GB, Linux 6.18): waaagh's 89 files with no cache take 2,590 to 2,593 M instructions on one
thread (+0.11%, `valgrind --tool=cachegrind --cache-sim=no`). `scripts/speed.py table --reps 9 --threads 4` on this repository's 696 files and on those 89 finds no real difference in 9 of its 16
metrics and can't tell for 7, with the same findings.

### Fifth batch of #112: 8 lints on docs and on the layout of modules

`doc_include_without_cfg`, `doc_paragraphs_missing_punctuation`, `inline_modules`, `mod_module_files`, `self_named_module_files` and `unnecessary_safety_doc` of clippy's
`restriction` group and `doc_link_code` and `too_long_first_doc_paragraph` of its `nursery`, ported from clippy's source at its `rust-1.100.0` tag. They are off, as clippy's are,
until something turns one on, and in preview.

- The three of `src/syntax/docs/` that a file settles read what its other doc lints read. Docs that have an `include_str!` or another macro are left alone.
- `too_long_first_doc_paragraph` and `unnecessary_safety_doc` are about what the crate exports, or about all of it with `check-private-items`, so they wait for the crate's pass
  (`src/syntax/docs/exported.rs`). The docs in the file of a module are the module's.
- The three on modules need the file that each `mod` loads (`src/module_files.rs`). A module of tests is no `inline_modules`, and what a `#[path]` loads is left alone, as in clippy.
  A module where all three are allowed is passed over, by clippy too: that it is one of tests, or that a `#[path]` loads it, then doesn't count for what is in it (#275).

Fixtures, `python3 -I scripts/scoreboard.py fixtures --check` (2026-12-26, Linux, 4 vCPU, toolchain 1.100.1; 270 fixtures, with every lint on in each):

| lint | both | nagz only (false positives) | clippy only (false negatives) |
|---|--:|--:|--:|
| `clippy::doc_include_without_cfg` | 12 | 0 | 0 |
| `clippy::doc_link_code` | 15 | 0 | 0 |
| `clippy::doc_paragraphs_missing_punctuation` | 100 | 0 | 2 |
| `clippy::inline_modules` | 370 | 0 | 7 |
| `clippy::mod_module_files` | 6 | 0 | 0 |
| `clippy::self_named_module_files` | 13 | 0 | 2 |
| `clippy::too_long_first_doc_paragraph` | 25 | 0 | 0 |
| `clippy::unnecessary_safety_doc` | 15 | 0 | 0 |

Those that only clippy gives: the docs in a `Cargo.toml` that a fixture includes, modules in a function's body or in a macro's arguments, and files that a macro's `mod` loads.

**crates.io**: `python3 -I scripts/offline_registry.py run --nagz target/release/nagz --lints <the 8> --work DIR --target DIR --out result.json --
<90 crates of a local cargo registry, picked at random>` (2026-12-26, Linux, 4 vCPU, clippy 1.100.1); 51 of them build offline. Both give 424 findings on the same line and column with
the same message.

- nagz alone gave 898. The script puts 892 of them down to a `cfg` that is off, test code or a file that the build didn't read, and 5 more, in `portable-atomic`, are under a
  `cfg` of several lines that is off. The other was false: the docs in the file of a hidden module of `log`, which are left alone now.
- clippy alone gives 35: 33 in what a macro writes, gets as its arguments or loads (`libc` and `mio` choose their platform's files so, and `deranged` writes its docs), one in the README that `boxcar` includes,
  and one in a file of `libc` that nagz names by its path without `..`.
- `doc_link_code` has no finding there: only the fixtures and the property tests speak for it.

**Time**, against main at 84ad14e with the lints off (2026-12-26, 4 vCPU Intel Xeon @ 2.30GHz, 16 GB, Linux 6.18): waaagh's 89 files with no cache take 2,594 to 2,606 M instructions on one
thread (+0.45%, `valgrind --tool=cachegrind --cache-sim=no`): the outline of a file has what its long docs may be reported for, whatever is on. `scripts/speed.py table --reps 9 --threads 4` on this repository's
697 files and on those 89 finds no real difference in 8 of its 16 metrics and can't tell for 8, with the same findings.

### Sixth batch of #112: 8 lints on shadowing, short names and more

`definition_in_module_root`, `let_underscore_untyped`, `min_ident_chars`, `rc_buffer`, `rc_mutex`, `shadow_reuse`, `shadow_same` and `shadow_unrelated` of clippy's `restriction` group,
ported from clippy's source at its `rust-1.100.0` tag. They are off, as clippy's are, until something turns one on, and in preview.

- The three `shadow_*` walk each body that may bind a name twice, with its scopes and what each name in it means (`src/syntax/shadowing.rs`). The arguments of std's macros are
  read as code. Those of another macro aren't: where the value of a binding has the name of the one around it in such arguments alone, nothing is said.
- `min_ident_chars` leaves a name of a trait's alone in its `impl`s, as clippy does. A parameter there that has another name than the trait's is found where the trait is in the
  file or is one of std's that `src/syntax/naming.rs` lists. `min-ident-chars-threshold`, `allowed-idents-below-min-chars` and `min-ident-chars-lint-trait-impl` are read.
- `let_underscore_untyped` leaves a value alone whose type can't be written (a closure's, a future's), as far as the file shows it, and a macro's value.
- `rc_buffer` and `rc_mutex` are found with `box_collection` (`src/signatures.rs`), and leave alone what the crate exports as it does.
- `definition_in_module_root` reads each `mod.rs` that the crate loads again, and only when it is on (`src/module_files.rs`).

Fixtures, `python3 -I scripts/scoreboard.py fixtures --check` (2026-12-26, Linux, 4 vCPU, toolchain 1.100.1; 278 fixtures, with every lint on in each):

| lint | both | nagz only (false positives) | clippy only (false negatives) |
|---|--:|--:|--:|
| `clippy::definition_in_module_root` | 15 | 0 | 0 |
| `clippy::let_underscore_untyped` | 822 | 0 | 140 |
| `clippy::min_ident_chars` | 3205 | 0 | 39 |
| `clippy::rc_buffer` | 17 | 0 | 0 |
| `clippy::rc_mutex` | 10 | 0 | 0 |
| `clippy::shadow_reuse` | 40 | 0 | 0 |
| `clippy::shadow_same` | 26 | 0 | 0 |
| `clippy::shadow_unrelated` | 424 | 0 | 0 |

Those that only clippy gives are, for `let_underscore_untyped`, nearly all the value of a macro of the fixture's own, or of a `Some` that the fixture gives another meaning; and for `min_ident_chars`
names that a macro writes or gets, names under a `cfg` that nagz can't tell of, and a parameter in the `impl`s of serde's `Visitor`.

**crates.io**: `python3 -I scripts/offline_registry.py run --nagz target/debug/nagz --lints <the 8> --work DIR --target DIR --out result.json --
<102 crates of a local cargo registry, picked at random, in three runs side by side>` (2026-12-26, Linux, 4 vCPU, clippy 1.100.1); 56 of them build offline. Both give 2,796 findings on the same line and
column with the same message.

- nagz alone gives 1,574. The script puts 1,565 of them down to a `cfg` that is off, test code or a file that the build didn't read. The other 9 are in files of `mio` in which clippy finds nothing at all:
  its own `cfg_net!` and the like leave them out here.
- clippy alone gives 140. Up to two of each lint in each file were read: what a macro writes, gets as its arguments or loads (`portable-atomic`, `serde_core`, `bitflags`, and `parse_macro_input!(a as T)` for
  `shadow_reuse`), code under a `cfg` that the target decides, parameters in an `impl` of a trait of another file (`GlobalAlloc`, serde's `Visitor`), and one `map` on a value that isn't seen to be a `Result`.
- `rc_buffer` and `rc_mutex` have no finding there: only the fixtures and the property tests speak for them.

**Time**, against main at 14396ea with the lints off (2026-12-26, 4 vCPU Intel Xeon @ 2.10GHz, 16 GB, Linux 6.18): with no cache on one thread, waaagh's 89 files take 1,900 to 1,905 M instructions
(+0.27%) and this repository's 700 files 13,298 to 13,341 M (+0.32%, `valgrind --tool=cachegrind --cache-sim=no`). `scripts/speed.py table --reps 9 --threads 4` on the same files finds no real difference in 7 of its 16
metrics and can't tell for 9, on a noisy machine, with the same findings.

### Seventh batch of #112: 8 lints on paths, assembly and what a crate exports

`absolute_paths`, `exhaustive_enums`, `exhaustive_structs`, `inline_asm_x86_att_syntax`, `inline_asm_x86_intel_syntax` and `missing_inline_in_public_items` of clippy's `restriction` group,
`missing_errors_doc` of its `pedantic` and `suspicious_operation_groupings` of its `nursery`, ported from clippy's source at its `rust-1.100.0` tag. They are off, as clippy's are, until something
turns one on, and in preview.

- `exhaustive_enums`, `exhaustive_structs` and `missing_inline_in_public_items` are about nearly every `pub` item, so no run keeps candidates for them: a crate in which something turns one
  on has its files outlined once more, with those (`src/exported_items.rs`). A method of a trait is exported where the trait and the type are. A proc macro's functions are, to clippy, in its test build alone.
  A `non_exhaustive` or an `inline` in a `cfg_attr` counts in the builds where its predicate holds, and where that isn't known.
- `absolute_paths` (`src/syntax/absolute_paths.rs`) counts the names up to the first that is written as a type's. Clippy says nothing of a path to a type that has a lifetime which isn't written
  (`std::fmt::Formatter`). Std's types of that kind are listed, those of the crate are asked for in that second outline, and a path to a type of another crate without its parameters is left alone.
  `absolute-paths-max-segments` and `absolute-paths-allowed-crates` are read.
- `missing_errors_doc` is beside the other lints on docs of what is exported. A name that ends with `Result` is followed through the crate's aliases, and one that leads out of the crate counts as std's when it is `Result`.
  The `main` of a program is a finding by its test build, where the harness's own is the entry point.
- `suspicious_operation_groupings` (`src/syntax/groupings.rs`) compares the names on both sides of each operation in a sequence, as clippy does. One with a macro's call in it is left alone.
- The two on assembly (`src/syntax/asm.rs`) have findings on x86 alone, as clippy's have, so their fixtures have none on another machine.

Fixtures, `python3 -I scripts/scoreboard.py fixtures --check` (2026-12-30, Linux, 4 vCPU, toolchain 1.100.1; 302 fixtures, with every lint on in each):

| lint | both | nagz only (false positives) | clippy only (false negatives) |
|---|--:|--:|--:|
| `clippy::absolute_paths` | 270 | 0 | 4 |
| `clippy::exhaustive_enums` | 64 | 0 | 3 |
| `clippy::exhaustive_structs` | 233 | 0 | 3 |
| `clippy::inline_asm_x86_att_syntax` | 8 | 0 | 0 |
| `clippy::inline_asm_x86_intel_syntax` | 13 | 0 | 0 |
| `clippy::missing_errors_doc` | 35 | 0 | 2 |
| `clippy::missing_inline_in_public_items` | 1292 | 0 | 10 |
| `clippy::suspicious_operation_groupings` | 14 | 0 | 0 |

Those that only clippy gives are items that a macro writes, or that a macro's `pub use` may export, an `impl` in a body, functions under an attribute that may be a macro, and paths in the arguments of a macro that isn't std's.

**crates.io**: `python3 -I scripts/offline_registry.py run --nagz target/debug/nagz --lints <the 8> --work DIR --target DIR --out result.json --
<105 crates of a local cargo registry, picked at random, in three runs side by side>` (2026-12-26, Linux, 4 vCPU, clippy 1.100.1); 56 of them build offline. Both give 2,785 findings on the same line and
column with the same message.

- nagz alone gives 981. The script puts 968 of them down to a `cfg` that is off, test code or a file that the build didn't read. The other 13 are in `dirs-sys`, in modules under a `cfg` for another system.
- clippy alone gives 179. Up to two of each lint in each file were read: what a macro writes or gets as its arguments, code under a `cfg` that a feature, the target or a build script decides, docs that a
  `cfg_attr` gives, and paths to types of other crates.
- `inline_asm_x86_att_syntax` and `suspicious_operation_groupings` have no finding there: only the fixtures and the property tests speak for them.

**Time**, against main at 8980991 with the lints off (2026-12-26, 4 vCPU Intel Xeon @ 2.60GHz, 16 GB, Linux 6.18): with no cache on one thread, waaagh's 89 files take 2,607 to 2,620 M instructions
(+0.50%) and this repository's 702 files 13,539 to 13,614 M (+0.55%, `valgrind --tool=cachegrind --cache-sim=no`). `scripts/speed.py table --reps 9 --threads 4` on the same files finds no metric of time slower, but can't tell
for most of them on this noisy machine; the most memory held rises by 0.5 to 1.1 MB in three of its eight runs (2% to 6%, from 14.5 to 15.4 MB at the most). The findings are the same.

### Eighth batch of #112: 8 lints on values that say little and the names of traits

`empty_enum_variants_with_brackets`, `error_impl_error`, `if_then_some_else_none`, `infinite_loop`, `renamed_function_params` and `unused_result_ok` of clippy's `restriction` group, and
`iter_on_empty_collections` and `iter_on_single_items` of its `nursery`, ported from clippy's source at its `rust-1.100.0` tag. They are off, as clippy's are, until something turns one on, and in preview.

- `infinite_loop` (`src/syntax/values.rs`) is clippy's walk over a loop's body: a `break` of an outer loop from a loop in this one doesn't end it, and a `continue` of an outer loop does. A function that returns `!`
  is known when it is in the file, has the name of one of std's, or is one of std's or `libc`'s (`abort`, `exit`) that a `use` gives another name, by a path through the modules that the file writes out too. Where a `cfg` leaves what ends the loop out of one of the two builds, with `cfg(test)` or without it, the loop is found in that one. What neither build has ends nothing and leaves no block of an `if_then_some_else_none`, unless `check-cfg-off` is set. A loop, or the block of an `if_then_some_else_none`, that calls a macro which is neither std's nor one that logs is left alone.
  A loop that a macro's call gives whole goes by the function, the closure or the `async` block around the call, or around what the call is given to in the definition. One that a definition has a part in, a `$b:block` among them, is none to clippy.
- `if_then_some_else_none` says `then` or `then_some` as clippy does by what is written. Where only a type decides that, the message may have the other word.
- `iter_on_*` leave an iterator alone whose type is set by what is around it: an argument of a function, a branch, what is returned.
- `renamed_function_params` (`src/syntax/trait_names.rs`) knows the traits of the file and std's stable ones (`src/syntax/params-of-std.txt`, read off the source of std 1.100.1). `allow-renamed-params-for` is read.
- `error_impl_error` looks for the `impl` beside the type and for a `derive` of `Error` or `Snafu`, and knows the errors of std's that an alias may be for.
- `empty_enum_variants_with_brackets` is in `src/syntax/constructs.rs`, beside the one for structs. A variant with `()` is reported only where no other file can take it as a function.

Fixtures, `python3 -I scripts/scoreboard.py fixtures --check` (2026-12-30, Linux, 4 vCPU, toolchain 1.100.1; 313 fixtures, with every lint on in each):

| lint | both | nagz only (false positives) | clippy only (false negatives) |
|---|--:|--:|--:|
| `clippy::empty_enum_variants_with_brackets` | 12 | 0 | 0 |
| `clippy::error_impl_error` | 7 | 0 | 0 |
| `clippy::if_then_some_else_none` | 36 | 0 | 0 |
| `clippy::infinite_loop` | 47 | 0 | 0 |
| `clippy::iter_on_empty_collections` | 11 | 0 | 0 |
| `clippy::iter_on_single_items` | 36 | 0 | 0 |
| `clippy::renamed_function_params` | 71 | 0 | 10 |
| `clippy::unused_result_ok` | 13 | 0 | 0 |

Of the 10 that only clippy gives, 9 are `expecting` of serde's `Visitor`, a trait of another crate, and one is a `Hash` that the file doesn't show to be std's.

**crates.io**: `python3 -I scripts/offline_registry.py run --nagz target/release/nagz --lints <the 8> --work DIR --target DIR --out result.json <105 crates of a local cargo registry, picked at random>`
(2026-12-30, Linux, 4 vCPU, clippy 1.100.1); 55 of them build offline. Both give 81 findings on the same line and column with the same message.

- nagz alone gives 19: 11 in files that the build didn't read, and 8 in test code or under a `cfg` that this build had off (`windows`, and the features `parallel` and `zeroize`, whose crates weren't there).
- clippy alone gives 6: 5 in `impl`s of a trait of another file (`der`), and one where the crate's own macro is called in the block (`bytemuck`).
- `empty_enum_variants_with_brackets`, `infinite_loop` and `unused_result_ok` have no finding of both there: only the fixtures and the property tests speak for them.

**Time**, against main at 038b00a with the lints off (2026-12-30, 4 vCPU Intel Xeon @ 2.30GHz, 16 GB, Linux 6.18): with no cache on one thread, waaagh takes 4,450 to 4,454 M instructions (+0.07%) and this
repository 15,020 to 15,028 M (+0.06%, `valgrind --tool=cachegrind --cache-sim=no`). `scripts/speed.py table --reps 7 --threads 4` on this repository and on the crate `cc` 1.2.30 finds no metric slower, no real difference
for 6, and can't tell for 10 on this noisy machine. The findings are the same.

### Ninth batch of #112: 8 lints on bounds, on what the next statement changes and on `unwrap`

`fallible_impl_from`, `path_buf_push_overwrite`, `trait_duplication_in_bounds`, `type_repetition_in_bounds` and `useless_let_if_seq` of clippy's `nursery`, `pathbuf_init_then_push` and
`unwrap_in_result` of its `restriction` group and `format_push_string` of `pedantic`, ported from clippy's source at its `rust-1.100.0` tag. They are off, as clippy's are, until something turns one on, and in preview.

- The two on bounds (`src/syntax/bounds.rs`) compare traits by what they name, so `Clone + std::clone::Clone` is one trait twice, and types by how they are written, as clippy does: `String` and `std::string::String`
  are two. A lifetime that isn't written, or that a `for<'a>` gives, is none but itself: `Fn(&u8) + Fn(&u8)` is no repetition. `max-trait-bounds` is read.
- `useless_let_if_seq` (`src/syntax/pushes.rs`) leaves a value alone that has a cell in it, by the type that is written, by what makes it (`Cell::new(1)`) or by the type of the parameter that it is. Clippy asks rustc.
- `pathbuf_init_then_push` forgets a path once a block is in what makes it, as clippy does: also the one that `format!` writes, and `.await`.
- `pathbuf_init_then_push` and `path_buf_push_overwrite` need a `PathBuf`, and `src/syntax/options/ty.rs` now knows `Path` and `PathBuf` and what std's functions and methods make of them.
- `format_push_string` takes `push_str` and `+=` on something of an unknown type for a `String`'s, unless the file has a `push_str` or an `add_assign` of its own.
- `unwrap_in_result` (`src/syntax/panics/unwraps.rs`) reports only an `unwrap` or `expect` of what is known for the type that the function returns: by a written type, or by the name of a method of std's (`next`, `parse`).
  `fallible_impl_from` needs less, since either type counts for it.
- `useless_let_if_seq` and `type_repetition_in_bounds` have findings in what a file's own macros write too (`Lint::within`): 19 and 44 in each way that `scripts/in_macros.py` has for them, and none that differs from clippy.

Fixtures, `python3 -I scripts/scoreboard.py fixtures --check` (2026-12-30, Linux, 4 vCPU, toolchain 1.100.1; 316 fixture files, with every lint on in each):

| lint | both | nagz only (false positives) | clippy only (false negatives) |
|---|--:|--:|--:|
| `clippy::fallible_impl_from` | 7 | 0 | 0 |
| `clippy::format_push_string` | 21 | 0 | 0 |
| `clippy::path_buf_push_overwrite` | 12 | 0 | 0 |
| `clippy::pathbuf_init_then_push` | 27 | 0 | 0 |
| `clippy::trait_duplication_in_bounds` | 38 | 0 | 0 |
| `clippy::type_repetition_in_bounds` | 44 | 0 | 0 |
| `clippy::unwrap_in_result` | 59 | 0 | 1 |
| `clippy::useless_let_if_seq` | 20 | 0 | 0 |

**crates.io**: `python3 -I scripts/offline_registry.py run --nagz target/release/nagz --lints <the 8> --work DIR --target DIR --out result.json <105 crates of a local cargo registry, picked at random>`
(2026-12-30, Linux, 4 vCPU, clippy 1.100.1); 51 of them build offline. Both give 18 findings on the same line and column with the same message.

- nagz alone gives 27: 21 in files that the build didn't read, 2 in test code and 4 under a `cfg` that this build had off.
- clippy alone gives none.
- `path_buf_push_overwrite` has no finding there and `pathbuf_init_then_push` none of both: for those only the fixtures and the property tests speak. Of the others there are 1 to 8, which is few.

**Time**, against main at 6412a44 with the lints off (2026-12-30, 4 vCPU Intel Xeon @ 2.10GHz, 16 GB, Linux 6.18): with no cache on one thread, waaagh takes 2,921 to 2,923 M instructions (+0.06%) and this
repository at 0f82860 15,524 to 15,539 M (+0.09%, `valgrind --tool=cachegrind --cache-sim=no`). `scripts/speed.py table --reps 9 --threads 4` on this repository and on the crate `cc` 1.15.0 finds no metric slower, no real
difference for 5, and can't tell for 11 on this noisy machine. The findings are the same.

### Tenth batch of #112: 8 lints on what ends a body, on layouts and on values of std's

`default_union_representation`, `filetype_is_file`, `implicit_return`, `mutex_atomic`, `mutex_integer` and `verbose_file_reads` of clippy's `restriction` group, and `debug_assert_with_mut_call` and
`trailing_empty_array` of its `nursery`, ported from clippy's source at 1.100.1. They are off, as clippy's are, until something turns one on, and in preview.

- `implicit_return` (`src/syntax/tails.rs`) looks at functions, closures and `async` blocks. Clippy leaves a body of type `()` or `!` alone. A function says that where it is written, but for an `async` one, which gives a
  future to clippy: `async fn f() { g() }` is reported. A closure doesn't say it, so nagz reports one only where the value is written as something else than `()`, or where a method such as `map` or `filter` is given the closure.
- A closure whose whole body is a call of a macro or a range has no finding (`|x| format!("{x}")`, `|i| i..i + 1`), as with clippy, and one in braces has.
- Where a body ends in a call of one of the crate's own `macro_rules!` (#42), the value is what that writes. Clippy has the finding where the call has an argument that is all of the value (`m!(a + 1)` by `$e`), and at the call where the
  definition has a part in it (`{ $e }`, `$e + 1`, a `$name`, a `$b:block`). `fixtures/seeded/implicit_return_in_macros.rs.txt` has 55 such functions, with clippy's places.
- `debug_assert_with_mut_call` (`src/syntax/assertions.rs`) reports the expression that clippy's walk went into last before the `&mut`, which for `a(1, &mut b)` is the `1`.
- `default_union_representation` (`src/syntax/layouts.rs`) doesn't count the fields that take no space, among them the file's own structs without any and its aliases of such a type. `[T; 0]` counts: rustc gives no layout for it.
- `mutex_atomic` and `mutex_integer` (`src/syntax/std_values.rs`) take a number that doesn't say its type for an `i32`.
- `filetype_is_file` reports `assert!(a.is_file())` as a denial, at the `assert!`, since that writes a `!` before it. For `debug_assert!(a.is_file())` clippy names a line of std's own file, and nagz says nothing.
- `implicit_return` and `trailing_empty_array` have findings in what a file's own macros write, and `default_union_representation` in what those are given (`Lint::within`). `scripts/in_macros.py` finds nothing there that nagz alone reports.

Fixtures, `python3 -I scripts/scoreboard.py fixtures --check` (2026-12-30, Linux, 4 vCPU, toolchain 1.100.1; 334 fixture files, with every lint on in each):

| lint | both | nagz only (false positives) | clippy only (false negatives) |
|---|--:|--:|--:|
| `clippy::debug_assert_with_mut_call` | 31 | 0 | 0 |
| `clippy::default_union_representation` | 15 | 0 | 0 |
| `clippy::filetype_is_file` | 22 | 0 | 0 |
| `clippy::implicit_return` | 1,496 | 0 | 10 |
| `clippy::mutex_atomic` | 19 | 0 | 0 |
| `clippy::mutex_integer` | 15 | 0 | 0 |
| `clippy::trailing_empty_array` | 12 | 0 | 0 |
| `clippy::verbose_file_reads` | 11 | 0 | 0 |

The 10 of `implicit_return` were bodies that a macro writes, or that end in one that isn't known to give a value (6; since #42 it is 1,594 in both and 8 that clippy alone gives, by the same command on 2026-12-31), functions under an attribute that is a macro, where clippy reports the attribute (3), and a closure that ends in a method whose name the file has too (1).

**crates.io**: `python3 -I scripts/offline_registry.py run --nagz target/release/nagz --lints <the 8> --work DIR --target DIR --out result.json`, then `table`, on the 183 crates of a local cargo registry
(2026-12-30, Linux, 4 vCPU, clippy 1.100.1); 101 of them build offline.

| lint | both | nagz only: `cfg` off | nagz only: test code | nagz only: file not read | nagz only: unexplained | clippy only |
|---|--:|--:|--:|--:|--:|--:|
| `default_union_representation` | 1 | 1 | 0 | 0 | 0 | 1 |
| `filetype_is_file` | 15 | 0 | 0 | 0 | 0 | 0 |
| `implicit_return` | 15,021 | 1,969 | 1,121 | 1,854 | 123 | 1,356 |
| `mutex_integer` | 1 | 0 | 0 | 0 | 0 | 0 |

- Of the 123 that `table` doesn't explain, 2 are false positives: winnow's `complete`, whose return type is an associated type that is `()`. The others are code that the build left out in a way that `table` doesn't see: mio's modules
  in a macro that has the `cfg`, the macros of `bitflags` and `intrusive-collections` that only such code or tests call, and one function of `fst` for another pointer width.
- What clippy alone gives was read in a sample of 60: closures that end in a call that says nothing of its type, what macros write or are given, and code under a `cfg` of the target.
- The other four lints have no finding there: for those only the fixtures and the property tests speak.

**Time**, against main at 34af84d with the lints off (2026-12-30, 4 vCPU Intel Xeon @ 2.30GHz, 16 GB, Linux 6.18): with no cache on one thread, waaagh at a127110 takes 4,422 to 4,426 M instructions (+0.08%,
`valgrind --tool=cachegrind --cache-sim=no`). `scripts/speed.py table --reps 7 --threads 4` on this repository and on the crate `cc` 1.15.0 finds no metric slower, no real difference for 13, and can't tell for 3. The findings are the same.

### Eleventh batch of #112: 9 lints that ask for the type of a value

`clone_on_ref_ptr`, `deref_by_slicing`, `get_unwrap`, `mem_forget`, `rest_pat_in_fully_bound_structs`, `str_to_string` and `string_add` of clippy's `restriction` group, `while_float` of its `nursery`,
and `string_add_assign` of `pedantic`, which is of #61 and decides what `string_add` says. All are in `src/syntax/typed.rs`, ported from clippy's source at 1.100.0. They are off, as clippy's are, until something turns one on, and in preview.

- **The types** are read where they are written (`src/syntax/options/ty.rs`). These lints ask with `Cx::exact`, which tells an `f32` from an integer, an `Rc` from a `Box` and a `HashMap` from a `BTreeMap`, and knows what std's own
  `new`s, `format!`, `vec!` and more of its methods give. The other lints have the answers that they had, but for `string_slice`: it asks so too where it knew no type, so `&a[1..]` of a `let a = format!("b")` is found.
- `get_unwrap` says nothing of an array itself, of a `HashMap` behind a reference, or of a slice that a method gives (`self.all().get(0).unwrap()`), as clippy doesn't.
- `deref_by_slicing` finds `&a[..]` of a `&[u8]` only where a `&mut` is made of it; the others are `redundant_slicing`, which isn't ported.
- `mem_forget` says whether the type itself has a `Drop` or something in it. A parameter without a bound that may ask for a `Copy` counts as one that has something, as it does to rustc.
  That of another item, as in a field of a generic struct or in what a generic function gives, is not known, and has no finding.
- `str_to_string` also finds the closure's parameter in `a.lines().map(|l| l.to_string())`, and `ToString::to_string` there.
- `while_float` takes what is compared with a float for one, where its type isn't known.
- `a = a + "b"` is one of `string_add_assign` where that is on at the sum, and else of `string_add`, as in clippy. In a macro's arguments it is the first wherever the file or its configuration turns that on.

Fixtures, `python3 -I scripts/scoreboard.py fixtures --check` (2026-12-31, Linux, 4 vCPU, toolchain 1.100.1; with every lint on in each):

| lint | both | nagz only (false positives) | clippy only (false negatives) |
|---|--:|--:|--:|
| `clippy::clone_on_ref_ptr` | 25 | 0 | 0 |
| `clippy::deref_by_slicing` | 26 | 0 | 0 |
| `clippy::get_unwrap` | 26 | 0 | 0 |
| `clippy::mem_forget` | 26 | 0 | 0 |
| `clippy::rest_pat_in_fully_bound_structs` | 12 | 0 | 0 |
| `clippy::str_to_string` | 41 | 0 | 0 |
| `clippy::string_add` | 20 | 0 | 0 |
| `clippy::string_add_assign` | 9 | 0 | 0 |
| `clippy::while_float` | 18 | 0 | 0 |

**crates.io**: `python3 -I scripts/offline_registry.py run --nagz target/debug/nagz --lints <the 9> --work DIR --target DIR --out result.json`, then `table`, on the 531 crates of a local cargo registry
(2026-12-31, Linux, 4 vCPU, clippy 1.100.1); 267 of them build offline.

| lint | both | nagz only: `cfg` off | nagz only: test code | nagz only: file not read | nagz only: unexplained | clippy only |
|---|--:|--:|--:|--:|--:|--:|
| `clone_on_ref_ptr` | 40 | 5 | 103 | 131 | 3 | 4 |
| `deref_by_slicing` | 54 | 1 | 100 | 1 | 0 | 86 |
| `get_unwrap` | 4 | 0 | 0 | 0 | 0 | 0 |
| `mem_forget` | 80 | 0 | 1 | 17 | 8 | 18 |
| `rest_pat_in_fully_bound_structs` | 0 | 0 | 0 | 0 | 1 | 0 |
| `str_to_string` | 184 | 19 | 94 | 0 | 0 | 64 |
| `string_add` | 6 | 0 | 1 | 0 | 0 | 3 |
| `while_float` | 1 | 0 | 0 | 0 | 0 | 0 |

- The 12 that `table` doesn't explain are all in tokio 1.54.1, whose modules are in macros that have the `cfg`, and which was built without its features. With `--features rt,sync` clippy has 10 of them. The other 2 are in
  `src/io/util/mem.rs`, which needs the crate `bytes`, and weren't compared.
- **`deref_by_slicing`, `str_to_string` and `mem_forget` miss much of what clippy finds there**: 86 of 140, 64 of 248 and 18 of 98. A sample of 45 of all that is missed has values of another crate's types or of another file's (`ThinVec`, `SmallVec`, a `Cow` in a
  tuple's pattern, a constant), what a pattern or a closure binds, and what is given to a macro that isn't std's.
- `string_add_assign` has no finding there: for that one only the fixtures and the property tests speak.
- This ran before `mem_forget` stopped taking a parameter of another item for one around the call, so its row may count findings that it no longer has.

**Time**, against main at 80ab63d with the lints off, but for `string_add_assign` where a workspace has `pedantic` on (2026-12-31, 4 vCPU Intel Xeon, 16 GB, Linux 6.18): with no cache on one thread, waaagh at a127110 takes 4,642 to 4,661 M
instructions (+0.40%, `valgrind --tool=cachegrind --cache-sim=no`). `scripts/speed.py table --reps 9 --threads 4` on this repository and on the crate `cc` 1.15.0 finds no metric slower, no real difference for 15, and can't tell for 1. The findings are the same.

### Twelfth batch of #112: 8 lints on arithmetic, casts and `drain`

`float_arithmetic`, `fn_to_numeric_cast_any`, `integer_division`, `integer_division_remainder_used`, `lossy_float_literal` and `modulo_arithmetic` of clippy's `restriction` group, `clear_with_drain` and `iter_with_drain` of its `nursery`.
All are in `src/syntax/arithmetic.rs`, ported from clippy's source at 1.100.0. They are off, as clippy's are, until something turns one on, and in preview.

- **The types** are read as for the eleventh batch, with `Cx::exact` of `src/syntax/options/ty.rs`. It knows now whether an integer can be negative, that a name is a function's, what a `for` over a range or a closure that a range is mapped with is given, and
  what a `HashSet` and a `BinaryHeap` are. What a `len`, a `capacity`, an `addr`, a `size_of` or an `as_secs` gives is taken for an unsigned integer, also of a type that isn't known: a guess, by the name.
- An operator has a finding only where the types of both sides are known. `a / 2` of an `a` that isn't may be a `Duration`'s.
- `float_arithmetic` has the outermost operator alone, and nothing in a constant. Where what is around an operator may be of floats, neither has a finding: clippy has one of the two, and nagz can't tell which.
- `modulo_arithmetic` folds literals, operators on them, the file's constants and `i32::MAX`, for `-5 % 2`. `allow-comparison-to-zero` in clippy.toml is read: `a % 2 == 0` has no finding unless it is `false`.
- `lossy_float_literal` takes a literal for an `f32` by its suffix, a cast, or the type of its `let` or constant. Any other has a finding only where an `f64` loses its value too.

Fixtures, `python3 -I scripts/scoreboard.py fixtures --check` (2026-12-31, Linux, 4 vCPU, toolchain 1.100.1; with every lint on in each):

| lint | both | nagz only (false positives) | clippy only (false negatives) |
|---|--:|--:|--:|
| `clippy::clear_with_drain` | 34 | 0 | 0 |
| `clippy::float_arithmetic` | 93 | 0 | 3 |
| `clippy::fn_to_numeric_cast_any` | 17 | 0 | 0 |
| `clippy::integer_division` | 97 | 0 | 0 |
| `clippy::integer_division_remainder_used` | 218 | 0 | 0 |
| `clippy::iter_with_drain` | 16 | 0 | 0 |
| `clippy::lossy_float_literal` | 22 | 0 | 0 |
| `clippy::modulo_arithmetic` | 57 | 0 | 0 |

The three of `float_arithmetic` are a `0.0 / 0.0` that a macro of the file writes or is given, and one whose sides are a block and an `if`.

**crates.io**: `python3 -I scripts/offline_registry.py run --nagz target/debug/nagz --lints <the 8> --work DIR --target DIR --out result.json`, then `table`, on the 183 crates of a local cargo registry
(2026-12-31, Linux, 4 vCPU, clippy 1.100.1); 101 of them build offline.

| lint | both | nagz only: `cfg` off | nagz only: test code | nagz only: file not read | nagz only: unexplained | clippy only |
|---|--:|--:|--:|--:|--:|--:|
| `float_arithmetic` | 12 | 0 | 0 | 0 | 0 | 4 |
| `fn_to_numeric_cast_any` | 2 | 0 | 0 | 0 | 0 | 0 |
| `integer_division` | 63 | 11 | 10 | 27 | 0 | 52 |
| `integer_division_remainder_used` | 118 | 15 | 14 | 52 | 0 | 119 |
| `iter_with_drain` | 1 | 0 | 0 | 0 | 0 | 0 |
| `modulo_arithmetic` | 1 | 0 | 2 | 0 | 0 | 4 |

- **`integer_division` and `integer_division_remainder_used` miss about half of what clippy finds there**: 52 of 115 and 119 of 237. Those read, 35 of the 119, have a constant of another file or of a trait on one side (`offset / BYTE`, `% V::BYTES`),
  a number that a method of another type gives, what the closure of a `retain` is given, or are in a macro.
- `clear_with_drain` and `lossy_float_literal` have no finding there, and the others but the two on integers have few: for those the fixtures and the property tests say more.

**Time**, against main at 1a929a3 with the lints off (2026-12-31, 4 vCPU Intel Xeon @ 2.10GHz, 16 GB, Linux 6.18): with no cache on one thread, waaagh at a127110 takes 4,467 to 4,468 M instructions (+0.01%,
`valgrind --tool=cachegrind --cache-sim=no`). `scripts/speed.py table --reps 7 --threads 4` on this repository and on the crate `cc` 1.15.0 finds no metric slower, no real difference for 7, and can't tell for 9: the machine was too noisy. The findings are the same.

### Thirteenth batch of #112: 7 lints on floats, hash tables and what is written the long way round

`iter_over_hash_type` and `return_and_then` of clippy's `restriction` group, `imprecise_flops`, `search_is_some`, `set_contains_or_insert`, `suboptimal_flops` and `unnecessary_struct_initialization` of its `nursery`.
The two on floats are in `src/syntax/flops.rs`, the others in `src/syntax/shortcuts.rs`, ported from clippy's source at 1.100.0. They are off, as clippy's are, until something turns one on, and in preview.

- **The types** are read as for the eleventh batch, with `Cx::exact` of `src/syntax/options/ty.rs`. It knows now what an iterator is, whether it is a hash table's own (`map.keys()`, and not `map.keys().rev()`), a `BTreeSet`, a `Range`, and whether a struct of the
  file is a `Copy`. What an `iter`, an `into_iter`, a `chars` or a `lines` gives is taken for an iterator, also of a type that isn't known: a guess, by the name.
- `suboptimal_flops` has a sum with a product (`a * b + c`) only where all three are known for floats. For `if a > 0 { a } else { -a }`, `a.ln() / b.ln()` and `a * PI / 180.0` it asks for no type, as clippy doesn't. In a `const fn` it goes by the `msrv`, and in
  a package that names `no_std` only the angles have a finding.
- `return_and_then` leaves an `and_then` alone that clippy's `bind_instead_of_map` or `unnecessary_lazy_evaluations` is for, one in the body of an `async fn`, and one on an `Option` of a reference (or of what isn't known) where the value may borrow from something that
  the statement drops.
- `set_contains_or_insert` stops at the first thing that may change the set, at a macro that names it, and at a new binding of a name that is asked for.
- `unnecessary_struct_initialization` finds `S { ..a }`, `S { a: b.a, b: b.b }` and `r.start..r.end`, which is a struct to clippy. Where a pointer is made of the struct, it has a finding only if the value itself would do there.

Fixtures, `python3 -I scripts/scoreboard.py fixtures --check` (2026-12-31, Linux, 4 vCPU, toolchain 1.100.1; with every lint on in each):

| lint | both | nagz only (false positives) | clippy only (false negatives) |
|---|--:|--:|--:|
| `clippy::imprecise_flops` | 31 | 0 | 0 |
| `clippy::iter_over_hash_type` | 37 | 0 | 0 |
| `clippy::return_and_then` | 33 | 0 | 0 |
| `clippy::search_is_some` | 43 | 0 | 0 |
| `clippy::set_contains_or_insert` | 18 | 0 | 1 |
| `clippy::suboptimal_flops` | 86 | 0 | 1 |
| `clippy::unnecessary_struct_initialization` | 26 | 0 | 0 |

The two that are missed are an `insert` in an `assert!`, and `a.powf(20_000_000.0)` of an `f64`, which has none for an `f32`.

**crates.io**: `python3 -I scripts/offline_registry.py run --nagz target/debug/nagz --lints <the 7> --work DIR --target DIR --out result.json`, then `table`, on the 317 crates of a local cargo registry
(2026-12-31, Linux, 4 vCPU, clippy 1.100.1); 168 of them build offline.

| lint | both | nagz only: `cfg` off | nagz only: test code | nagz only: file not read | nagz only: unexplained | clippy only |
|---|--:|--:|--:|--:|--:|--:|
| `iter_over_hash_type` | 7 | 1 | 0 | 4 | 0 | 3 |
| `return_and_then` | 15 | 3 | 0 | 0 | 1 | 14 |
| `set_contains_or_insert` | 0 | 2 | 0 | 0 | 0 | 0 |
| `suboptimal_flops` | 13 | 1 | 0 | 0 | 0 | 0 |
| `unnecessary_struct_initialization` | 4 | 0 | 0 | 0 | 0 | 12 |

- The one that `table` doesn't explain is in rustix 1.1.6, in a module that a feature turns on: with `--no-default-features --features std,time,event` clippy has it.
- Two false ones that earlier runs of this found are gone, and are in the fixtures: an `Option<&OsStr>` that a function gives for an `"a"`, which clippy takes for something that the statement drops, and `AstPtr { raw: self.raw }`, which
  makes an `AstPtr<U>` of an `AstPtr<N>`.
- **The 12 of `unnecessary_struct_initialization` that are missed** are all `r.start..`, `..r.end` and `..=r.end` in winnow's two versions. **`return_and_then` misses 14 of 29**: they have a value of another file's
  function or trait, or a closure's parameter. The 3 of `iter_over_hash_type` are in the arguments of a macro of the crate's own, and what a `mem::take` gives.
- On waaagh at a127110 (`--all-targets`) nagz has 7 of the 12 of `return_and_then` and 5 of the 15 of `suboptimal_flops`, and none that clippy hasn't: the others have a field or a function of another file.
- `imprecise_flops` and `search_is_some` have no finding there, and `set_contains_or_insert` has none that clippy could check: for those the fixtures and the property tests say more.

**Time**, against main at 936421c with the lints off (2026-12-31, 4 vCPU Intel Xeon @ 2.10GHz, 16 GB, Linux 6.18): with no cache on one thread, waaagh at a127110 takes 3,286 M instructions with both (-0.01%,
`valgrind --tool=cachegrind --cache-sim=no`). `scripts/speed.py table --reps 7 --threads 4` on this repository and on the crate `cc` 1.15.0 finds no metric slower, no real difference for 10, and can't tell for 6. The findings are the same.

### Fourteenth batch of #112: 6 lints on how a value is handled

`non_zero_suggestions` of clippy's `restriction` group, `as_ptr_cast_mut`, `collection_is_never_read`, `equatable_if_let`, `read_zero_byte_vec` and `single_option_map` of its `nursery`.
They are in `src/syntax/handling.rs`, ported from clippy's source at 1.100.0. They are off, as clippy's are, until something turns one on, and in preview.

- **The types** are read with `Cx::exact` of `src/syntax/options/ty.rs`, as for the batch before. It knows a `NonZero` and a `LinkedList` now, and so `integer_division` finds `a / b` of a `NonZero` too.
- `equatable_if_let` needs no type to say where: every `let` in a condition whose pattern matches one value alone has a finding. The type only says whether the message is of `==` or of `matches!`, and it is `==` where the type isn't known.
- `read_zero_byte_vec` has a finding where clippy's walk over the block does: at the last `read` that is a statement by itself, or the first in any, and none in a block after a statement that is a macro's call (`println!();`).
- `collection_is_never_read` and `read_zero_byte_vec` read the names of a file once, into an index by name, and ask it for the uses of each variable, so that a long block isn't read again for each of its `let`s.

Fixtures, `python3 -I scripts/scoreboard.py fixtures --check` (2026-12-31, Linux, 4 vCPU, toolchain 1.100.1; with every lint on in each):

| lint | both | nagz only (false positives) | clippy only (false negatives) |
|---|--:|--:|--:|
| `clippy::as_ptr_cast_mut` | 17 | 0 | 2 |
| `clippy::collection_is_never_read` | 71 | 0 | 7 |
| `clippy::equatable_if_let` | 57 | 0 | 0 |
| `clippy::non_zero_suggestions` | 19 | 0 | 4 |
| `clippy::read_zero_byte_vec` | 13 | 0 | 1 |
| `clippy::single_option_map` | 10 | 0 | 1 |

What is missed is in the fixtures without a mark: a cast to `_`, the `as_ptr` of a `CStr`, a collection that `write!` writes to or that gets its type later, a function that isn't an integer's own `from`, a `read` in the arguments of `println!`, and an `Option` in a pattern.

**crates.io**: `python3 -I scripts/offline_registry.py run --nagz target/debug/nagz --lints <the 6> --work DIR --target DIR --out result.json`, then `table`, on the 206 crates of a local cargo registry
(2026-12-31, Linux, 4 vCPU, clippy 1.100.1); 117 of them build offline.

| lint | both | nagz only: `cfg` off | nagz only: test code | nagz only: file not read | nagz only: unexplained | clippy only |
|---|--:|--:|--:|--:|--:|--:|
| `as_ptr_cast_mut` | 0 | 0 | 0 | 0 | 0 | 1 |
| `equatable_if_let` | 4 | 1 | 2 | 5 | 6 | 6 |
| `single_option_map` | 0 | 0 | 0 | 1 | 0 | 0 |

- **The 6 of `equatable_if_let` on each side are the same 6 places**: clippy says `matches!` there and nagz `==`, for a type of another file or an `Option` of a reference that a method gives.
- The one that is missed is `self.as_ptr() as *mut T` in triomphe, by a method of its own.
- `collection_is_never_read`, `non_zero_suggestions` and `read_zero_byte_vec` have no finding there: for those only the fixtures and the property tests speak.
- On waaagh at a127110 (`--all-targets`) both have the same 2 findings.

**Time**, against main at 90911d1 with the lints off (2026-12-31, 4 vCPU, 16 GB, Linux 6.18): with no cache on one thread, waaagh at a127110 takes 3,288 M instructions with both (+0.01%,
`valgrind --tool=cachegrind --cache-sim=no`). `scripts/speed.py table --reps 7 --threads 4` on this repository and on the crate `cc` 1.11.3 finds no metric slower, no real difference for 6, and can't tell for 10: the machine was too noisy.

### Fifteenth batch of #112: 5 lints on the order of items, on `let`s and on strings

`arbitrary_source_item_ordering` and `redundant_type_annotations` of clippy's `restriction` group, `literal_string_with_formatting_args`, `needless_type_cast` and `unused_peekable` of its `nursery`.
They are in `src/syntax/ordering.rs`, `locals.rs` and `placeholders.rs`, ported from clippy's source at 1.100.1. They are off, as clippy's are, until something turns one on, and in preview.

- `arbitrary_source_item_ordering` compares each item with the one before it alone, as clippy does, in the build without `cfg(test)` and in the one with it. Where a `cfg` that nagz can't tell of decides what that is, there is a finding
  only where there is one with it and without it. What the crate's own macros write counts as the item before the next one, and has no finding itself; a call that writes nothing is passed over. Its five options in `clippy.toml` are read (`src/order_options.rs`); each was compared with clippy on a crate of 17 lines, with the same findings but for an `impl` of a trait where
  `trait-impl-item-order` asks for the order of the trait, which is left alone.
- `literal_string_with_formatting_args` does what clippy does by accident too: before a `:` it counts the end of a name from another place than its start, so that `"{name:?}"` at the start of a string has no
  finding and `"{z:?}"` has one, whether there is a `z` or not.
- `needless_type_cast` has the levels of the function and not those of the `let`, as in clippy: an `#[allow]` on the `let` does nothing.
- `needless_type_cast` and `redundant_type_annotations` ask what a function gives. One of another file, or a method that nagz doesn't know, has no finding.

**`unused_self` finds one more**: `"{self}"` in a string that nothing formats was taken for a use of `self`. A fixture of this batch showed it.

Fixtures, `python3 -I scripts/scoreboard.py fixtures --check` (2026-12-31, Linux, 4 vCPU, toolchain 1.100.1; with every lint on in each):

| lint | both | nagz only (false positives) | clippy only (false negatives) |
|---|--:|--:|--:|
| `clippy::arbitrary_source_item_ordering` | 824 | 0 | 24 |
| `clippy::literal_string_with_formatting_args` | 35 | 0 | 3 |
| `clippy::needless_type_cast` | 25 | 0 | 3 |
| `clippy::redundant_type_annotations` | 52 | 0 | 4 |
| `clippy::unused_peekable` | 21 | 0 | 3 |

**On this repository and on waaagh** at 2a511d1 (`cargo clippy --all-targets` with the five on, 2026-12-31), by line, column and message:

| lint | both | nagz only: behind the feature `types`, which that run doesn't build | nagz only: the rest | clippy only |
|---|--:|--:|--:|--:|
| `arbitrary_source_item_ordering`, here | 2166 | 459 | 0 | 18 |
| `arbitrary_source_item_ordering`, waaagh | 906 | 0 | 0 | 3 |
| `literal_string_with_formatting_args`, here | 49 | 0 | 0 | 38 |
| `literal_string_with_formatting_args`, waaagh | 2 | 0 | 0 | 0 |
| `redundant_type_annotations`, both | 0 | 0 | 0 | 5 |

The items that are missed are after a `#[test]`, a `cfg` or a macro's call. The strings are code in a string: rustc's reader of format strings refuses it, and what clippy finds after that isn't looked for. The five annotations
are of a function of another file or crate. `needless_type_cast` and `unused_peekable` have no finding there.

**crates.io**: `python3 -I scripts/offline_registry.py run --nagz target/debug/nagz --lints <the 5> --work DIR --target DIR --out result.json`, then `table`, on the 317 crates of a local cargo registry
(2026-12-31, Linux, 4 vCPU, clippy 1.100.1); 168 of them build offline.

| lint | both | nagz only: `cfg` off | nagz only: test code | nagz only: file not read | nagz only: unexplained | clippy only |
|---|--:|--:|--:|--:|--:|--:|
| `arbitrary_source_item_ordering` | 8258 | 1089 | 109 | 3607 | 71 | 689 |
| `literal_string_with_formatting_args` | 7 | 1 | 14 | 0 | 0 | 18 |
| `redundant_type_annotations` | 9 | 8 | 10 | 1 | 0 | 22 |

- **The 71 that the script can't explain** are in two versions of mio, in rustix, subtle and time-macros. Clippy's run has every feature there and nagz's the default ones, or a macro or a `cfg` of several lines decides whether the
  code is built, which the script doesn't read: `subtle` has a function under `#[cfg(not(feature = "core_hint_black_box"))]` before the `impl` in question.
- `needless_type_cast` and `unused_peekable` have no finding there: for those only the fixtures and the property tests speak.

**Time**, against main at b32bad9 with the lints off (2026-12-31, 4 vCPU, 16 GB, Linux 6.18): with no cache on one thread, waaagh at 2a511d1 takes 5,053 M instructions before and 5,058 M after (+0.09%,
`valgrind --tool=cachegrind --cache-sim=no nagz . --threads 1 --preview all`).

### Sixteenth batch of #112: 5 lints on comments, reads, pointers, names and enums

`mixed_read_write_in_expression`, `pointer_format`, `same_name_method`, `unnecessary_safety_comment` and `wildcard_enum_match_arm` of clippy's `restriction` group.
Each has a file in `src/syntax/` (`mixed_reads.rs`, `pointers.rs`, `same_names.rs`, `safe_comments.rs`, `wild_enums.rs`), ported from clippy's source at 1.100.0. They are off, as clippy's are, until something turns one on, and in preview.

- `unnecessary_safety_comment` reads comments as `undocumented_unsafe_blocks` does, and does what clippy does by accident too: a range that ends a block has no finding.
  The first item of a file has one only where the file is the root of a crate. Clippy takes the start of the first file that it has loaded for the place of what rustc writes of its own, and that is the
  `clippy.toml` where there is one: an empty one takes the finding on a root's first item away. Without any, the root of a crate has findings on each `for`, `while` and `.await` under a safety comment, whatever
  is `unsafe` in it (`unsafe { f() }.await`), as far as it isn't in an `unsafe` block.
  `undocumented_unsafe_blocks` looks above the first `unsafe impl` of a root in the same way, and above each `const` and `static` right in one from the first token of the file.
- `mixed_read_write_in_expression` goes up from an assignment through what evaluates all of its parts. A `let a = b.next() else { b = c; .. }` counts, as in clippy.
- `pointer_format` finds every `{:p}`, but in `todo!`, `unimplemented!` and `unreachable!`, which clippy leaves out. For `{:?}` it needs the type, and looks into a struct or an enum of the file that derives `Debug`.
- `same_name_method` knows the traits of the file, those that rustc derives, and the functions of std's traits that have a parameter (`params-of-std.txt`).
- `wildcard_enum_match_arm` knows the enums of the file and a few of std's. Where the `_` is for one variant alone clippy has `match_wildcard_for_single_variants`, which isn't ported.

**`undocumented_unsafe_blocks` has one false finding less**: a `/** SAFETY: a */` above a block counts as a comment, as it does for clippy.

Fixtures, `python3 -I scripts/scoreboard.py fixtures --check` (2026-12-31, Linux, 4 vCPU, toolchain 1.100.1; with every lint on in each):

| lint | both | nagz only (false positives) | clippy only (false negatives) |
|---|--:|--:|--:|
| `clippy::mixed_read_write_in_expression` | 40 | 0 | 3 |
| `clippy::pointer_format` | 55 | 0 | 3 |
| `clippy::same_name_method` | 31 | 0 | 1 |
| `clippy::unnecessary_safety_comment` | 66 | 0 | 0 |
| `clippy::wildcard_enum_match_arm` | 38 | 0 | 2 |

What is missed is in the fixtures without a mark: an assignment in the arguments of `vec!` or `println!`, the error of a `Result` and a parameter that is given a pointer, an `impl` that a macro writes, and an alias of an enum by a path through a module.

**On this repository and on waaagh** at 2a511d1 (`cargo clippy --all-targets` with the five on, 2026-12-31), by line and column:

| lint | both | nagz only: behind the feature `types`, which that run doesn't build | nagz only: the rest | clippy only |
|---|--:|--:|--:|--:|
| `unnecessary_safety_comment`, here | 4 | 0 | 0 | 0 |
| `wildcard_enum_match_arm`, here | 57 | 11 | 0 | 710 |
| `wildcard_enum_match_arm`, waaagh | 8 | 0 | 0 | 9 |

**`wildcard_enum_match_arm` misses most of what clippy finds**: 710 of 767 here, where nearly every `match` is on an enum of rust-analyzer's, and 301 of 436 on crates.io. The variants of an enum of another file or crate aren't known.
The other three have no finding in either.

**crates.io**: `python3 -I scripts/offline_registry.py run --nagz target/debug/nagz --lints <the 5> --work DIR --target DIR --out result.json`, then `table`, on 384 crates of a local cargo registry, without those of rust-analyzer and Windows
(2026-12-31, Linux, 4 vCPU, clippy 1.100.1); 194 of them build offline.

| lint | both | nagz only: `cfg` off | nagz only: test code | nagz only: file not read | nagz only: unexplained | clippy only |
|---|--:|--:|--:|--:|--:|--:|
| `mixed_read_write_in_expression` | 1 | 0 | 0 | 0 | 0 | 0 |
| `pointer_format` | 38 | 0 | 0 | 0 | 0 | 1 |
| `same_name_method` | 44 | 3 | 1 | 7 | 0 | 53 |
| `unnecessary_safety_comment` | 230 | 23 | 0 | 62 | 4 | 8 |
| `wildcard_enum_match_arm` | 135 | 3 | 7 | 11 | 0 | 301 |

- **The 4 that the script can't explain** are in two versions of mio, in modules that a macro puts under a feature: with `--features net,os-poll` clippy has those of 1.2.6 too.
- Three things that this showed are fixed, and are in the tests or the fixtures: the false finding on a `for` in hashbrown, the `else` of a `let` in proc-macro2, and `assert_eq!("0x0", format!("{a:p}"))` in either.
- `same_name_method` misses a trait or an `impl` of another file: 53 of 97.

**Time**, against main after #362 with the lints off (2026-12-31, 4 vCPU, 16 GB, Linux 6.18): with no cache on one thread, waaagh at 2a511d1 takes 5,168.8 M instructions before and 5,168.9 M after (+0.001%,
`valgrind --tool=cachegrind --cache-sim=no nagz . --threads 1 --preview all`). The findings are the same.

### Seventeenth batch of #112: 5 lints on assertions, floats, indices, traits and tuples

`assertions_on_result_states`, `float_cmp_const`, `missing_asserts_for_indexing` and `missing_trait_methods` of clippy's `restriction` group, and `tuple_array_conversions` of its `nursery`.
Each has a file in `src/syntax/` (`result_states.rs`, `float_consts.rs`, `slice_asserts.rs`, `provided_methods.rs`, `tuple_arrays.rs`), ported from clippy's source at 1.100.0. They are off, as clippy's are, until something turns one on, and in preview.

- `assertions_on_result_states` needs both types of the `Result`: what `unwrap` would print has to have a `Debug`, and one that isn't `Copy` can't be used after. They come from a written type, a field, an alias or a function of the file.
- `float_cmp_const` folds the constants of the file, so that one worked out to be zero is left alone, as clippy does. In `assert_eq!` a zero on the other side counts. `float_cmp`, for floats that are no constant's, isn't ported.
- `missing_asserts_for_indexing` goes through each body in the order that rustc has its parts in: in `a[1] = a[0]` the `a[0]` comes first. A slice is known by its type, or by `windows` and `chunks` for a closure or a `for`.
- `missing_trait_methods` has a finding for each method. It knows the traits of the file, and the stable ones of std's by `src/syntax/provided-by-std.txt`, which `scripts/provided_methods.py` writes from the library's source with the version that made each method stable, for `msrv`.
- `tuple_array_conversions` asks that what is taken apart is a tuple, or an array, and that nothing else uses what a pattern binds.

Fixtures, `python3 -I scripts/scoreboard.py fixtures --check` (2026-12-31, Linux, 4 vCPU, toolchain 1.100.1; with every lint on in each):

| lint | both | nagz only (false positives) | clippy only (false negatives) |
|---|--:|--:|--:|
| `clippy::assertions_on_result_states` | 52 | 0 | 11 |
| `clippy::float_cmp_const` | 55 | 0 | 15 |
| `clippy::missing_asserts_for_indexing` | 60 | 0 | 3 |
| `clippy::missing_trait_methods` | 128 | 0 | 12 |
| `clippy::tuple_array_conversions` | 52 | 0 | 5 |

What is missed is in the fixtures without a mark, such as a constant by a path (`other::A`), an item of a tuple that is indexed, an `impl` that a macro writes, and the parameter of a closure whose type isn't written.

**On this repository and on waaagh** at 2a511d1 (`cargo clippy --workspace --all-targets` with the five on, 2026-12-31), by line and column:

| lint | both | nagz only: behind the feature `types`, which that run doesn't build | nagz only: the rest | clippy only |
|---|--:|--:|--:|--:|
| `assertions_on_result_states`, here | 9 | 2 | 0 | 0 |
| `missing_asserts_for_indexing`, here | 10 | 5 | 0 | 1 |
| `missing_trait_methods`, here | 10 | 2 | 0 | 4 |
| `tuple_array_conversions`, here | 1 | 0 | 0 | 2 |
| `assertions_on_result_states`, waaagh | 8 | 0 | 0 | 2 |
| `missing_asserts_for_indexing`, waaagh | 1 | 0 | 0 | 0 |
| `missing_trait_methods`, waaagh | 6 | 0 | 0 | 6 |

`float_cmp_const` has no finding in either.

**crates.io**: `python3 -I scripts/offline_registry.py run --nagz target/debug/nagz --lints <the 5> --work DIR --target DIR --out result.json`, then `table`, on 277 crates of a local cargo registry, without those of rust-analyzer and Windows
(2026-12-31, Linux, 4 vCPU, clippy 1.100.1); 155 of them build offline.

| lint | both | nagz only: `cfg` off | nagz only: test code | nagz only: file not read | nagz only: unexplained | clippy only |
|---|--:|--:|--:|--:|--:|--:|
| `assertions_on_result_states` | 6 | 5 | 120 | 0 | 0 | 48 |
| `float_cmp_const` | 0 | 0 | 0 | 0 | 0 | 1 |
| `missing_asserts_for_indexing` | 39 | 0 | 3 | 1 | 0 | 10 |
| `missing_trait_methods` | 15,095 | 991 | 124 | 1,686 | 40 | 5,487 |
| `tuple_array_conversions` | 0 | 0 | 0 | 0 | 0 | 1 |

- **The 40 that the script can't explain** are in two versions of mio, in modules that a macro puts under a feature: with `--features net,os-poll` clippy has all of them.
- Of the 128 of `assertions_on_result_states` and `missing_asserts_for_indexing` that are behind a `cfg` or in test code, clippy has 124 with `--profile test --all-features`. Three more are under a `cfg(not(feature = ..))`,
  which that run turns off, and the test build of unicase, which has the last, fails: that one isn't checked.
- This showed a false positive, which is fixed and in the unit tests: typenum has an `Ord` of its own, which a glob brings in. A trait that is told by its name alone needs an `impl` with functions of std's.
- `missing_trait_methods` misses a trait of another file or crate, such as `syn::visit::Visit` with its 188 methods: 5,487 of 20,582. `float_cmp_const` and `tuple_array_conversions` have next to nothing here, so only the fixtures speak for those.

**Time**, against main at 6599338 with the lints off (2026-12-31, 4 vCPU, 16 GB, Linux 6.18): with no cache on one thread, waaagh at 2a511d1 takes 5,064.2 M instructions before and 5,067.8 M after (+0.07%,
`valgrind --tool=cachegrind --cache-sim=no nagz . --threads 1 --preview all`). The findings are the same.

### Eighteenth batch of #112: 4 lints on where an item is among the crate's modules

`missing_docs_in_private_items`, `module_name_repetitions` and `multiple_inherent_impl` of clippy's `restriction` group, and `redundant_pub_crate` of its `nursery`, in `src/private_items.rs`, ported from
clippy's source at 1.100.0. They are off, as clippy's are, until something turns one on, and in preview. Nearly every item is a candidate, so they are in the outlines that `src/exported_items.rs` makes only then.

- `missing_docs_in_private_items` is about what the crate doesn't export, and has no finding in a build of tests, as in clippy. A module in a file has the docs and the levels of that file too. Clippy takes a variant with a value
  (`A = 1`), a field written `r#in` and a safe function with a `#[target_feature]` for a proc macro's, and so does this. `missing-docs-allow-unused` is read; with `missing-docs-in-crate-items` the lint says nothing.
- `redundant_pub_crate` asks what the visibility names: `pub(super)` is the crate's root in a module of that. Clippy leaves an import of a macro alone, so one of another crate's item has no finding here, as it may be a macro.
- `module_name_repetitions` reads `allow-exact-repetitions` and `allowed-prefixes`.
- `multiple_inherent_impl` tells the `impl`s of a type apart by the type's arguments and the bounds, as they are written, with the names in them resolved. Each build counts by itself. `inherent-impl-lint-scope` is read.

Fixtures, `python3 -I scripts/scoreboard.py fixtures --check` (2027-01-01, Linux, 4 vCPU, toolchain 1.100.1; with every lint on in each):

| lint | both | nagz only (false positives) | clippy only (false negatives) |
|---|--:|--:|--:|
| `clippy::missing_docs_in_private_items` | 5523 | 3 | 31 |
| `clippy::module_name_repetitions` | 38 | 0 | 1 |
| `clippy::multiple_inherent_impl` | 58 | 0 | 4 |
| `clippy::redundant_pub_crate` | 53 | 0 | 4 |

The 3 that nagz alone has are under a `cfg` with a value (`wins_x = "x"`, `panic = "abort"`), which it can't tell to be off. What is missed is what a macro writes, gets or may export, an item under an attribute that may be
a macro, one in a body, and two `impl`s that say one thing in other words (`Generic<Same>` and `Generic<a::Same>`).

**On this repository and on waaagh** at 8368ee1 (`cargo clippy --workspace --all-targets` with the four on, 2027-01-01), by line and message:

| lint | both | nagz only: behind the feature `types`, which that run doesn't build | nagz only: the rest | clippy only |
|---|--:|--:|--:|--:|
| `missing_docs_in_private_items`, here | 2,105 | 585 | 0 | 0 |
| `module_name_repetitions`, here | 1 | 0 | 0 | 0 |
| `multiple_inherent_impl`, here | 13 | 3 | 0 | 0 |
| `redundant_pub_crate`, here | 829 | 30 | 0 | 0 |
| `missing_docs_in_private_items`, waaagh | 773 | 0 | 0 | 0 |
| `module_name_repetitions`, waaagh | 5 | 0 | 0 | 0 |
| `multiple_inherent_impl`, waaagh | 4 | 0 | 0 | 0 |
| `redundant_pub_crate`, waaagh | 99 | 0 | 0 | 0 |

**crates.io**: `python3 -I scripts/offline_registry.py run --nagz target/ci/nagz --lints <the 4> --work DIR --target DIR --out result.json`, then `table`, on the 317 crates of a local cargo registry
(2027-01-01, Linux, 4 vCPU, clippy 1.100.1); 168 of them build offline.

| lint | both | nagz only: `cfg` off | nagz only: test code | nagz only: file not read | nagz only: unexplained | clippy only |
|---|--:|--:|--:|--:|--:|--:|
| `missing_docs_in_private_items` | 9780 | 2453 | 0 | 1892 | 59 | 1130 |
| `module_name_repetitions` | 357 | 80 | 0 | 3637 | 0 | 0 |
| `multiple_inherent_impl` | 89 | 9 | 0 | 175 | 1 | 7 |
| `redundant_pub_crate` | 749 | 829 | 65 | 629 | 20 | 226 |

- **The 80 that the script can't explain** are in three crates, under `cfg`s of several lines, which it doesn't read: `portable-atomic` and `miniz_oxide` by the target, and `rustix` in files in which clippy finds nothing at all.
- Most of what is missed is in the call of a macro of another crate or of std's (`cfg_if!`, `cfg_select!` in zlib-rs, the macros of libc) and, for `redundant_pub_crate`, an import of another crate's item.
- This showed two false positives, which are fixed and in the tests: a variant with a value, and an `impl` of an alias that has arguments (`type B = A<u8>;`), which was one with that of another alias.

**Time**, against main at 876e52d with the lints off (2027-01-01, 4 vCPU, 16 GB, Linux 6.18): with no cache on one thread, waaagh at 8368ee1 takes 5,067.4 M instructions before and 5,069.9 M after (+0.05%,
`valgrind --tool=cachegrind --cache-sim=no nagz . --threads 1 --preview all`). The findings are the same.

### Nineteenth batch of #112: 3 lints on the crate that a path names

`std_instead_of_core`, `std_instead_of_alloc` and `alloc_instead_of_core` of clippy's `restriction` group, in `src/syntax/std_crates.rs`, ported from clippy's source at 1.100.0. They are off, as clippy's are,
until something turns one on, and in preview. They have no suggestion yet, though clippy gives one where a finding is on the crate's name.

- Which crate an item is from, and since which version, is in `src/syntax/std-reexports.txt`. `scripts/std_reexports.py` writes it in a few seconds: it takes every path of std's docs and asks the pinned clippy about each, with every `msrv`.
  A new toolchain needs a run of it, which a test says.
- What one `std` of a `use` brings in is looked at together: one finding on `std` when another crate has all of it, and else one on each item that another crate has. What is unstable where it is from (`std::io::Read`), a
  macro, `{}` and a `*` in braces don't count. `self` in braces counts as an item that no other crate has, as in clippy.
- The paths in a `thread_local!` are read too, by their tokens. nagz's other lints don't look there. A static there that has an `allow`, an `expect` or a `cfg`, on it or in it, is left alone.
- Clippy gives a finding the level of the path that it looks at next. So an `#[allow]` on an item holds for the last path of the item before it, and not for the last of its own. Here the level is that of the code itself.

Fixtures, `python3 -I scripts/scoreboard.py fixtures --check` (2027-01-01, Linux, 4 vCPU, toolchain 1.100.1; with every lint on in each):

| lint | both | nagz only (false positives) | clippy only (false negatives) |
|---|--:|--:|--:|
| `clippy::alloc_instead_of_core` | 21 | 0 | 0 |
| `clippy::std_instead_of_alloc` | 168 | 0 | 0 |
| `clippy::std_instead_of_core` | 535 | 0 | 1 |

What is missed is a path that a definition and a call write together (`$a::mem::drop`).

**On this repository and on waaagh** at 8368ee1 (`cargo clippy --workspace --all-targets` with the three on, 2027-01-01), by line and column:

| lint | both | nagz only: behind the feature `types`, which that run doesn't build | nagz only: the rest | clippy only |
|---|--:|--:|--:|--:|
| `std_instead_of_alloc`, here | 191 | 19 | 0 | 0 |
| `std_instead_of_core`, here | 417 | 90 | 0 | 0 |
| `std_instead_of_alloc`, waaagh | 74 | 0 | 0 | 0 |
| `std_instead_of_core`, waaagh | 176 | 0 | 0 | 1 |

The one that is missed is in a `std::pin::pin!`. `alloc_instead_of_core` has no finding in either.

**crates.io**: `python3 -I scripts/offline_registry.py run --nagz target/debug/nagz --lints <the 3> --work DIR --target DIR --out result.json`, then `table`, on the 317 crates of a local cargo registry
(2027-01-01, Linux, 4 vCPU, clippy 1.100.1); 168 of them build offline.

| lint | both | nagz only: `cfg` off | nagz only: test code | nagz only: file not read | nagz only: unexplained | clippy only |
|---|--:|--:|--:|--:|--:|--:|
| `alloc_instead_of_core` | 15 | 0 | 0 | 0 | 0 | 0 |
| `std_instead_of_alloc` | 210 | 69 | 56 | 61 | 8 | 16 |
| `std_instead_of_core` | 1105 | 273 | 71 | 459 | 10 | 27 |

- **The 18 that the script can't explain** are in two versions of mio, in modules that a macro puts under a feature, as in the seventeenth batch.
- Of the 43 that are missed, most are under a feature that isn't on by default, or in what a macro writes or gets (serde_core's `crate_root!`).
- This showed a false positive, which is fixed and in the tests: uuid has a module `std` of its own, and `use crate::{std::{fmt, str}}` names that.

**Time**, against main at 5ce9813 with the lints off (2027-01-01, 4 vCPU, 16 GB, Linux 6.18): with no cache on one thread, waaagh at 8368ee1 takes 5,067.0 M instructions before and 5,066.2 M after (-0.01%,
`valgrind --tool=cachegrind --cache-sim=no nagz . --threads 1 --preview all`). The findings are the same.

### Twentieth batch of #112: 3 lints on a type's own name and on what a `..` stands for

`use_self` of clippy's `nursery` group, in `src/syntax/self_names.rs`, and `rest_pattern_accessible_field` and `unnecessary_rest_pattern` of its `restriction` group, in `src/syntax/rest_patterns.rs`, ported from
clippy's source at 1.100.0. They are off, as clippy's are, until something turns one on, and in preview. They have no suggestion yet, though clippy gives one for each.

- `use_self` compares names, where clippy compares types: a path is of the type when it has the name that the head of the `impl` has, or leads to the same item of the file, and is given the same arguments. Where a generic type's
  arguments are left out (`Node { .. }`), the code around says whether it is the same: a pattern for `self`, or what the function returns. A type with a lifetime is never the same in a body to clippy, which has no lifetimes there.
- What the head of a function has in an `impl` of a trait is left alone where the trait names the type there too, and where the file doesn't show the trait, unless it is std's or another crate's.
  `recursive-self-in-type-definitions` is read.
- The other two need the fields of the type, so they look only at types that the file defines (`src/syntax/definitions.rs`, which follows the modules of a file, its `use`s and its aliases).
- `rest_pat_in_fully_bound_structs` finds types by that now too, and so those of another module of the file.
- `unneeded_wildcard_pattern` says nothing of a struct's pattern where `rest_pattern_accessible_field` is on, as in clippy: the two ask for the opposite.

Fixtures, `python3 -I scripts/scoreboard.py fixtures --check` (2027-01-01, Linux, 4 vCPU, toolchain 1.100.1; with every lint on in each):

| lint | both | nagz only (false positives) | clippy only (false negatives) |
|---|--:|--:|--:|
| `clippy::rest_pattern_accessible_field` | 54 | 0 | 5 |
| `clippy::unnecessary_rest_pattern` | 37 | 0 | 3 |
| `clippy::use_self` | 332 | 0 | 3 |

**On this repository and on waaagh** at 8368ee1 (`cargo clippy --workspace --all-targets` with the three on, 2027-01-01), by line and column:

| lint | both | nagz only: behind the feature `types`, which that run doesn't build | nagz only: the rest | clippy only |
|---|--:|--:|--:|--:|
| `rest_pattern_accessible_field`, here | 74 | 43 | 0 | 264 |
| `use_self`, here | 3479 | 188 | 0 | 1 |
| `rest_pattern_accessible_field`, waaagh | 9 | 0 | 0 | 9 |
| `use_self`, waaagh | 200 | 0 | 0 | 0 |

**`rest_pattern_accessible_field` misses most here**: nearly all of the 264 are patterns of a type that another file defines. To find those it would have to ask the crate's outline for the fields. `unnecessary_rest_pattern` has no finding in either.

**crates.io**: `python3 -I scripts/offline_registry.py run --nagz target/debug/nagz --lints <the 3> --work DIR --target DIR --out result.json`, then `table`, on the 204 crates of a local cargo registry
(2027-01-01, Linux, 4 vCPU, clippy 1.100.1); 119 of them build offline. nagz ran again on them, with clippy's findings kept, after the false positives below were fixed.

| lint | both | nagz only: `cfg` off | nagz only: test code | nagz only: file not read | nagz only: unexplained | clippy only |
|---|--:|--:|--:|--:|--:|--:|
| `rest_pattern_accessible_field` | 81 | 0 | 0 | 1 | 0 | 73 |
| `unnecessary_rest_pattern` | 1 | 0 | 0 | 0 | 0 | 0 |
| `use_self` | 2468 | 153 | 43 | 357 | 15 | 288 |

- **The 15 that the script can't explain** are 14 in mio, in modules that a macro puts under a feature, as in the seventeenth batch, and one in lazy_static, in a file that a feature picks.
- What `use_self` misses is mostly a generic type whose arguments only inference gives (`let mut v = SmallVec::new();`), and an `impl` of an alias (rowan).
- This showed four false positives, which are fixed and in the tests: an `impl<T> A for T`; `a.map(A::V4)`, which has the function and not a value; a lifetime in an `impl Trait` that a function returns; and a type given a `dyn`.

**Time**, against main at a51078f with the lints off (2027-01-01, 4 vCPU, 16 GB, Linux 6.18): with no cache on one thread, waaagh at 8368ee1 takes 5,085.6 M instructions before and 5,086.2 M after (+0.01%; two runs of one build
differ by more; `valgrind --tool=cachegrind --cache-sim=no nagz . --threads 1 --preview all`).

### Twenty-first batch of #112: 4 lints on what a manifest says of its package

`cargo_common_metadata`, `negative_feature_names`, `redundant_feature_names` and `wildcard_dependencies` of clippy's `cargo` group, in `src/cargo_metadata.rs`, ported from clippy's source at 1.100.0. They are off, as
clippy's are, until something turns one on, and in preview. The fifth of that group, `multiple_crate_versions`, needs the graph of dependencies and isn't ported.

- clippy asks `cargo metadata --no-deps` in the workspace's directory, whatever crate it compiles. So one crate that turns a lint on has the findings of all members, and two findings with the same words are printed once. nagz does the same.
- `wildcard_dependencies` looks at cargo's first package alone: that of the first entry of `members` that has one, or the root's. A `"*"` in another member is no finding of clippy's, nor of nagz's.
- **clippy gives these no place.** nagz's are in the member's `Cargo.toml`: at the feature, the dependency or the field that is empty, and at `[package]` for a field that is missing. The scoreboard matches them by message and help.
- `cargo-ignore-publish` is read, and the features that an optional dependency gives count.
- With `--base`, both sides ask the levels of every package, not only of those that the change reaches, when a manifest, a `clippy.toml`, a build script or the attributes of a file change, or a Rust file comes or goes. No other change can add one of these findings. `lint_groups_priority`, which each crate has of the root's manifest, is asked in the same way.

Fixtures, `python3 -I scripts/scoreboard.py fixtures --check` (2027-01-01, Linux, 4 vCPU, toolchain 1.100.1), by line:

| lint | both | nagz only (false positives) | clippy only (false negatives) |
|---|--:|--:|--:|
| `clippy::cargo_common_metadata` | 4 | 0 | 0 |
| `clippy::negative_feature_names` | 5 | 0 | 0 |
| `clippy::redundant_feature_names` | 6 | 0 | 0 |
| `clippy::wildcard_dependencies` | 4 | 0 | 0 |

**182 packages of crates.io, this repository and waaagh** at 8368ee1 (2027-01-01): clippy's own driver on an empty crate in each one's directory, which is all that these lints look at, and nagz on the manifests, by message and help.
Both give 143 `cargo_common_metadata`, 10 `redundant_feature_names` and 3 `negative_feature_names`, and neither gives one that the other doesn't. None of them has a `wildcard_dependencies`: only the fixture and the tests speak for it.

**Time**, against main at 9a1ec96 with the lints off (2027-01-01, 4 vCPU, 16 GB, Linux 6.18): with no cache on one thread, waaagh at 8368ee1 takes 4,538.1 M instructions before and 4,538.8 M after (+0.01%), and 4,550.7 M with the four
on (`valgrind --tool=cachegrind --cache-sim=no nagz . --threads 1 --preview all`, and `-W clippy::cargo`). The findings are the same with them off.

### Twenty-second batch of #112: 3 lints on panics that the docs leave out, on `Eq` and on types without values

`missing_panics_doc` of clippy's `pedantic` group, in `src/syntax/docs/may_panic.rs`, and `derive_partial_eq_without_eq` and `uninhabited_references` of its `nursery` group, in `src/syntax/eq_derives.rs` and
`src/syntax/uninhabited.rs`, ported from clippy's source at 1.100.0. They are off, as clippy's are, until something turns one on, and in preview. They have no suggestion yet, though clippy gives one for `derive_partial_eq_without_eq`.

- `missing_panics_doc` waits for what the crate exports, as `missing_errors_doc` does, but it reads bodies. So its candidates are in the outline that is made only where something turns such a lint on. Like clippy, it counts an `#[allow]` or an
  `#[expect]` of the lint on a statement inside the function, and leaves `debug_assert!`, `todo!` and `unreachable!` alone.
- An `unwrap` of something whose type isn't written is taken for an `Option`'s or a `Result`'s, unless the file has a function of that name. What is in a `cfg_select!` or a `cfg_if!` is left alone.
- `derive_partial_eq_without_eq` has a list of the types of std's that are an `Eq`, and follows a name to a type or an alias of the same file. Where it can't tell of a field, it says nothing.
- `uninhabited_references` knows `!`, `Infallible`, and the enums and structs of the file that can have no value.

Fixtures, `python3 -I scripts/scoreboard.py fixtures --check` (2027-01-01, Linux, 4 vCPU, toolchain 1.100.1; with every lint on in each):

| lint | both | nagz only (false positives) | clippy only (false negatives) |
|---|--:|--:|--:|
| `clippy::derive_partial_eq_without_eq` | 25 | 0 | 1 |
| `clippy::missing_panics_doc` | 108 | 0 | 2 |
| `clippy::uninhabited_references` | 22 | 0 | 0 |

**On this repository and on waaagh** at 8368ee1 (`cargo clippy --workspace --all-targets` with the three on, 2027-01-01), by line and column. This repository has no finding of the three, from nagz or from clippy.

| lint, waaagh | both | nagz only | clippy only |
|---|--:|--:|--:|
| `derive_partial_eq_without_eq` | 0 | 0 | 3 |
| `missing_panics_doc` | 10 | 0 | 0 |
| `uninhabited_references` | 0 | 0 | 1 |

The three types that are missed have a field of another crate's type, and the `*` reads a type that another file defines.

**crates.io**: `python3 -I scripts/offline_registry.py run --nagz target/ci/nagz --lints <the 3> --work DIR --target DIR --out result.json`, then `table`, on the 443 crates of a local cargo registry
(2027-01-01, Linux, 4 vCPU, clippy 1.100.1); 223 of them build offline. nagz ran again on them, with clippy's findings kept, after the two changes below.

| lint | both | nagz only: `cfg` off | nagz only: test code | nagz only: file not read | nagz only: unexplained | clippy only |
|---|--:|--:|--:|--:|--:|--:|
| `derive_partial_eq_without_eq` | 40 | 0 | 0 | 3 | 0 | 17 |
| `missing_panics_doc` | 223 | 53 | 0 | 19 | 1 | 7 |
| `uninhabited_references` | 2 | 0 | 0 | 0 | 0 | 0 |

- **The one that the script can't explain** is in rustix, in a module that is `pub` or `pub(crate)` by a feature.
- Most types that `derive_partial_eq_without_eq` misses have a field of a type of another file, and three are in the arguments of a macro.
- This showed a false positive, an `assert!` in an arm of a `cfg_select!` for another platform, and types that were missed since a glob (`pub use Direction::*`) might have given another `PartialEq`. Both are fixed and in the tests.

### Twenty-third batch of #112: 3 lints on regular expressions, on the scripts of names and on large files

`trivial_regex` of clippy's `nursery` group, in `src/syntax/regexes.rs`, and `disallowed_script_idents` and `large_include_file` of its `restriction` group, in `src/scripts.rs` and `src/included_files.rs`, ported from
clippy's source at 1.101.0. They are off, as clippy's are, until something turns one on, and in preview.

- `trivial_regex` reads the expression with `regex-syntax`, as clippy does, but without its tables of Unicode: what needs one is a class of several letters, which is never trivial. The expression is a literal or a constant of the
  same file, and the type is found by the file's `use`s.
- `disallowed_script_idents` has a name once in a crate, where rustc reads it first: the root, then each module's file with those in it. Code under a `cfg` that is off counts, and the level is that of the crate's root alone, so an
  `#[allow]` on an item does nothing, as in clippy. `unicode-script` says which scripts a letter is of, as in clippy, and `allowed-scripts` is read.
- `large_include_file` asks for the size of the file and doesn't read it. `max-include-file-size` is read. A path may be a `concat!` and start with `env!("CARGO_MANIFEST_DIR")`. One of the two macros that is all of an argument of
  another macro (`vec![include_str!("a")]`) has no finding, and one that is a part of it has (`vec![f(include_str!("a"))]`), as in clippy.
- The last two are passes over a crate, so a change to another file is seen: a name that moves, or an included file that grows.

Fixtures, `python3 -I scripts/scoreboard.py fixtures --check` (2027-01-02, Linux, 4 vCPU, toolchain 1.101.0; with every lint on in each):

| lint | both | nagz only (false positives) | clippy only (false negatives) |
|---|--:|--:|--:|
| `clippy::disallowed_script_idents` | 13 | 0 | 0 |
| `clippy::large_include_file` | 27 | 0 | 0 |
| `clippy::trivial_regex` | 35 | 0 | 0 |

**crates.io** (2027-01-02, Linux, 4 vCPU, clippy 1.101.0), with a `clippy.toml` above the crates that allows no script and no file of more than 10 bytes, as the defaults leave nothing to find:

- `python3 -I scripts/offline_registry.py run --nagz NAGZ --lints <the 3> --work DIR --target DIR --out result.json -- <129 crates of a local registry that have one of the macros, a regular expression or a name outside of ASCII>`,
  then `table`; 45 of them build offline. Both give 56 `large_include_file`. nagz alone gives 48 in code under a `cfg` that is off and 2 in test code, and none that the script can't explain; clippy alone gives none.
- `cargo clippy --lib --bins --tests` in 26 published crates that use `regex`, have such a name or include a file, by line, column and message: both give 15 `large_include_file`, 2 `trivial_regex` and 2
  `disallowed_script_idents`. nagz alone gives a `trivial_regex` in a bench, which that run doesn't build. clippy alone gives a `large_include_file` in a file that a build script wrote and a `trivial_regex` in what a macro makes.

So little real code has the last two that mostly the fixtures speak for them.

**Time**, against main at d403500 with the lints off (2027-01-02, 4 vCPU, 16 GB, Linux 6.18): with no cache on one thread, waaagh at 62d69dd takes 4,943.8 M instructions before and 4,947.5 M after (+0.07%), and 5,091.9 M with the
three on (`valgrind --tool=cachegrind --cache-sim=no nagz . --threads 1 --preview all`, and `-W` with each). The findings are the same with them off.

### First batch of #113: 8 of rustc's own lints

`ellipsis_inclusive_range_patterns`, `non_camel_case_types`, `non_snake_case`, `non_upper_case_globals`, `redundant_semicolons`, `unused_doc_comments`, `unused_labels` and
`while_true`, ported from the source of rustc 1.100.1, in `src/syntax/cases.rs` (names) and `src/syntax/leftovers.rs` (the others). They are at warn as in rustc, and in preview.
They have no suggestion yet, though rustc gives one for most.

- A name alone in a pattern may be a constant's, which `non_snake_case` leaves alone. nagz looks in the module for one. Where a glob, a macro (in a body too, but for std's) or an `include!` may give the name, it reports
  only what can't be a constant (after `let`, a parameter) or isn't written like one.
- A module in a file of its own has the levels of that file too, so its name waits for the crate's pass.

Fixtures, `python3 -I scripts/scoreboard.py fixtures --check` (2026-12-26, Linux, 4 vCPU, toolchain 1.100.1), against the rustc in clippy's driver, with every lint on in each:

| lint | both | nagz only (false positives) | clippy only (false negatives) |
|---|--:|--:|--:|
| `ellipsis_inclusive_range_patterns` | 6 | 0 | 0 |
| `non_camel_case_types` | 38 | 0 | 0 |
| `non_snake_case` | 44 | 0 | 0 |
| `non_upper_case_globals` | 18 | 0 | 0 |
| `redundant_semicolons` | 12 | 0 | 0 |
| `unused_doc_comments` | 23 | 0 | 0 |
| `unused_labels` | 7 | 0 | 0 |
| `while_true` | 6 | 0 | 0 |

On the fixtures of the eight, the column and the message are the same too.

**crates.io**: `python3 -I scripts/offline_registry.py run --nagz target/debug/nagz --lints <the 8> --work DIR --target DIR --out result.json -- <532 crates of a local cargo registry>`
(2026-12-26, Linux, 4 vCPU, clippy 1.100.1); 268 of them build offline. Both give 8,361 findings on the same line and column with the same message: 6,715 of `non_camel_case_types`, 1,550 of
`non_upper_case_globals` and 96 of `non_snake_case`. The other five have none there: only the fixtures and the property tests speak for them.

- nagz alone gave 310 that a `cfg`, test code or a file that the build didn't read don't explain, all of `non_snake_case`. 300 were false, in `unicode-linebreak`: constants in a file that an `include!` loads.
  They are fixed, and that crate, run again, has none. The other 10 are functions in a module under `#[usdt::provider]` in `nextest-runner`, which that macro rewrites.
- clippy alone gives 783: 782 at places in a macro's definition or arguments (`pest`, `serde_core`, `zeroize`, `libc`, `winnow`), which nagz doesn't expand, and one in a file of `libc` that
  nagz names by its path without `..`.

**Time**, against main at 14396ea with the lints off (2026-12-26, 4 vCPU Intel Xeon @ 2.10GHz, 16 GB, Linux 6.18): waaagh's 89 files with no cache take 1,897 to 1,899 M instructions on one
thread with either build (two runs of each, `valgrind --tool=cachegrind --cache-sim=no`). `scripts/speed.py table --reps 9 --threads 4` on this repository's 702 files and on those 89 finds no real
difference in 12 of its 16 metrics and can't tell for 4.

### Second batch of #113: `path_statements`, `unused_braces` and `unused_parens`

Ported from `compiler/rustc_lint/src/unused.rs` of rustc 1.100.1, in `src/syntax/unused.rs`. They are at warn as in rustc, and in preview, and have no suggestion yet.

- rustc looks at parentheses and braces after macros are expanded. nagz knows what std's become (`(matches!(a, 1) && b)` needs its parentheses, `(vec![1] == b)` doesn't: read off real rustc in
  editions 2018, 2021 and 2024, with each form of their arguments, as `todo!()` is a call and `todo!("a")` a block) and says nothing where another macro's call decides.
- In edition 2024 braces around an argument drop its temporaries early, so `f({ g() })` is left alone there, as rustc does.
- `path_statements` says "with no effect" where rustc says "drops value", when the type tells.
- An `allow` on a statement directly in the block of an `if let` holds, which rustc passes over.

Fixtures, `python3 -I scripts/scoreboard.py fixtures --check` (2026-12-26, Linux, 4 vCPU, toolchain 1.100.1), against the rustc in clippy's driver, with every lint on in each:

| lint | both | nagz only (false positives) | clippy only (false negatives) |
|---|--:|--:|--:|
| `path_statements` | 20 | 0 | 0 |
| `unused_braces` | 59 | 0 | 0 |
| `unused_parens` | 90 | 0 | 0 |

**crates.io**: `python3 -I scripts/offline_registry.py run --nagz target/debug/nagz --lints <the 3> --work DIR --target DIR --out result.json -- <182 crates of a local cargo registry>`
(2026-12-26, Linux, 4 vCPU, clippy 1.100.1); 101 of them build offline. Neither tool finds anything: published crates have none left. So the same crates were compared again with parentheses and braces
put around random expressions, patterns and types (a throwaway tool, not in the repository; 1 in 45 places, the library with and without its tests). In the 54 that still parse and had a finding,
both give 1,404 with the same line, column and message. clippy alone gives 1, around a macro of the crate's own, and nagz alone 2, in code that a `cfg` turns off.

**Time**, against main at 3b142a5 with the lints off (2026-12-26, 4 vCPU, 16 GB, Linux 6.18): waaagh's 89 files with no cache take 1,904 to 1,905 M instructions on one thread with either
build (`valgrind --tool=cachegrind --cache-sim=no`). `scripts/speed.py table --reps 7 --threads 4` on this repository's 704 files and on those 89 finds no real difference in 11 of its 16 metrics and
can't tell for 4. A cached run on the 89 has a peak of 15.2 MB where main's has 14.6, with fewer page faults.

### Third batch of #113: `unexpected_cfgs`

Ported from rustc 1.100.1, in `src/syntax/unexpected_cfgs.rs` (where rustc looks) and `src/check_cfg.rs` (what a package declares). It is at warn as in rustc, and in preview, and has no suggestion yet.

- The names are rustc's own (`src/check-cfg-of-rustc.txt`, by `scripts/check-cfg.sh`; a test holds it to the rustc here), cargo's `docsrs` and `test`, the package's features and optional dependencies,
  `check-cfg` in `[lints.rust]` or the workspace's, a `--check-cfg` in a `rustflags`, and what the build script prints as `cargo::rustc-check-cfg=..`. A `--cfg` alone declares nothing, as for rustc.
- nagz doesn't run a build script. It reads its strings. Where the script has `[build-dependencies]`, a `mod` or an `include!`, writes to `stdout()` or puts such a line together, any name may be declared:
  **only features are judged then**, and none where the script seems to declare some.
- rustc takes the attributes of an item in turn, stops at the first `cfg` that is off and never looks inside. The level is that of what is around the item: `#[allow(unexpected_cfgs)]` on the item itself
  doesn't silence its own `cfg`.
- `cfg!`, `cfg_select!` and the arguments of std's macros are read. What another macro is given (`cfg_if!`) or writes isn't.
- With `--base`, a build script or a manifest that declares something else has the whole package linted.

Fixtures, `python3 -I scripts/scoreboard.py fixtures --check` (2026-12-26, Linux, 4 vCPU, toolchain 1.100.1), against the rustc in clippy's driver, with every lint on in each:

| lint | both | nagz only (false positives) | clippy only (false negatives) |
|---|--:|--:|--:|
| `unexpected_cfgs` | 57 | 0 | 0 |

**crates.io**: `python3 -I scripts/offline_registry.py run --nagz target/debug/nagz --lints unexpected_cfgs --work DIR --target DIR --out result.json` on the 182 crates of a local cargo registry
(2026-12-26, Linux, 4 vCPU, clippy 1.100.1); 101 of them build offline. That script leaves out optional dependencies and `[lints]`, so many names that these crates declare are undeclared there, to both tools.
Both give 294 with the same line, column and message.

- nagz alone gives 166: 54 in code under a `cfg` or for tests that clippy's run didn't build, 105 in files that it didn't read, and 7 in `portable-atomic`, in a `cfg_attr` for a name that its build
  script may set.
- clippy alone gives 115: 101 in three packages whose build scripts nagz can't read whole (`crossbeam-utils`, `memoffset`, `portable-atomic`), and 14 in what other macros write or are given.

**Time**, against main at bdcfbd2 with the lint off (2026-12-26, 4 vCPU Intel Xeon @ 2.30GHz, 16 GB, Linux 6.18): waaagh's 89 files with no cache take 1,906 M instructions on one thread with either
build, and 1,918 M with the lint on (`valgrind --tool=cachegrind --cache-sim=no`). `scripts/speed.py table --reps 7 --threads 4 --default` on this repository's 709 files and on those 89 finds no real
difference in 8 of its 16 metrics and can't tell for 6. Two are slower, both peak memory on the 89 files: 14.6 to 15.5 MB cached, 20.7 to 21.5 MB with one file changed.

### Fourth batch of #113: `unused_attributes`

Ported from rustc 1.100.1, in `src/syntax/unused_attributes.rs`. It is at warn as in rustc, and in preview, and has no suggestion yet. With it the lints that syntax decides are done.

- **On what it can't be on**: `#[must_use]` on a `mod`, `#[inline]` on a field, `#[no_std]` anywhere but at the root. Which attribute may be where is in one table (`rule`), from the lists in rustc's parsers. A test (`an_attribute_is_unused_where_rustc_says_so`)
  puts 39 attributes in up to 39 places and compares with real clippy. Where rustc has an error instead, nagz says nothing.
- **On a macro's call**, where nearly all of them do nothing: `#[allow(..)] println!()`.
- **Once more** (`#[inline]` twice), **with nothing in it** (`#[allow()]`, `#[cfg_attr(unix,)]`), or made useless by what is beside it: `#[inline]` on a function with `#[no_mangle]`, `#[path]` on an inline module that has no file in it.
- **For a lint that only a whole crate can set**: `#[allow(non_ascii_idents)]` on an item. `unused_crate_dependencies` is one too, but cargo sets it by `--force-warn`, and then rustc says nothing.
- **In a `cfg_attr`** for a feature or a target, an attribute counts where the run here is known to have it: `#[cfg_attr(unix, allow(..))] m!();` on Linux and on a Mac (#42).
- An empty `cfg_attr` has the level of the crate, and an attribute on a macro's call that of what is around it: an `allow` beside them doesn't count, as in rustc.
- In the attributes of a file itself, what only a crate's root may have is left alone: the file doesn't say whether it is one. So is an item with an attribute that may be a macro, and what is directly in it.

Fixtures, `python3 -I scripts/scoreboard.py fixtures --check` (2026-12-27, Linux, 4 vCPU, toolchain 1.100.1), against the rustc in clippy's driver, with every lint on in each:

| lint | both | nagz only (false positives) | clippy only (false negatives) |
|---|--:|--:|--:|
| `unused_attributes` | 55 | 0 | 0 |

**Random attributes**: stacks of two to four attributes in 75 kinds of places, against `rustc` itself, in editions 2021 and 2024 (a throwaway tool, not in the repository). In the 4,382 that compile both give the same
9,526 findings, with the same line, column and message.

**crates.io**: `python3 -I scripts/offline_registry.py run --nagz target/debug/nagz --lints unused_attributes --work DIR --target DIR --out result.json` on the 446 crates of a local cargo registry
(2026-12-27, Linux, 4 vCPU, clippy 1.100.1); 221 of them build offline. Both give the same 3, `#[inline]` on methods without a body in `subtle`, and neither has one alone. Published crates have few left, so that shows no false
positives and little about misses.

**Time**, against main at 9681387 with the lint off (2026-12-27, 4 vCPU Intel Xeon @ 2.10GHz, 16 GB, Linux 6.18): waaagh's 89 files with no cache take 1,909 M instructions on one thread with main's build and
1,913 M with this one, and 1,923 M with the lint on (`valgrind --tool=cachegrind --cache-sim=no`). `scripts/speed.py table --reps 7 --threads 4 --default` on this repository's 709 files and on those 89 finds no real
difference in 9 of its 16 metrics, can't tell for 6 and has one better, the peak memory of a cached run on the 89 files (15.4 to 14.7 MB).

### Fifth batch of #113: `deprecated`

Ported from rustc 1.100.1, in `src/deprecated.rs`. It is at warn as in rustc, and in preview, and has no suggestion. It is the first of rustc's lints here that asks what a name means: a path is followed through
the scopes around it, the crate's modules, imports, globs and type aliases, into enums, traits and inherent `impl`s.

- **What is deprecated**: an item, a variant, a field or a member of a trait or an `impl` that has the attribute, and all that is in one that has it. What is in the same deprecated item may use it, as in rustc.
- **What a use is**: a path in code, a type, a bound or a `use`, a constant in a pattern, a field in a struct's value or pattern, `Trait<Of = u8>`, and all of those in the arguments of std's macros, with `{A}` in a format string.
- **Only the crate's own items.** What std, a dependency or another package of the workspace deprecates is left to `cargo check`, and so is what needs a type: `a.method()` and `a.field`. `Lint::gap` has the rest.
- A name that may be something else in some build gives no finding: another item under another `cfg`, an `impl` in a module that only some builds have, one that a macro may write, or an import that nagz can't follow.
  A macro of the package's own with the name of one of std's isn't taken for std's.
- Only a crate with a `#[deprecated]` is looked at, which the cached outline of a file says, and of its files only those that have one of the names are parsed. With `--base`, a change that deprecates an item has its uses in the files that didn't change.

Fixtures, `python3 -I scripts/scoreboard.py fixtures --check` (2026-12-27, Linux, 4 vCPU, toolchain 1.100.1), against the rustc in clippy's driver, with every lint on in each:

| lint | both | nagz only (false positives) | clippy only (false negatives) |
|---|--:|--:|--:|
| `deprecated` | 90 | 0 | 11 |

The 11 are std's own `u32::max_value()`, `std::f64::MAX` and the like, in the fixtures of other lints. On the lint's own fixture the column and the message of each finding are rustc's too.

**crates.io**: `python3 -I scripts/offline_registry.py run --nagz target/debug/nagz --lints deprecated --work DIR --target DIR --out result.json -- <the 128 crates of a local cargo registry with a #[deprecated] in src/, but for web-sys>`
(2026-12-27, Linux, 4 vCPU, clippy 1.100.1); 50 of them build offline. Both give 304 with the same line, column and message.

- nagz alone gives 399: 295 in test code and 104 under a `cfg` that is off. None is unexplained.
- clippy alone gives 268: 138 are of std's items, nearly all of the numeric constants that 1.100 deprecates (`std::f32::INFINITY`), 53 are methods and fields of a value, and 36 name a member by a type or a type parameter that has it from
  a trait (`ErrMode::from_error_kind`). Of the other 41 those that were read are written by a macro, or of another crate.

**Time**, against main at aec700b (2026-12-27, 4 vCPU Intel Xeon @ 2.10GHz, 16 GB, Linux 6.18): waaagh's 91 files with no cache take 1,968 M instructions on one thread with main's build and 1,969 M with this one (`valgrind --tool=cachegrind --cache-sim=no`). `scripts/speed.py table --reps 7 --threads 4 --default` on this repository's 710 files, where every lint is on, and on those 91 finds no
real difference in 9 of its 16 metrics and can't tell for 5. Two are slower, both peak memory on the 91 files: 14.6 to 15.2 MB cached, 21.2 to 21.8 MB with one file changed.

### Sixth batch of #113: `unused_imports`

Ported from rustc 1.100.1, in `src/unused_imports.rs`. It is at warn as in rustc, and in preview, and has no suggestion yet. rustc has resolved every name and knows which import each came by. nagz asks the other way round: an import is
unused when nothing in reach of it has its name.

- **In its file**: a word counts as a use unless it is a field, a method, what an item is called, in a comment, or after a path that leads elsewhere (`std::path::Path` is no use of `use std::path::Path;`). A module in the import's own
  counts only where it can see the import: by `super::`, `crate::` or a glob. Names in a macro's arguments, in a format string and in an attribute's strings count,
  and so does a glob in a macro's arguments. An item of the module hides what a glob gives only in its own namespace: `fn fmt` leaves `fmt::Formatter` to the glob.
  A type parameter hides the import in its item, `fn f<fmt>(a: fmt)`, but for one that is in the item itself.
  A primitive type's name in the place of a type (`x: f32`, `f32::MAX`) is a use only of an import that gives a type or a module: the crate's pass says whether `use self::a::f32;` is of a function.
- **By a path**: `crate::path::Path` names the `use std::path::Path;` of a module `path`, and in edition 2015 every `use` and each `::name` starts at the crate's root, so both name an import there.
  A module that a `use` calls so counts as one of the name: after `use a as parser;`, `parser::Parser` names the `pub use parser::Parser;` of `a`. Only the name is compared, so another module `a` that is imported so keeps nagz silent too.
  The `use` may be in a body, in a macro's arguments or in a file that only a macro's `mod` loads.
  Three such names aren't read, so an import that only they reach is taken for unused: one in a macro's arguments after something else on its line than a bracket, a `;` or `pub` (`m!(x, use a as parser; ..)`),
  one that a macro of another crate writes, and one that a macro's call has (`use a as $name`).
- **In the crate**: the outline of a file keeps the names that nothing in it asks for. Of those the crate's pass asks the modules below, all of the crate for a `pub(crate) use`, the macros whose bodies have the name and that the module may
  call, and the files that a macro may load: none for a call of the file's own `macro_rules!` that writes no `mod`, no other call and no attribute. A name that stands alone in another file is the import only where
  a glob there leads to the import's module, by itself or through another module's: one of std's or of an enum gives nothing of the crate's. One that isn't seen, in a body around the name, in a macro's arguments or from another crate, may.
  One in another body, or in a module inside, gives the name nothing: a variable there that is called as the import is no use of it.
  So it is for another module in braces of the import's own file, unless that has a `use super::*;` that leads straight to the import. Beside the call of a macro the name counts as a use too, where a macro of the crate writes a glob.
  A macro of another crate that writes one isn't read, one of a package in the same tree or of the package's own library for its tests and binaries neither: a name that only such a glob gives is taken for unused.
- **In a body** rustc looks from the inside out (`src/unused_imports/locals.rs`): a name that a `let` before it, a parameter, a pattern around it or an item among the statements has is no use of an import called so, in the arguments of std's macros too.
  A `match` or an `if let` may compare with a constant of the crate, so a pattern there counts as a use but for an import of std's. So does any name under an attribute that may be a macro: rstest calls the function that a parameter is named as.
  A glob in a body nearer than that may give the import, so the name counts there, and where a macro is called nearer and one of the crate writes a glob. So does one in a macro's arguments that may be a type: after a `&` or an open `<`, say.
- **Never what may be a trait**, as its methods are used without its name. An import counts when it is seen to be something else: a module, a function, a constant or a variant by how it is written, a type of std's
  (`src/std-types.txt`, by `scripts/std-types.sh`) or an item of the crate. So `use serde::Deserialize;` and `use std::io::Read;` are left to `cargo check`, and so is an `as _`.
- **A `pub use`** counts where nothing exports it, as in rustc: it is in a body, or in a module that no `pub mod` and no `pub use` leads other crates to (`Names::open_modules`).
- **A glob** counts when it is of a module in braces in the same file, whose names are seen there: it is unused when all of them are. One that may give what isn't seen (a trait, a macro's call, a `use` that isn't private), or more than 64 names, is left to `cargo check`. So is one before a `pub` glob that may give the same and that other crates see, as rustc takes the first for exported then. A `pub` glob of std's or of a dependency in the manifest doesn't.
- **What only tests use** is unused in the build without them, as rustc says, with a message for each build. The one with tests has none when it would start at the same name and say nothing that the other doesn't.
- The message has the names that nagz is sure of. rustc's has those that may be traits too.

Fixtures, `python3 -I scripts/scoreboard.py fixtures --check` (2026-12-30, Linux, 4 vCPU, toolchain 1.100.1), against the rustc in clippy's driver, with every lint on in each:

| lint | both | nagz only (false positives) | clippy only (false negatives) |
|---|--:|--:|--:|
| `unused_imports` | 37 | 0 | 0 |

**crates.io**: `python3 -I scripts/offline_registry.py run --nagz target/debug/nagz --lints unused_imports --work DIR --target DIR --out result.json` on the 446 crates of a local cargo registry
(2026-12-27, Linux, 4 vCPU, clippy 1.100.1); 221 of them build offline. Both give 33 with the same line, column and message. nagz alone gives 173: 167 under a `cfg` that is off, 1 in test code, 4 in files that the build didn't read, and 1
that clippy has with one more name in its message. clippy alone gives 45.

**With half of the code gone**: published crates have few unused imports, so the bodies of two functions in three were emptied in 197 of those crates (a throwaway tool, not in the repository); 172 still build. By the name, both give 686, and
nagz alone 561: 356 under a `cfg`, 107 in files that weren't read and 98 in test code. None is unexplained. 59 of them have their name elsewhere in the file; the lines were listed and those that looked like a use were read: none was one. clippy alone gives 369: about three in four
begin with a capital, so may be a trait, 37 are globs and 8 are `as _`. The others weren't traced. The pinned simee, 1,632 files that clippy has nothing on, has no finding.

**Time**, against main at 2ed61ac (2026-12-27, 4 vCPU Intel Xeon @ 2.30GHz, 16 GB, Linux 6.18): **a run without a cache is 3% to 8% slower, whatever is on**, as the outline of a file has the names.
waaagh's 91 files take 1,986 M instructions on one thread with main's build and 2,035 M with this one (`valgrind --tool=cachegrind --cache-sim=no`). `scripts/speed.py table --reps 7 --threads 4 --default` on this repository's 711 files, where every lint is on, and on waaagh's 91:
no cache on one thread takes 1,741 to 1,826 ms and 231 to 248 ms, a cached run 90 to 119 ms and 26 to 25 ms. 7 of its 16 metrics are slower, 7 have no real difference and it can't tell for 2.
`scripts/speed.py targets` holds: simee with no cache needs 79.4 G instructions of the 81.0 G that the target allows (98%), and 77.6 G with main's build (96%).

### Seventh batch of #113: `dead_code` and `unused_macros`

Ported from rustc 1.100.1, in `src/unused_imports.rs`, as they ask what `unused_imports` does: does anything in reach have the name? They are at warn as in rustc, and in preview, and have no suggestion. With them each lint
that #113 gives to syntax or to names is ported, some in part; the table above has what is left to `cargo check`.

- **`dead_code`** is said of a private function, constant, static, struct, enum, union, trait or type alias of a module whose name nothing has but itself: its own body and the `impl`s of the type beside it are no use, as in rustc.
  A `pub` or `pub(crate)` item, a method, a field, a variant, an item in a body and one that only dead code names are left to `cargo check`.
- **`unused_macros`** is said of a `macro_rules!` without `#[macro_export]` that nothing calls or imports, in any file of the crate. Its own body is no use.
- **What only tests use** is unused in the build without them, as rustc says, and what only code of the same file under `cfg(not(test))` uses is unused in the one with them. An integration test has only that one, and an example only the other.
- **What only code under a `cfg` that is off uses** is unused too, for `unused_imports` as well, where the code is in the same file and the build here is known to lack it. A macro's call that a build lacks loads no file there.
- **Never under an attribute that may ask for it**: `#[no_mangle]`, `#[used]`, `#[test]`, a macro, or a derive that isn't std's.
- **Never of an item with a part that is allowed to be dead**: under an `allow` or an `expect` of `dead_code`, `unused` or `warnings`, a function in its body, a method or an `impl` of it is live to rustc, with what it names.

Fixtures, `python3 -I scripts/scoreboard.py fixtures --check` (2026-12-30, Linux, 4 vCPU, toolchain 1.100.1), against the rustc in clippy's driver, with every lint on in each:

| lint | both | nagz only (false positives) | clippy only (false negatives) |
|---|--:|--:|--:|
| `dead_code` | 27 | 0 | 0 |
| `unused_macros` | 6 | 0 | 0 |

The property tests drop a `dead_code` that clippy alone gives, as most of what they generate is `pub` in private modules; one that nagz alone gives still fails them.

**crates.io**: `python3 -I scripts/offline_registry.py run --nagz target/debug/nagz --lints dead_code unused_macros --work DIR --target DIR --out result.json` on the 533 crates of a local cargo registry (2026-12-30, Linux, 4 vCPU,
clippy 1.100.1); 268 of them build offline. Both give 23 with the same line, column and message. nagz alone gives 7: 5 under a `cfg` that is off and 2 in test code. clippy alone gives 295, 241 of them `dead_code`.
A first run had 4 that were wrong, all functions called as `f::<T>()` in a macro's arguments; that is fixed and has a test.

**With half of the code gone**, as for `unused_imports`: the bodies of two functions in three were emptied in 210 of those crates (a throwaway tool, not in the repository); 200 still build. Both give 664. nagz alone gives 230:
155 under a `cfg`, 63 in test code, 10 in files that weren't read, and 2 that the script can't explain, which are under a `cfg` of many lines. clippy alone gives 2,125, 2,115 of them `dead_code`.

**Time**, against main at a7658d8 (2026-12-30, 4 vCPU Intel Xeon @ 2.10GHz, 16 GB, Linux 6.18): waaagh's 117 files with no cache and every lint on take 4,586 M instructions on one thread with main's build and 4,634 M with this one, 1.1% more
(`valgrind --tool=cachegrind --cache-sim=no`). `scripts/speed.py table --reps 7 --threads 4 --default` on this repository's 723 files and on those 117 finds no real difference in 5 of its 16 metrics and can't tell for 8.
Three are slower, all on the 723: a cached run holds 41.7 MB in place of 40.6, and with one file changed it takes 1,020 ms in place of 849 and holds 56.8 MB in place of 45.9. That change adds a function that nothing calls, so nagz
now has a finding there, and looks for the name in every file that could have it.

### Batch 1 of #61: 23 lints

`cognitive_complexity`, `collapsible_else_if`, `disallowed_methods`, `exit`, `fn_params_excessive_bools`, `if_not_else`,
`ineffective_open_options`, `items_after_statements`, `manual_assert`, `map_unwrap_or`, `nonsensical_open_options`, `option_option`,
`permissions_set_readonly_false`, `ref_option_ref`, `struct_excessive_bools`, `struct_field_names`, `suspicious_open_options`,
`too_many_lines`, `undocumented_unsafe_blocks`, `unnecessary_literal_bound`, `unused_async`, `unused_async_trait_impl`, `unused_self`,
ported from clippy's source at its `rust-1.100.0` tag (there is none for 1.100.1), one file or more each under `src/syntax/`. Where
clippy asks for a type, nagz decides only when the code settles it (a literal `Some(..)`, a binding or parameter with a written type, a
chain from `OpenOptions::new()`, a function of the file with a written return type), and says nothing otherwise: `Lint::gap` has what
each misses. Where a macro may write what the lint looks for (`tokio::select!` has an `.await` that `unused_async` can't see), it is silent.

Fixtures (`fixtures/*.rs.txt`, which real clippy agrees with), run on 2026-12-21 on an Apple M3 Max, toolchain 1.100.1, after the
merge with batch 12, `python3 -I scripts/scoreboard.py fixtures --check` (the 23 rows of its table):

| lint | both | nagz only (false positives) | clippy only (false negatives) | |
|---|--:|--:|--:|---|
| `clippy::cognitive_complexity` | 82 | 0 | 0 | parity |
| `clippy::collapsible_else_if` | 24 | 0 | 0 | parity |
| `clippy::disallowed_methods` | 23 | 0 | 0 | parity |
| `clippy::exit` | 9 | 0 | 0 | parity |
| `clippy::fn_params_excessive_bools` | 10 | 0 | 0 | parity |
| `clippy::if_not_else` | 11 | 0 | 0 | parity |
| `clippy::ineffective_open_options` | 7 | 0 | 0 | parity |
| `clippy::items_after_statements` | 34 | 0 | 0 | parity |
| `clippy::manual_assert` | 9 | 0 | 0 | parity |
| `clippy::map_unwrap_or` | 58 | 0 | 0 | parity |
| `clippy::nonsensical_open_options` | 8 | 0 | 0 | parity |
| `clippy::option_option` | 32 | 0 | 0 | parity |
| `clippy::permissions_set_readonly_false` | 8 | 0 | 0 | parity |
| `clippy::ref_option_ref` | 9 | 0 | 0 | parity |
| `clippy::struct_excessive_bools` | 8 | 0 | 0 | parity |
| `clippy::struct_field_names` | 11 | 0 | 0 | parity |
| `clippy::suspicious_open_options` | 3 | 0 | 0 | parity |
| `clippy::too_many_lines` | 21 | 0 | 0 | parity |
| `clippy::undocumented_unsafe_blocks` | 79 | 0 | 3 |  |
| `clippy::unnecessary_literal_bound` | 19 | 0 | 0 | parity |
| `clippy::unused_async` | 29 | 0 | 0 | parity |
| `clippy::unused_async_trait_impl` | 2 | 0 | 0 | parity |
| `clippy::unused_self` | 50 | 0 | 1 |  |
| **the 23** | **536** | **0** | **4** | |

The four misses: `undocumented_unsafe_blocks` in three `unsafe` blocks in the arguments of `format!` and `write!`
(`fixtures/seeded/excessive_nesting.rs.txt:198` and `:199`, `fixtures/seeded/manual_c_str_literals.rs.txt:125`),
and `unused_self` on a `pub` method of a `pub` type in a private module that nothing re-exports
(`fixtures/seeded/missing_safety_doc.rs.txt:159`: clippy knows it isn't exported), which nagz has reported since it asks the crate (#42).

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

**On the tinkworks repositories** (the 17 then in `scoreboard/*.pin`, one since archived, at their pins, `python3 -I scripts/scoreboard.py corpus --all`, Linux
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
and a lint that needs a block's items looks at blocks that have one. The nagz-only findings on the 260 crates and the 17 repositories pinned then were the same
before and after those changes (54,718 lines of output compared).

### Batch 22 of #61: 8 lints

`await_holding_invalid_type`, `disallowed_fields`, `disallowed_macros`, `disallowed_types`, `missing_enforced_import_renames`,
`only_used_in_recursion`, `pointers_in_nomem_asm_block` and `self_only_used_in_recursion`, ported from clippy's source at its
`rust-1.100.0` tag, in `src/syntax/uses/`. The batch's ninth, `macro_metavars_in_unsafe`, is described with the lints of #43. The first five
say nothing without their list in `clippy.toml`. Where clippy asks for a type or for what a name resolves to, nagz decides
only when the code settles it, and `Lint::gap` has what each misses.

Fixtures (`fixtures/listed.rs.txt`, `fixtures/recursion.rs.txt`, whose marks are where clippy 1.100.1 fires), run on 2026-12-23 on an
Apple M3 Max, `python3 -I scripts/scoreboard.py fixtures --check` (the 8 rows of its table):

| lint | both | nagz only (false positives) | clippy only (false negatives) | |
|---|--:|--:|--:|---|
| `clippy::await_holding_invalid_type` | 11 | 0 | 0 | parity |
| `clippy::disallowed_fields` | 16 | 0 | 0 | parity |
| `clippy::disallowed_macros` | 47 | 0 | 0 | parity |
| `clippy::disallowed_types` | 36 | 0 | 0 | parity |
| `clippy::missing_enforced_import_renames` | 14 | 0 | 0 | parity |
| `clippy::only_used_in_recursion` | 30 | 0 | 0 | parity |
| `clippy::pointers_in_nomem_asm_block` | 13 | 0 | 0 | parity |
| `clippy::self_only_used_in_recursion` | 7 | 0 | 0 | parity |
| **the 8** | **174** | **0** | **0** | |

**On crates of a local cargo registry** (the same day and machine, clippy with `--offline`): 95 well-known crates, 47 of which built that way
(most of the others lack a dependency there), each with one `clippy.toml` that lists 30 types, 28 macros, 4 fields, 10 types for the awaits and
15 renames, common ones, so that there is much to find. By file, line, column and lint, on what clippy gives:

| lint | both | clippy only |
|---|--:|--:|
| `disallowed_types` | 11194 | 11151 |
| `disallowed_macros` | 5717 | 2328 |
| `disallowed_fields` | 96 | 85 |
| `missing_enforced_import_renames` | 393 | 69 |
| `self_only_used_in_recursion` | 7 | 0 |
| `only_used_in_recursion` | 1 | 0 |

Only nagz gives 11,564 more, in code that this build of clippy leaves out as far as the script can tell: tests, files that weren't read, and code
under a `cfg` or a feature that is off. It can't explain 2,263 in `tokio` and `hyper`, which built with no feature on. Three of the 11,564 are within 4 lines of findings of clippy's on both sides, and
each is under a `#[cfg(..)]` that is off. The sites of other crates that it can't explain (`mio`, `portable-atomic`, `tlx-sema`) were
read: they are in items and modules under a `cfg`. What only clippy gives: 9,099 of the 11,151 types are in files with a glob import, which
may give a name another meaning; others are derives, code in a `macro_rules!`, and macros in a file with a `macro_rules!` of their name.
`await_holding_invalid_type` and `pointers_in_nomem_asm_block` found nothing on either side there: only the fixtures speak for them.

**Time**, `python3 -I scripts/speed.py table --before <main's release nagz> --after <this branch's> --large <simee> --small <tot at its pin> --reps 7
--threads 4` (main at d0594f4), same machine and day, findings the same: simee's 1,833 files with no cache take 2273 to 2299 ms (+1.1%) on 4 threads and
7487 to 7698 ms (+2.8%) on one, with 1.7% more instructions; cached 236 to 238 ms. tot's 73 files take 72.0 to 73.1 ms and 18.7 to 18.6 ms cached.
The five lints with a list allocate nothing while it is empty.

### Batch 12 on crates.io and on the tinkworks repositories

The 26 lints of batch 12 (the doc, name, import, lifetime, number and item lints; `macro_use_imports` says nothing, and its
`Lint::gap` says why) were compared with clippy 1.100.1 on 2026-12-21 on a 4 vCPU, 4 GB Linux VM (Intel Xeon @ 3.60GHz). Every
finding is `(file, line, column, lint, message)`, with every lint at warn wherever it fires (`--force-warn` on both sides).

- **crates.io**: `python3 -I scripts/offline_registry.py run --nagz target/release/nagz --lints <the 26> --work DIR --target DIR --out
  result.json`, then `scripts/offline_registry.py table --out result.json`, over the 901 crates of the VM's cargo registry; the ones that build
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
  reachable (since #42 one of the same file is followed) or a feature that clippy was given and nagz's default doesn't have.
- **The tinkworks repositories** at the pins of `scoreboard/*.pin` (main on 2026-12-20): `python3 -I scripts/scoreboard.py corpus
  ci-setup ci-verdict erk lock-rules mek nagz one-unit pgmem pgmig release-plan repo-rules reseetz rust-build tot`, the
  `force-warn` table. At `fd91f17`: 14 repositories, 0 findings that clippy doesn't give. Both give `doc_markdown` 198, `many_single_char_names`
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
runs nagz on one thread over six files, five of its own as they were at 05c0866 and `kinds.rs.txt`, written for the test (`tests/speed/corpus/`, which no change edits),
and counts the calls of each lint and the allocations in them, with the lints of `ON_DEMAND` (`src/syntax/scan.rs`) on: off, they look at nothing. The parser's tree allocates every node and token that a walk
visits, so a lint that looks at more counts more. Work that allocates nothing, such as a search in a string, isn't seen.

Lints are called through `work::metered`, which is nothing outside the tests. `tests/speed/record.toml` has a line for each
meter: its count, the names of its lints and, where needed, `why`. Each lint is in one line; `also` names those of other lines
that have a part in the meter. `cargo t` fails when

- a meter counts over 2% more than its line, or one with no lint, such as `rest`, over half the `budget` more,
- a meter has no line, or a lint is in none or in two,
- a lint finds something in the fixtures while the innermost meter is one whose line doesn't name it: it is called without
  `metered`, which leaves it in `rest`, or its cost would be hidden in another's line,
- a line names a lint that finds nothing in that meter in the fixtures,
- a line has more than the `budget` for each of its lints and no `why`.

`NAGZ_SPEED_UPDATE=1 cargo t no_meter_counts` writes the counts; the names of the lints and the `why` are written by hand. On a
pull request CI compares the lines with the base's (`scripts/speed.py record --base REV`): one goes up only with a new
`why`, or by the budget of the lints it got. CI prints the table in the run's summary. `NAGZ_SPEED_ON=DIR cargo t
no_meter_counts --no-capture` prints it for a workspace of yours, and judges nothing.

One walk feeds the lints of `src/syntax/`. `FAMILIES` (`src/syntax/mod.rs`) has a line for each family with the kinds of node
that it is for: those that `wants` beside its `check` says, or for a small one those said there. A family is called on nodes of
those kinds alone. The walk (`src/syntax/walk.rs`) looks for them in the parser's green tree and makes a `SyntaxNode`, which is
an allocation, only of a node that some lint wants and of those around it. A kind that a `check` looks at and its `wants` leaves
out would be a lint that never fires, so a test runs every such family on all nodes of the fixtures and wants the same findings.
What a lint needs of a whole file it reads once, with `walk::nodes` and the kinds it needs, or adds to the names in `scan.rs`.

The owner set speed targets on 2026-12-20, to hold until nagz is at parity with clippy (#68). CI's job `speed` checks them on every pull
request, on simee at its pin of 2026-12-19 and on lock-rules:

| workspace | no cache, 4 threads | cached | one file changed (`--base`) | peak memory |
|---|--:|--:|--:|--:|
| large (1,833 files) | at most 2 s | at most 0.25 s | at most 1 s | at most 256 MB |
| lock-rules (11 files) | at most 0.1 s | | | at most 32 MB |

```bash
scripts/speed.py targets --nagz target/release/nagz   # Linux on x86-64, with valgrind; fetches the two workspaces
```

It counts the instructions of a release build with valgrind's cachegrind, so the speed of the machine doesn't matter, and exits 1 when
a run needs more than its target allows. `tests/speed/targets.toml` says how a target in seconds became one in instructions: from the
build that the times of 2026-12-20 are of. Valgrind runs one thread at a time, so the large run without a cache is counted in parts at
the same time, one for each core: each finds all files but its own in a cache, and what every part repeats is taken off. For
212905f that gives 45.35 G, where one whole run counted 45.87 G. A change that brings a run near its target makes something cheaper; the numbers there don't go up for it.

Measured on 2026-12-25 on 4 vCPU and 15 GB, Linux 6.18, valgrind 3.22, with every lint in preview on (222), `scripts/speed.py targets`:

| run | the target allows | 212905f, 85 lints | with the change below, 222 lints |
|---|--:|--:|--:|
| large, no cache | 80.98 G | 45.35 G | 73.65 G (91%) |
| large, cached | 5.01 G | 4.01 G | 4.04 G (81%) |
| large, one file changed | 4.55 G | 0.57 G | 1.37 G (30%) |
| lock-rules, no cache | 1.25 G | 0.39 G | 0.65 G (52%) |

The cached run was over its target, at 5.35 G: a file's key in the cache hashed the text of its package's whole configuration, which grows
with every lint, once for each file. It is hashed once for each configuration now, and the keys are the same.

Times are for people to read. A pull request that ports lints or changes the engine shows this table:

```bash
scripts/speed.py table --before <main's target/release/nagz> --after target/release/nagz --large <checkout> --small <checkout>
```

It checks the lints in preview too; `--default` measures what a codebase without a table gets. Each run is written as a
[perf-report](https://github.com/tinkworks/perf-report) report, and `perf-report compare --within 5` says of the time and the peak memory of each kind
of run on each workspace whether it is FASTER, SLOWER or has NO REAL DIFFERENCE. CAN'T TELL is no pass: too few runs (these 16
metrics take 6 of each build at least, and `--reps` is 10 if not given, 20 at most) or more noise than 5%, and the script exits 3. Processor time and, on
macOS, instructions are medians below it, until perf-report compares counts (tinkworks/perf-report#6). `--out DIR` keeps the reports. The script
builds perf-report once, from the commit it pins, as there is no release yet (tinkworks/perf-report#4). The tables below are from before it did so: their medians say nothing about noise. On Linux their
peak memory of a small workspace is the script's own, not nagz's: it was counted as the program's until this was fixed.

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

The kinds of node (#68), measured on 2026-12-23, Apple M3 Max, 16 cores, load 21, 184 lints, release builds, `scripts/speed.py table
--reps 7`, main at d0594f4 before and this change after, on simee at its pin and on lock-rules. The machine was busy, so read the
instructions, which without a cache vary by under 1%, and not the times:

| workspace | no cache, 4 threads | cached | one file changed (`--base HEAD`) | peak memory, no cache |
|---|--:|--:|--:|--:|
| large (1,833 files) | 125.4 to 90.4 G instructions (-28%) | 4.2 to 4.1 G | 1.49 to 1.46 G | 147 to 154 MB |
| small (11 files) | 1,123 to 844 M instructions (-25%) | 52 to 52 M | 1,297 to 995 M (-23%) | 11 to 11 MB |

**The releases for Linux** are musl builds, and musl's allocator has one lock for all threads. They have mimalloc instead
(`Cargo.toml`), without huge pages, which doubled the memory of a run on a few files. Measured on 2026-12-26, Intel Xeon @ 2.10GHz, 4 vCPU,
15 GB, Linux 6.18, 4 threads, `cargo build --release --target x86_64-unknown-linux-musl`, main at faf9c2f before and this change after, in turn;
medians of 5 runs of `nagz . --preview all -W clippy::pedantic --message-format short`, and with `--types` (a build with the feature, the build scripts and proc macros
built) of 3 on clap_builder and 2 on waaagh with the three lints of "Types", In CI. The output is the same in every run:

| workspace | before | after | a build for glibc | peak memory |
|---|--:|--:|--:|--:|
| find-msvc-tools 0.1.18 (11 files) | 0.12 s | 0.02 s | | 15 to 15 MiB |
| tinkworks/waaagh at 190af4e | 1.90 s | 0.12 s | | 20 to 35 MiB |
| nagz (278 files) | 9.84 s | 0.47 s | | 54 to 85 MiB |
| clap_builder 4.6.10, `--types` | 6.6 s | 4.0 s | 4.1 s | 629 to 631 MiB |
| tinkworks/waaagh at 190af4e, `--types` | 57.5 s | 21.7 s | 24.4 s | 1,652 to 1,628 MiB |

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
