#!/usr/bin/env python3
"""The parity scoreboard: nagz against real clippy, per lint, over a corpus (docs: README, scoreboard/).

    scripts/scoreboard.py fixtures [--check] [--update] [--out DIR]
    scripts/scoreboard.py corpus NAME.. | --all [--check] [--update] [--checkouts DIR] [--jobs N] [--out DIR]
    scripts/scoreboard.py corpora
    scripts/scoreboard.py replay REPO [--prs] [--since DATE] [--until REV] [--grep RE | --every] [--limit N] [--check] [--update]

NAGZ=path uses that nagz binary and builds nothing.

Both tools run on the same tree at the same levels, nagz with the lints in preview too: clippy from the pinned toolchain, nagz from
`debug/nagz` in cargo's target directory (built if missing). A finding is (file, line, lint); two on one line count once.
For each lint it counts findings both give, findings only nagz gives (false positives) and findings
only clippy gives (false negatives). Writes DIR/<corpus>.json and DIR/<corpus>.md (default
<target directory>/scoreboard).

`fixtures` builds one crate of every fixtures/**/*.rs.txt, with every lint a fixture marks (`//~ lint`)
at warn, checks that clippy fires exactly where the marks are. Findings of clippy's that no mark names are listed and counted too (so the fixtures are true), and with
--check compares with scoreboard/fixtures.json: a lint that was at parity (and fired) and no longer is fails the run.
--update writes that file.
It also compares what the two suggest for each finding, and what `cargo clippy --fix` and `nagz --fix` write of the fixtures of each lint
that nagz has suggestions for: with --check, one that differs fails the run. Where nagz has no suggestion and clippy does is listed.
Help that clippy gives without an edit is compared in the same way.

`corpus` runs on real repositories. Each is a file scoreboard/NAME.pin: its first line is the commit and the GitHub
repository, and each line after it is one clippy run as `DIR: ARGS`, the workspace's directory and the arguments that
the repository's own CI gives (`.: --all-targets --profile ci` when there is none). It fetches the commit into
DIR/NAME (default nagz-checkouts in the system's temporary directory; never below this repository, whose clippy.toml
clippy would read for a checkout that has none), runs clippy as each line says and nagz with the same arguments, and compares the two
run by run: a finding that nagz gives in a run whose build leaves its code out is a false one, though clippy gives it in
another. It does that twice:
- levels: at the repository's own lint levels.
- force-warn: every ported lint at every place it fires, one an attribute or Cargo.toml allows too (rustc's
  --force-warn). Repositories allow most of their sites, so this is what shows a miss among them.
What nagz names as unchecked, since it hangs on a `cfg` that it can't evaluate (exit 4), is counted beside the table. Where clippy
gives such a finding, it is one that only clippy gives.
scoreboard/NAME.json is the recorded result, every disagreeing site by name, for each kind of host it was recorded
on: what a `cfg` turns off differs between them. --check fails when a lint has a disagreeing site that the record
doesn't, when fewer findings agree than it says, when more are unchecked, or when it has none for this host, and prints the record that --update would
write to stderr. A lint ported since the record
was made is named and not checked: --update, which writes this host's record, adds it.
One corpus that can't be fetched or built fails the run, after the others ran. `corpora` prints the names as JSON.

`replay` measures recall on the findings that had to be fixed (#16). In REPO, a git clone, it finds fix commits: a
commit C whose parent P has clippy findings that C removed. Findings are counted by file, lint and line text, so a
moved line isn't a fix; a reworded line or a renamed file is, a known limit. B is where P's change starts: P's merge
base with main for a pull request's commit, P's parent on main. A fixed finding counts only when P's change added it
(B has fewer by that key); the rest are listed as fixed at the base, which `nagz --base B` rightly doesn't report.
For each fix it runs `nagz --base B` on P, in each workspace, and records per lint: fixed, caught (of those, the ones
nagz reports as added), missed, and extra (what nagz adds at P in the same packages that clippy doesn't report at P).
Clippy runs only on P's packages that C changed, per workspace, at the repository's own levels (`--profile ci` when it
has one); its answers are kept by toolchain and tree in DIR/replay-cache.json (a build that didn't finish isn't kept).
Candidates are the non-merge commits on main and, with --prs, on every pull request (`refs/pull/*/head`, fetched
without blobs), up to --until's commit date (default scoreboard/simee.pin, so the set doesn't move), whose message
matches --grep (default `clippy`; --every takes all), which touch a `.rs`, `Cargo.toml` or `clippy.toml`, and whose
patch no earlier candidate had. A commit where a build or nagz fails is skipped and listed. Writes
DIR/<repo>-replay.{json,md}. --check fails when a lint's recall fell below scoreboard/<repo>-replay.json's (and when
that file is missing); --update writes it.
"""
import argparse, concurrent.futures, difflib, json, os, pathlib, posixpath, re, shutil, subprocess, sys, tempfile, tomllib

REPO = pathlib.Path(__file__).resolve().parent.parent
# clippy gives the findings of these no place: they are about the packages that `cargo metadata` has. nagz's are in a manifest. Where a
# corpus is compared, each of them is one finding of the whole run; the fixtures compare the messages (`said_of_packages`).
OF_THE_PACKAGES = {
    "clippy::cargo_common_metadata",
    "clippy::negative_feature_names",
    "clippy::redundant_feature_names",
    "clippy::wildcard_dependencies",
}
TOOLCHAIN = tomllib.loads((REPO / "rust-toolchain.toml").read_text())["toolchain"]["channel"]
# rustc lints beside clippy's that nagz ports.
RUSTC_LINTS = {
    "dead_code",
    "deprecated",
    "ellipsis_inclusive_range_patterns",
    "non_camel_case_types",
    "non_snake_case",
    "non_upper_case_globals",
    "path_statements",
    "redundant_semicolons",
    "unexpected_cfgs",
    "unsafe_code",
    "unused_attributes",
    "unused_braces",
    "unused_doc_comments",
    "unused_imports",
    "unused_labels",
    "unused_macros",
    "unused_parens",
    "while_true",
}
# The fixtures whose module isn't `pub`: clippy doesn't look for `single_component_path_imports` in a `pub` one. A
# `pub use` exports their items all the same, which `missing_safety_doc` needs.
PRIVATE = {"expansions_beside_calls", "single_component_path_imports", "violations"}


def env():
    e = dict(os.environ, RUSTUP_TOOLCHAIN=TOOLCHAIN, CARGO_INCREMENTAL="0", CARGO_PROFILE_DEV_DEBUG="0")
    e.pop("RUSTFLAGS", None)
    return e


class Failed(Exception):
    """One corpus has no result; the others may."""


def run_clippy_in(root, args):
    """cargo clippy's JSON messages in `root`, and the (file, line, lint) set in them."""
    r = subprocess.run(["cargo", "clippy", "--message-format=json", "--quiet", *args],
                       cwd=root, env=env(), capture_output=True, text=True)
    found = parse_clippy(r.stdout, root)
    if found is None:
        rendered = [m["message"]["rendered"] for m in messages(r.stdout) if m.get("reason") == "compiler-message" and m["message"]["level"] == "error"]
        raise Failed(f"clippy did not finish in {root}:\n" + "\n".join(rendered)[:3000] + r.stderr[-3000:])
    return r.stdout, found


def clippy(root, extra):
    """The set of (file, line, lint) clippy reports in `root`."""
    return run_clippy_in(root, ["--all-targets", *extra])[1]


def said_of_packages(stdout):
    """What cargo's or nagz's JSON messages say of packages: {(lint, message, the help that isn't a link or about levels): (file, line)}."""
    out = {}
    for m in messages(stdout):
        # cargo's messages have rustc's in them; nagz's are like rustc's.
        m = m["message"] if isinstance(m.get("message"), dict) else m
        code = (m.get("code") or {}).get("code")
        if code in OF_THE_PACKAGES:
            helps = tuple(c["message"] for c in m["children"] if c["level"] == "help" and not c["message"].startswith(("for further", "to override")))
            at = next(((s["file_name"], s["line_start"]) for s in m["spans"] if s["is_primary"]), ("", 0))
            out[code, m["message"], helps] = at
    return out


def messages(stdout):
    """cargo's JSON messages."""
    for line in stdout.splitlines():
        try:
            m = json.loads(line)
        except ValueError:
            continue
        if isinstance(m, dict):
            yield m


def parse_clippy(stdout, root):
    """The (file, line, lint) set in clippy's JSON messages; None when the build didn't finish."""
    found, rootp = set(), str(root.resolve()) + "/"
    ok = False
    for m in messages(stdout):
        if m.get("reason") == "build-finished":
            # A compile error ends the build with success false: what it reported is not the whole answer.
            ok = m.get("success") is not False
        if m.get("reason") != "compiler-message":
            continue
        code = (m["message"].get("code") or {}).get("code") or ""
        if not (code.startswith("clippy::") or code in RUSTC_LINTS):
            continue
        spans = [s for s in m["message"]["spans"] if s["is_primary"]]
        if not spans:
            continue
        f = spans[0]["file_name"]
        # A `#[path = "../x.rs"]` module keeps its `..` in rustc's name for it.
        f = posixpath.normpath(f[len(rootp):] if f.startswith(rootp) else f)
        if code in OF_THE_PACKAGES:
            found.add(("Cargo.toml", 0, code))
            continue
        if f.startswith(("/", "../", "target/")):
            continue
        found.add((f, spans[0]["line_start"], code))
    return found if ok else None


def compiled(root, stdout):
    """The files of `root` that a clippy run read, its manifest among them: the dep-info beside each artifact in its JSON messages, so
    nothing that another run left in the target directory counts."""
    found, rootp = set(), str(root.resolve()) + "/"
    for m in messages(stdout):
        if m.get("reason") != "compiler-artifact" or not m["target"]["src_path"].startswith(rootp):
            continue
        for name in m["filenames"]:
            f = pathlib.Path(name)
            if f.suffix == ".rmeta":
                infos = [f.with_name(f.stem.removeprefix("lib") + ".d")]
            elif "custom-build" in m["target"]["kind"]:
                infos = sorted(f.parent.glob("*.d"))
            else:
                continue
            for d in infos:
                for path in re.findall(r"(?:^|\s)(\S+\.rs)\b", d.read_text()):
                    path = posixpath.normpath(path.removeprefix(rootp))
                    if not path.startswith(("/", "../", "target/")):
                        found.add(path)
    if not found:
        raise Failed(f"no dep-info for {root}: can't tell which files clippy compiled")
    # It read the manifest there too, for `lint_groups_priority`.
    return found | {"Cargo.toml"}


def only_lints(returncode, stderr, undecided=None):
    """Whether all that nagz didn't check (exit 4) is lints it doesn't port, which the comparison leaves out: `AT_DENY` in
    src/preview.rs has the words. With the set `undecided`, also the places that hang on a `cfg` it can't evaluate (`UNDECIDED` in
    src/tree.rs), which are added to it."""
    errors = [line for line in stderr.splitlines() if line.startswith("error: ")]
    for e in errors:
        m = re.match(r"error: (.+) wasn't checked: whether `([^`]+)` is there depends, for line ([\d, ]+), on a `cfg` that nagz can't evaluate", e)
        if m and undecided is not None:
            undecided |= {(m[1], int(line), m[2]) for line in m[3].split(", ")}
        elif "it has these lints at deny, and nagz didn't check them" not in e:
            return False
    return returncode == 4 and bool(errors)


def nagz(root, binary, extra=(), soft=False, undecided=None):
    """nagz's (file, line, lint) set, of the lints in preview too; with soft, None when it failed rather than ending the run. `undecided`
    is `only_lints`'s."""
    r = subprocess.run([str(binary), str(root), "--preview", "all", *extra], capture_output=True, text=True)
    found, path = set(), None
    for line in r.stdout.splitlines():
        m = re.match(r"\s+--> (.+):(\d+):(\d+)$", line)
        if m:
            path = (m[1], int(m[2]))
        m = re.match(r"\s+= note: `([^`]+)`", line)
        if m and path:
            found.add(("Cargo.toml", 0, m[1]) if m[1] in OF_THE_PACKAGES else (path[0], path[1], m[1]))
    if r.returncode not in (0, 1) and not only_lints(r.returncode, r.stderr, undecided):
        if soft:
            print(f"  nagz failed ({r.returncode}): {r.stderr.strip()[-400:]}", file=sys.stderr)
            return None
        raise Failed(f"nagz failed ({r.returncode}):\n{r.stderr[-2000:]}")
    return found


def suggestions(lines):
    """What the diagnostics in `lines`, rustc's JSON, suggest: by file, line, column and lint, the help and the edits of each suggestion."""
    out = {}
    for m in lines:
        m = m.get("message") if m.get("reason") == "compiler-message" else m
        code = isinstance(m, dict) and (m.get("code") or {}).get("code")
        at = [s for s in m["spans"] if s["is_primary"]] if code else []
        if not at:
            continue
        found = []
        for child in m["children"]:
            edits = sorted((s["byte_start"], s["byte_end"], s["suggested_replacement"], s["suggestion_applicability"])
                           for s in child["spans"] if s["suggested_replacement"] is not None)
            if edits:
                found.append((child["message"], edits))
        out[at[0]["file_name"], at[0]["line_start"], at[0]["column_start"], code] = found
    return out


def helps(lines):
    """What the diagnostics in `lines` say in a help without an edit: by file, line, column and lint. Clippy's link to its page is none."""
    out = {}
    for m in lines:
        m = m.get("message") if m.get("reason") == "compiler-message" else m
        code = isinstance(m, dict) and (m.get("code") or {}).get("code")
        at = [s for s in m["spans"] if s["is_primary"]] if code else []
        if at:
            said = [c["message"] for c in m["children"] if c.get("level") == "help" and all(s["suggested_replacement"] is None for s in c["spans"])]
            out[at[0]["file_name"], at[0]["line_start"], at[0]["column_start"], code] = [s for s in said if not s.startswith("for further information visit ")]
    return out


def compare_helps(theirs, ours):
    """The findings that both have where nagz's help without an edit isn't clippy's; and those where it has none and clippy does."""
    both = {at: (theirs[at], ours[at]) for at in theirs.keys() & ours.keys()}
    return {at for at, (their, our) in both.items() if our and their != our}, {at for at, (their, our) in both.items() if their and not our}


def compare_suggestions(theirs, ours):
    """The findings that both have where nagz suggests something else than clippy; and those where it suggests nothing and clippy does,
    of the lints that nagz has suggestions for."""
    both = {at: (theirs[at], ours[at]) for at in theirs.keys() & ours.keys()}
    has = {at[3] for at, found in ours.items() if found}
    wrong = {at for at, (their, our) in both.items() if our and their != our}
    return wrong, {at for at, (their, our) in both.items() if their and not our and at[3] in has}


def nagz_json(root, binary):
    r = subprocess.run([str(binary), str(root), "--preview", "all", "--message-format", "json"], capture_output=True, text=True)
    if r.returncode not in (0, 1) and not only_lints(r.returncode, r.stderr):
        raise Failed(f"nagz failed ({r.returncode}):\n{r.stderr[-2000:]}")
    said = list(messages(r.stdout))
    return suggestions(said), helps(said)


def uses_a_crate(fixture):
    """Whether a fixture uses one of fixtures/dependencies.toml. Few do, and to build them is most of the time that a small crate takes."""
    return re.search(r"\b(regex|serde|tracing)\b", fixture.read_text()) is not None


def fixed(lint, members, edition, config, binary):
    """The files of a crate of the fixtures `members`, with `lint` alone at warn, as `cargo clippy --fix` leaves them and as `nagz --fix`
    does, and those that nagz says an edit would break: clippy, told to keep such code, writes them. A fixture may not compile once it is
    fixed: it is there to be linted."""
    left, broken, alone = [], set(), ["-A", "clippy::all", "-W", lint]
    for fix in (["cargo", "clippy", "--fix", "--allow-no-vcs", "--broken-code", "--all-targets", "--quiet", "--", "--cap-lints=warn", "-A", "unused", "-A", "mismatched_lifetime_syntaxes", "-A", "missing_abi", *alone],
                [str(binary), ".", "--fix", "--allow-no-vcs", "--preview", lint, *alone]):
        with tempfile.TemporaryDirectory() as d:
            d = pathlib.Path(d)
            write_fixture_crate(d, 0, edition, config, members, [lint])
            # The levels that a fixture sets for itself would turn other lints on, which fix the same lines.
            for f in (d / "src").rglob("*.rs"):
                f.write_text(re.sub(r"^#!\[(allow|warn|deny)\([^\]]*\)\]", "", f.read_text(), flags=re.M))
            if not any(map(uses_a_crate, members)):
                manifest = d / "Cargo.toml"
                manifest.write_text(manifest.read_text().split("[dependencies]")[0])
            r = subprocess.run(fix, cwd=d, env=env(), capture_output=True, text=True)
            if fix[0] != "cargo":
                broken |= set(re.findall(r"^error: (\S+) wasn't fixed: it wouldn't parse", r.stderr, re.M))
            if fix[0] != "cargo" and r.returncode not in (0, 1) and not broken:
                raise Failed(f"nagz --fix failed on {lint} ({r.returncode}):\n{r.stderr[-2000:]}")
            left.append({f.relative_to(d).as_posix(): f.read_text() for f in (d / "src").rglob("*.rs")})
    return *left, broken


def compare_fixes(files, marks, lints, missing, binary):
    """What `nagz --fix` and `cargo clippy --fix` write of the fixtures that mark each of `lints`, those that use no crate if there are any: (how many files are the same, those that
    aren't). A file with a finding in `missing`, which nagz has no suggestion for, is left out, and one that an edit would break."""
    def one(lint):
        named = [f for f in files if any(lint == m for _, m in marks.get(f.name.removesuffix(".rs.txt"), ()))]
        named = [f for f in named if not uses_a_crate(f)] or named
        same, differ = 0, []
        for (edition, config), members in fixture_groups(named):
            theirs, ours, broken = fixed(lint, members, edition, config, binary)
            for path in sorted(theirs):
                name = re.sub(r"^g\d+_", "", pathlib.Path(path).name)
                if (name, lint) in missing or path in broken or path == "src/lib.rs":
                    continue
                same += theirs[path] == ours[path]
                if theirs[path] != ours[path]:
                    diff = difflib.unified_diff(theirs[path].splitlines(), ours[path].splitlines(), f"clippy/{path}", f"nagz/{path}", lineterm="", n=0)
                    differ.append(f"{lint}:\n" + "\n".join(list(diff)[:20]))
        return same, differ
    with concurrent.futures.ThreadPoolExecutor(os.cpu_count()) as pool:
        results = list(pool.map(one, sorted(lints)))
    return sum(same for same, _ in results), [d for _, differ in results for d in differ]


def target_directory():
    """Where cargo puts this checkout's build output: CARGO_TARGET_DIR, a cargo config's build.target-dir, or target/."""
    r = subprocess.run(["cargo", "metadata", "--format-version", "1", "--no-deps", "--offline"],
                       cwd=REPO, env=env(), capture_output=True, text=True)
    if r.returncode != 0:
        sys.exit(f"cargo metadata: can't find the target directory: {r.stderr.strip()[-400:]}")
    return pathlib.Path(json.loads(r.stdout)["target_directory"])


def nagz_binary():
    if os.environ.get("NAGZ"):
        return pathlib.Path(os.environ["NAGZ"]).resolve()
    # cargo says where it put the binary, whatever build.target, CARGO_BUILD_TARGET or the target directory say.
    r = subprocess.run(["cargo", "build", "--locked", "--quiet", "--bin", "nagz", "--message-format=json"],
                       cwd=REPO, env=env(), capture_output=True, text=True)
    if r.returncode != 0:
        sys.exit(f"cargo build --bin nagz failed: {r.stderr.strip()[-400:]}")
    for line in r.stdout.splitlines():
        try:
            m = json.loads(line)
        except ValueError:
            continue
        if m.get("reason") == "compiler-artifact" and m["target"]["name"] == "nagz" and "bin" in m["target"]["kind"] and m.get("executable"):
            return pathlib.Path(m["executable"])
    sys.exit("cargo build --bin nagz reported no executable")


def table(clip, ngz):
    lints = {}
    for kind, items in (("clippy", clip), ("nagz", ngz)):
        for f, l, lint in items:
            e = lints.setdefault(lint, {"both": 0, "nagz_only": 0, "clippy_only": 0, "nagz_only_at": [], "clippy_only_at": []})
            other = ngz if kind == "clippy" else clip
            if (f, l, lint) in other:
                e["both"] += kind == "clippy"
            elif kind == "nagz":
                e["nagz_only"] += 1
                e["nagz_only_at"].append(f"{f}:{l}")
            else:
                e["clippy_only"] += 1
                e["clippy_only_at"].append(f"{f}:{l}")
    for e in lints.values():
        e["nagz_only_at"].sort()
        e["clippy_only_at"].sort()
    return dict(sorted(lints.items()))


def joined(pairs):
    """One (clippy, nagz) pair of finding sets for `table`, from the pair of each run. A finding counts as agreed only when no
    run disagrees on it: one that nagz gives in a run whose build leaves its code out is nagz's alone, though clippy gives it in another."""
    wrong = {x for theirs, ours in pairs for x in ours - theirs}
    missed = {x for theirs, ours in pairs for x in theirs - ours} - wrong
    found = {x for pair in pairs for one in pair for x in one}
    return found - wrong, found - missed


def markdown(title, meta, lints):
    out = [f"## {title}", "", meta, "", "| lint | both | nagz only (false positives) | clippy only (false negatives) | |", "|---|--:|--:|--:|---|"]
    t = [0, 0, 0]
    for name, e in lints.items():
        parity = e["nagz_only"] == 0 and e["clippy_only"] == 0
        out.append(f"| `{name}` | {e['both']} | {e['nagz_only']} | {e['clippy_only']} | {'parity' if parity else ''} |")
        t = [t[0] + e["both"], t[1] + e["nagz_only"], t[2] + e["clippy_only"]]
    out.append(f"| **all** | **{t[0]}** | **{t[1]}** | **{t[2]}** | |")
    return "\n".join(out) + "\n", t


def version(cmd):
    return subprocess.run(cmd, env=env(), capture_output=True, text=True).stdout.strip()


def write(out, name, title, corpus, lints):
    meta = f"{corpus}; {version(['cargo', 'clippy', '--version'])}; toolchain {TOOLCHAIN}."
    md, totals = markdown(title, meta, lints)
    out.mkdir(parents=True, exist_ok=True)
    (out / f"{name}.md").write_text(md)
    doc = {"corpus": corpus, "toolchain": TOOLCHAIN, "clippy": version(["cargo", "clippy", "--version"]),
           "totals": {"both": totals[0], "nagz_only": totals[1], "clippy_only": totals[2]}, "lints": lints}
    (out / f"{name}.json").write_text(json.dumps(doc, indent=2) + "\n")
    print(md)
    return doc


def beside_a_fixture(f):
    """Whether `f` is in a directory, at any depth, that holds the files of a fixture."""
    return any(
        (REPO / p).with_name(p.name + ext).is_file() for p in f.relative_to(REPO).parents if p.name for ext in (".rs.txt", ".toml.txt")
    )


def fixture_group(f):
    """The edition and the clippy.toml a fixture is compiled with: a fixture in a directory `edition-2021`, and one with a
    `<name>.clippy.toml` beside it, each have a crate of their own."""
    edition = next((p.name.removeprefix("edition-") for p in f.parents if p.name.startswith("edition-")), "2024")
    toml = f.with_name(f.name.removesuffix(".rs.txt") + ".clippy.toml")
    return edition, toml.read_text() if toml.is_file() else ""


def fixture_groups(files):
    """The fixtures that share a crate, by its edition and clippy.toml: the plain one first."""
    groups = {}
    for f in files:
        groups.setdefault(fixture_group(f), []).append(f)
    return sorted(groups.items(), key=lambda g: g[0] != ("2024", ""))


def write_fixture_crate(d, number, edition, config, members, lints):
    """The crate number `number` of the fixtures `members` in the directory `d`, with `lints` at warn; the names of its modules, and
    which of them are programs."""
    (d / "src").mkdir()
    # The first crate's files keep their names, the others' are told apart by a prefix.
    prefix = f"g{number}_" if number else ""
    plain = [f.name.removesuffix(".rs.txt").replace("-", "_") for f in members]
    names = [prefix + n for n in plain]
    # A fixture that starts with `// bin` is a program of its own, which has an entry point: src/bin/NAME.rs.
    programs = {n for f, n in zip(members, names) if f.read_text().startswith("// bin")}
    (d / "src/bin").mkdir()
    for f, n in zip(members, names):
        shutil.copy(f, d / "src" / ("bin" if n in programs else "") / f"{n}.rs")
        loaded = f.with_name(f.name.removesuffix(".rs.txt"))
        for x in sorted(p for p in loaded.rglob("*") if p.is_file()):
            to = d / "src" / n / x.relative_to(loaded)
            to.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy(x, to.with_name(to.name.removesuffix(".txt") if to.name.endswith(".rs.txt") else to.name))
    (d / "src/lib.rs").write_text("".join(f"mod {n};\npub use {n}::*;\n" if p in PRIVATE else f"pub mod {n};\n" for p, n in zip(plain, names) if n not in programs))
    levels = "".join(f'{l.split("::")[1]} = "warn"\n' for l in lints if l.startswith("clippy::"))
    rustc = "".join(f'{l} = "warn"\n' for l in lints if not l.startswith("clippy::"))
    (d / "Cargo.toml").write_text(f'[package]\nname = "fixture"\nversion = "0.0.0"\nedition = "{edition}"\n[lints]\nworkspace = true\n[workspace]\n[workspace.lints.rust]\n{rustc}[workspace.lints.clippy]\n{levels}[dependencies]\n{(REPO / "fixtures/dependencies.toml").read_text()}')
    if config:
        (d / "clippy.toml").write_text(config)
    return names, programs


def fixtures(args):
    # `x/` beside the fixture `x.rs.txt` holds the files that it loads: copied beside it, and no fixtures of their own.
    files = sorted(f for f in (REPO / "fixtures").rglob("*.rs.txt") if not beside_a_fixture(f))
    marks = {}
    for f in files:
        for i, l in enumerate(f.read_text().splitlines(), 1):
            m = re.search(r"//~(\^*) (\S+)\s*$", l)
            if m:
                marks.setdefault(f.name.removesuffix(".rs.txt"), set()).add((i - len(m[1]), m[2]))
    # The marks in the files that a fixture loads: some lints are only about those.
    loaded = {}
    for f in files:
        for x in sorted(f.with_name(f.name.removesuffix(".rs.txt")).rglob("*.rs.txt")):
            at = str(x.relative_to(f.with_name(f.name.removesuffix(".rs.txt")))).removesuffix(".txt")
            for i, l in enumerate(x.read_text().splitlines(), 1):
                if m := re.search(r"//~(\^*) (\S+)\s*$", l):
                    loaded.setdefault(f, set()).add((at, i - len(m[1]), m[2]))
    lints = sorted({m for ms in marks.values() for _, m in ms} | {m for ms in loaded.values() for _, _, m in ms})
    clip, ngz, want = set(), set(), set()
    suggested, wrong, missing, unhelped = set(), [], set(), set()
    binary = nagz_binary()
    for number, ((edition, config), members) in enumerate(fixture_groups(files)):
        with tempfile.TemporaryDirectory() as d:
            d = pathlib.Path(d)
            names, programs = write_fixture_crate(d, number, edition, config, members, lints)
            # A fixture may deny its lints, and an error would end the build.
            said, found = run_clippy_in(d, ["--all-targets", "--", "--cap-lints=warn"])
            clip |= found
            ngz |= nagz(d, binary)
            theirs, (ours, our_helps) = suggestions(messages(said)), nagz_json(d, binary)
            suggested |= {at[3] for at, found in ours.items() if found}
            other, none = compare_suggestions(theirs, ours)
            wrong += [f"{at}: clippy {theirs[at]}, nagz {ours[at]}" for at in sorted(other)]
            missing |= {(re.sub(r"^g\d+_", "", pathlib.Path(at[0]).name), at[3]) for at in none}
            their_helps = helps(messages(said))
            other, none = compare_helps(their_helps, our_helps)
            wrong += [f"{at}: clippy says {their_helps[at]}, nagz {our_helps[at]}" for at in sorted(other)]
            # Only the lints that nagz has: rustc's own say things too.
            unhelped |= {(re.sub(r"^g\d+_", "", pathlib.Path(at[0]).name), at[3]) for at in none if at[3] in lints}
        want |= {(f"src/bin/{n}.rs" if n in programs else f"src/{n}.rs", line, lint) for f, n in zip(members, names) for line, lint in marks.get(f.name.removesuffix(".rs.txt"), ())}
        want |= {(f"src/{n}/{at}", line, lint) for f, n in zip(members, names) for at, line, lint in loaded.get(f, ())}
    if want - clip:
        for x in sorted(want - clip): print("marked, clippy silent:", x)
        sys.exit("a fixture disagrees with real clippy: fix the fixture (marks are what clippy does)")
    for x in sorted(clip - want): print("clippy fires, unmarked (counted as clippy-only unless nagz agrees):", x)
    # `fixtures/**/NAME.toml.txt` is the Cargo.toml of a crate of its own, for the lints that read a manifest, with `#~ lint`
    # marks beside the lines clippy points at. Its findings are those of `NAME.toml`.
    for f in sorted((REPO / "fixtures").rglob("*.toml.txt")):
        name = f.name.removesuffix(".toml.txt") + ".toml"
        lines = f.read_text().splitlines()
        with tempfile.TemporaryDirectory() as m:
            m = pathlib.Path(m)
            (m / "src").mkdir()
            (m / "src/lib.rs").write_text("")
            (m / "Cargo.toml").write_text(f.read_text())
            # `x/` beside `x.toml.txt` holds the other files of the crate (a target the manifest names): copied into it.
            loaded = f.with_name(f.name.removesuffix(".toml.txt"))
            for x in sorted(p for p in loaded.rglob("*") if p.is_file()):
                to = m / x.relative_to(loaded)
                to.parent.mkdir(parents=True, exist_ok=True)
                shutil.copy(x, to.with_name(to.name.removesuffix(".txt") if to.name.endswith(".rs.txt") else to.name))
            stdout, there = run_clippy_in(m, ["--all-targets"])
            ours = nagz(m, binary)
            # These have no place in clippy's answer: its message is looked for among nagz's, whose line the mark is then held against.
            r = subprocess.run([str(binary), str(m), "--preview", "all", "--message-format", "json"], capture_output=True, text=True)
            theirs, placed = said_of_packages(stdout), said_of_packages(r.stdout)
        for x in sorted(theirs.keys() ^ placed.keys()): print("only clippy says:" if x in theirs else "only nagz says:", x)
        there = {x for x in there if x[2] not in OF_THE_PACKAGES} | {(*placed.get(x, ("Cargo.toml", 0)), x[0]) for x in theirs}
        ours = {x for x in ours if x[2] not in OF_THE_PACKAGES} | {(*at, x[0]) for x, at in placed.items()}
        want_m = {(name, i - len(g[1]), g[2]) for i, l in enumerate(lines, 1) if (g := re.search(r"#~(\^*) (\S+)\s*$", l))}
        got = {(name, line, lint) for p, line, lint in there if p == "Cargo.toml"}
        if want_m - got:
            for x in sorted(want_m - got): print("marked, clippy silent:", x)
            sys.exit("a fixture disagrees with real clippy: fix the fixture (marks are what clippy does)")
        for x in sorted(got - want_m): print("clippy fires, unmarked (counted as clippy-only unless nagz agrees):", x)
        clip |= got
        ngz |= {(name, line, lint) for p, line, lint in ours if p == "Cargo.toml"}
        marks[name] = {(line, lint) for _, line, lint in want_m}
    same, differ = compare_fixes(files, marks, suggested, missing, binary)
    print(f"suggestions: {len(suggested)} lints; {len(wrong)} that aren't clippy's; none where clippy has one in {len(missing)} fixtures: "
          + ", ".join(sorted(f"{lint.split('::')[-1]} in {name}" for name, lint in missing)))
    print(f"help without an edit: none where clippy has one in {len(unhelped)} fixtures: "
          + ", ".join(sorted(f"{lint.split('::')[-1]} in {name}" for name, lint in unhelped)))
    print(f"--fix: {same} fixtures as `cargo clippy --fix` writes them, {len(differ)} not")
    for x in wrong + differ: print(x)
    result = table(clip, ngz)
    doc = write(pathlib.Path(args.out), "fixtures", "Fixtures", f"{len(files)} fixtures, {sum(map(len, marks.values()))} seeded findings", result)
    base = REPO / "scoreboard/fixtures.json"
    if args.update:
        base.write_text(json.dumps({k: {x: v[x] for x in ("both", "nagz_only", "clippy_only")} for k, v in doc["lints"].items()}, indent=2) + "\n")
    if args.check:
        want = json.loads(base.read_text())
        bad = [f"{len(wrong)} suggestions that aren't clippy's"] * bool(wrong) + [f"{len(differ)} fixtures that --fix writes in another way"] * bool(differ)
        for lint, e in want.items():
            if e["nagz_only"] == 0 and e["clippy_only"] == 0 and e["both"] > 0:
                got = doc["lints"].get(lint, {"both": 0, "nagz_only": 0, "clippy_only": 0})
                if got["nagz_only"] or got["clippy_only"] or got["both"] < e["both"]:
                    bad.append(f"{lint}: was at parity ({e['both']} both), now both={got['both']} nagz-only={got['nagz_only']} clippy-only={got['clippy_only']}")
        if bad:
            sys.exit("parity regressed:\n  " + "\n  ".join(bad))
        print("no lint at parity regressed")


def corpora():
    """Every corpus, by name: the files scoreboard/*.pin."""
    return sorted(p.stem for p in (REPO / "scoreboard").glob("*.pin"))


def read_pin(name):
    """(commit, repository, [(directory, clippy arguments)]) of a corpus."""
    path = REPO / f"scoreboard/{name}.pin"
    if not path.is_file():
        sys.exit(f"no corpus {name}: scoreboard/ has {', '.join(corpora())}")
    first, *rest = path.read_text().splitlines()
    commit, repository = first.split()[:2]
    if not re.fullmatch(r"[0-9a-f]{40}", commit):
        sys.exit(f"{path.name}: {commit} is not a full commit id")
    runs = []
    for line in filter(str.strip, rest):
        where, colon, flags = line.partition(":")
        if not colon or not flags.strip():
            sys.exit(f"{path.name}: `{line}` is not `DIR: CLIPPY ARGUMENTS`")
        runs.append((where.strip(), flags.split()))
    return commit, repository, runs or [(".", ["--all-targets", "--profile", "ci"])]


def checkout(root, commit, repository):
    """`root` at `commit` of a public GitHub repository, fetched when it isn't there."""
    def run(*args):
        r = subprocess.run(["git", "-C", str(root), *args], capture_output=True, text=True)
        if r.returncode != 0:
            raise Failed(f"git {' '.join(args)} in {root}: {r.stderr.strip()}")
        return r.stdout.strip()
    if not (root / ".git").exists():
        root.mkdir(parents=True, exist_ok=True)
        run("init", "--quiet")
    head = subprocess.run(["git", "-C", str(root), "rev-parse", "--verify", "--quiet", "HEAD"], capture_output=True, text=True).stdout.strip()
    if head != commit:
        run("fetch", "--quiet", "--depth", "1", f"https://github.com/{repository}", commit)
        run("checkout", "--quiet", "--detach", commit)
    if run("status", "--porcelain", "--untracked-files=no"):
        raise Failed(f"{root} has local changes: it isn't {repository} at {commit[:12]}")


def host():
    return re.search(r"^host: (\S+)", version(["rustc", "-vV"]), re.M)[1]


def worse(want, got):
    """What got worse between two results of one corpus, by level set and lint. A lint ported since the record was made
    has nothing to be worse than, and neither has what nagz names as unchecked where the record is from before 2026-12-25, when
    nagz ran without the flags of clippy's run and left nothing unchecked: those findings count as agreed."""
    none, bad = {"both": 0, "nagz_only": [], "clippy_only": []}, []
    for kind in ("levels", "force-warn"):
        for lint in want["lints"]:
            w, g = want[kind].get(lint, none), got[kind].get(lint, none)
            unchecked = got["unchecked"][kind].get(lint, [])
            if "unchecked" not in want:
                g = {**g, "both": g["both"] + len(unchecked)}
            elif new := sorted(set(unchecked) - set(want["unchecked"][kind].get(lint, []))):
                bad.append(f"{kind} {lint}: {len(new)} newly unchecked: {', '.join(new[:20])}")
            if g["both"] < w["both"]:
                bad.append(f"{kind} {lint}: {w['both']} findings agreed, now {g['both']}")
            for side in ("nagz_only", "clippy_only"):
                new = sorted(set(g[side]) - set(w[side]))
                if new:
                    bad.append(f"{kind} {lint}: {len(new)} new {side.replace('_', ' ')}: {', '.join(new[:20])}")
    return bad


def compare(name, args, binary):
    """Runs both tools on one corpus and returns its result: {levels | force-warn: {lint: table entry}}. An entry's `unchecked_at` is those
    of its `clippy_only_at` that nagz named as unchecked in every run where it misses them."""
    commit, repository, runs = read_pin(name)
    root = (pathlib.Path(args.checkouts) / name).resolve()
    checkout(root, commit, repository)
    lints, result = sorted(ported()), {}
    for kind, force in (("levels", []), ("force-warn", [x for l in lints for x in ("--force-warn", l)])):
        pairs, unchecked, silent = [], set(), set()
        for where, flags in runs:
            def at_root(found):
                return {(f if where == "." else f"{where}/{f}", l, lint) for f, l, lint in found if lint in lints}
            theirs = run_clippy_in(root / where, [*flags, "-j", str(args.jobs), *(["--", *force] if force else [])])[1]
            undecided = set()
            pairs.append((at_root(theirs), at_root(nagz(root / where, binary, [*flags, *force], undecided=undecided))))
            unchecked |= at_root(undecided)
            silent |= pairs[-1][0] - pairs[-1][1] - at_root(undecided)
        corpus = f"{repository} at {commit[:12]}, {host()}, {len(runs)} clippy run{'s' * (len(runs) > 1)}" + ", --force-warn" * bool(force)
        if unchecked:
            corpus += f", {len(unchecked)} findings that nagz named as unchecked (exit 4: a `cfg` it can't evaluate)"
        result[kind] = write(pathlib.Path(args.out), f"{name}-{kind}", f"{name}, {kind}", corpus, table(*joined(pairs)))["lints"]
        for lint, e in result[kind].items():
            e["unchecked_at"] = sorted({f"{f}:{l}" for f, l, of in unchecked - silent if of == lint} & set(e["clippy_only_at"]))
    return result


def recorded(result):
    """What scoreboard/NAME.json keeps of `compare`'s result for this host."""
    out = {"lints": sorted(ported()), "unchecked": {}}
    for kind, lints in result.items():
        out[kind] = {lint: {"both": e["both"], "nagz_only": e["nagz_only_at"], "clippy_only": sorted(set(e["clippy_only_at"]) - set(e["unchecked_at"]))}
                     for lint, e in lints.items()}
        out["unchecked"][kind] = {lint: e["unchecked_at"] for lint, e in lints.items() if e["unchecked_at"]}
    return out


def foreign_settings(checkouts):
    """Why a checkout below this folder would not be linted at its own settings, or None. Clippy takes the nearest clippy.toml
    of a workspace's folder or any folder above it, and cargo reads this repository's .cargo/config.toml from below it."""
    folder = pathlib.Path(checkouts).resolve()
    if folder == REPO or REPO in folder.parents:
        return f"{folder} is inside {REPO}"
    for above in (folder, *folder.parents):
        for name in ("clippy.toml", ".clippy.toml"):
            if (above / name).is_file():
                return f"clippy would read {above / name}"
    return None


def corpus(args):
    why = foreign_settings(args.checkouts)
    if why:
        sys.exit(f"--checkouts: the corpora would not be linted at their own settings: {why}")
    names = corpora() if args.all else args.names
    if not names:
        sys.exit(f"name a corpus, or --all: {', '.join(corpora())}")
    for name in names:
        read_pin(name)
    binary, bad = nagz_binary(), []
    for name in names:
        print(f"{name}..", file=sys.stderr, flush=True)
        try:
            got = recorded(compare(name, args, binary))
        except Failed as e:
            bad.append(f"{name}: no result: {e}")
            continue
        path = REPO / f"scoreboard/{name}.json"
        record = json.loads(path.read_text()) if path.is_file() else {}
        commit = read_pin(name)[0]
        if args.update:
            # A record of another commit says nothing about this one, on any host.
            record = record if record.get("commit") == commit else {"commit": commit, "hosts": {}}
            record["hosts"][host()] = got
            path.write_text(json.dumps(record, indent=1, sort_keys=True) + "\n")
        if args.check:
            before = len(bad)
            if record.get("commit") != commit or host() not in record.get("hosts", {}):
                bad.append(f"{name}: scoreboard/{name}.json has no result for {commit[:12]} on {host()}: run with --update there and commit it")
            else:
                want = record["hosts"][host()]
                bad += [f"{name}: {x}" for x in worse(want, got)]
                if since := sorted(ported() - set(want["lints"])):
                    print(f"{name}: ported since the record, so not checked: {', '.join(since)} (--update records them)")
            if len(bad) > before:
                # For whoever has no such host: what --update would write there.
                print(f"{name}: the record of this run: {json.dumps({'commit': commit, 'hosts': {host(): got}}, sort_keys=True, separators=(',', ':'))}", file=sys.stderr)
    if bad:
        sys.exit("failed:\n  " + "\n  ".join(bad))
    if args.check:
        print(f"no lint got worse on {', '.join(names)}")


# The lints that only a run with --types answers: Lint::needs_types.
NEEDS_TYPES = {
    "clippy::absurd_extreme_comparisons",
    "clippy::await_holding_lock",
    "clippy::await_holding_refcell_ref",
    "clippy::bad_bit_mask",
    "clippy::erasing_op",
    "clippy::identity_op",
    "clippy::impossible_comparisons",
    "clippy::ineffective_bit_mask",
    "clippy::is_digit_ascii_radix",
    "clippy::iter_nth_zero",
    "clippy::iter_skip_zero",
    "clippy::iterator_step_by_zero",
    "clippy::manual_map",
    "clippy::manual_range_contains",
    "clippy::min_max",
    "clippy::out_of_bounds_indexing",
    "clippy::redundant_comparisons",
    "clippy::repeat_once",
    "clippy::reversed_empty_ranges",
    "clippy::suspicious_splitn",
    "clippy::unneeded_struct_pattern",
    "clippy::zero_divided_by_zero",
}


def ported():
    """The lints nagz ports, by the names its src/lints.rs gives them. Not those that only a run with --types answers:
    tests/types.rs compares them, and the runs here are without it."""
    names = set(re.findall(r'=> "((?:clippy::)?[a-z_]+)"', (REPO / "src/lints.rs").read_text()))
    return (names | RUSTC_LINTS) - NEEDS_TYPES


def git(repo, *args, check=True):
    r = subprocess.run(["git", "-C", str(repo), *args], capture_output=True, text=True)
    if check and r.returncode != 0:
        sys.exit(f"git {' '.join(args)}: {r.stderr.strip()}")
    return r.stdout


def candidates(repo, args):
    """Fix-commit candidates, oldest first: (commit, base side 'main' or 'pr')."""
    main = args.main
    until = git(repo, "log", "-1", "--format=%ct", args.until).strip()
    grep = [] if args.every else ["-i", "-E", f"--grep={args.grep}"]
    window = [f"--before={until}"] + ([f"--since={args.since}"] if args.since else [])
    found = []
    for c in git(repo, "rev-list", "--reverse", "--no-merges", "--first-parent", *window, *grep, main).split():
        found.append((c, "main"))
    if args.prs:
        git(repo, "fetch", "--quiet", "--filter=blob:none", "origin", "+refs/pull/*/head:refs/pr/*")
        for c in git(repo, "rev-list", "--reverse", "--no-merges", *window, *grep, "--glob=refs/pr/*", "--not", main).split():
            found.append((c, "pr"))
    out = []
    for c, side in found:
        if not git(repo, "rev-parse", "--verify", "--quiet", f"{c}^", check=False).strip():
            continue
        names = git(repo, "diff", "--name-only", f"{c}^", c).split()
        if any(n.endswith(".rs") or n.endswith("Cargo.toml") or n.endswith("clippy.toml") for n in names):
            out.append((c, side, names))
    return out[: args.limit] if args.limit else out


def packages(tree, names):
    """The packages whose directories hold `names` in the checkout `tree`, by workspace:
    {workspace dir: [[name, package dir]]}. A package's workspace is the nearest directory at or above it whose
    Cargo.toml has [workspace]."""
    found = {}
    for n in names:
        d = (tree / n).parent
        package = None
        while True:
            m = d / "Cargo.toml"
            if m.is_file():
                try:
                    doc = tomllib.loads(m.read_text())
                except (tomllib.TOMLDecodeError, UnicodeDecodeError):
                    doc = {}
                if package is None and "package" in doc:
                    package = (doc["package"].get("name"), str(d.relative_to(tree)))
                if package is not None and "workspace" in doc:
                    found.setdefault(str(d.relative_to(tree)), set()).add(package)
                    break
            if d == tree:
                if package is not None:
                    found.setdefault(".", set()).add(package)
                break
            d = d.parent
    return {w: [list(x) for x in sorted(p)] for w, p in sorted(found.items())}


def sites(repo, rev, found, memo):
    """clippy's findings at `rev` by (file, lint, line text): a key a moved line keeps, with its sites."""
    by = {}
    for f, l, lint in sorted(found):
        by.setdefault((f, lint, line_text(repo, rev, f, l, memo)), []).append((f, l, lint))
    return by


def unique(repo, found):
    """`found` without a commit whose patch an earlier one already had (a pull request's commit landed on main as is,
    or a rebased copy)."""
    seen, out = set(), []
    for c, side, names in found:
        diff = subprocess.run(["git", "-C", str(repo), "show", "--format=", c], capture_output=True).stdout
        pid = subprocess.run(["git", "-C", str(repo), "patch-id", "--stable"], input=diff, capture_output=True).stdout.split()
        key = pid[0] if pid else c.encode()
        if key not in seen:
            seen.add(key)
            out.append((c, side, names))
    return out


def line_text(repo, rev, path, line, memo):
    key = (rev, path)
    if key not in memo:
        r = subprocess.run(["git", "-C", str(repo), "show", f"{rev}:{path}"], capture_output=True)
        memo[key] = r.stdout.decode("utf-8", "replace").splitlines() if r.returncode == 0 else []
    lines = memo[key]
    return lines[line - 1].strip() if 0 < line <= len(lines) else ""


EXAMPLES = 3


def code_span(text):
    """`text` as a Markdown code span, whatever backticks it holds."""
    fence = "`" * (max((len(r) for r in re.findall("`+", text)), default=0) + 1)
    pad = " " if text.startswith("`") or text.endswith("`") else ""
    return f"{fence}{pad}{text}{pad}{fence}"


def measured(lints):
    """The findings a fix removed that nagz was run on: what a replay measured. Zero means nothing was."""
    return sum(e["fixed"] for e in lints.values())


def replay_markdown(name, meta, lints, missed, has, candidates, skipped):
    """The replay's report: a row per lint (fixed, caught, missed, recall) and, under it, examples of what was missed.
    "Nothing was missed" is said only when nagz was run on at least one finding a fix removed and nothing was skipped."""
    t = {k: sum(e[k] for e in lints.values()) for k in ("fixed", "at_base", "caught", "extra")}
    md = [f"## {name} replay", "", meta, "",
          "Fixed: clippy's findings at a fix's parent that the fix removed and its change added (not at its base); "
          "fixed at the base: those the change didn't add, which `--base` rightly doesn't report.", "",
          "| lint | ported | fixed | caught | missed | recall | extra (false positives) | fixed at the base |",
          "|---|---|--:|--:|--:|--:|--:|--:|"]
    for lint, e in lints.items():
        r = "" if e["recall"] is None else f"{e['recall']:.0%}"
        md.append(f"| `{lint}` | {'yes' if lint in has else 'no'} | {e['fixed']} | {e['caught']} | {e['fixed'] - e['caught']} | {r} | {e['extra']} | {e['at_base']} |")
    r = f"{t['caught'] / t['fixed']:.0%}" if t["fixed"] else ""
    md.append(f"| **all** | | **{t['fixed']}** | **{t['caught']}** | **{t['fixed'] - t['caught']}** | **{r}** | **{t['extra']}** | **{t['at_base']}** |")
    md += ["", "### Missed", ""]
    if not measured(lints):
        md.append(f"Nothing was measured: {candidates} candidate commits, no finding that a fix removed was measured, {len(skipped)} skipped.")
    elif skipped:
        md.append(f"{len(skipped)} of {candidates} candidate commits weren't checked, so what follows may be incomplete.")
    elif not missed:
        md.append("Nothing was missed.")
    for lint, found in sorted(missed.items(), key=lambda kv: (-len(kv[1]), kv[0])):
        md.append(f"- `{lint}`: {len(found)} missed, {'ported' if lint in has else 'not ported'}")
        for x in found[:EXAMPLES]:
            md.append(f"  - `{x['file']}:{x['line']}` at {x['commit'][:12]}: {code_span(x['text'])}")
        if len(found) > EXAMPLES:
            md.append(f"  - and {len(found) - EXAMPLES} more, in the JSON")
    if skipped:
        md += ["", "### Skipped", ""]
        md += [f"- {x['commit'][:12]}: {x['why']}" for x in skipped]
    md.append("")
    md.append("Unresolved sites: none counted; the syntax tier resolves no names, so it has nothing to leave unresolved.")
    return "\n".join(md) + "\n"


def replay(args):
    repo = pathlib.Path(args.repo).resolve()
    name = repo.name.removesuffix("-replay")
    if args.until is None:
        args.until = (REPO / "scoreboard/simee.pin").read_text().split()[0]
    out = pathlib.Path(args.out)
    out.mkdir(parents=True, exist_ok=True)
    cache_file = out / "replay-cache.json"
    cache = json.loads(cache_file.read_text()) if cache_file.exists() else {}
    binary = nagz_binary()
    found = unique(repo, candidates(repo, args))
    print(f"{len(found)} candidate commits", file=sys.stderr)
    lints, fixes, memo, examples = {}, [], {}, {}
    with tempfile.TemporaryDirectory(prefix="nagz-replay-") as tmp:
        tree = pathlib.Path(tmp) / "tree"
        # Kept between runs, so a second run builds only what changed.
        target = out / "replay-target"

        def run_clippy(rev, by_workspace):
            """Clippy's findings at `rev` in the packages of `by_workspace`, paths from the repository's root; None
            if a build didn't finish (not kept: it may be the network's fault)."""
            git(tree, "checkout", "--quiet", "--detach", "--force", rev)
            named = {ws: [n for n, _ in pkgs] for ws, pkgs in by_workspace.items()}
            key = f"{TOOLCHAIN} " + git(repo, "rev-parse", f"{rev}^{{tree}}").strip() + " " + json.dumps(named, sort_keys=True)
            if key in cache:
                return {tuple(x) for x in cache[key]}
            got = set()
            for ws, pkgs in named.items():
                root = tree / ws
                profile = ["--profile", "ci"] if "[profile.ci]" in (root / "Cargo.toml").read_text() else []
                extra = [*profile, "-j", str(args.jobs), *[a for p in pkgs for a in ("-p", p)]]
                e = dict(env(), CARGO_TARGET_DIR=str(target / ws))
                r = subprocess.run(["cargo", "clippy", "--all-targets", "--message-format=json", "--quiet", *extra],
                                   cwd=root, env=e, capture_output=True, text=True)
                part = parse_clippy(r.stdout, root)
                if part is None:
                    print(f"  clippy at {rev[:12]} in {ws} did not finish: {r.stderr.strip()[-400:]}", file=sys.stderr)
                    return None
                got |= {(f if ws == "." else f"{ws}/{f}", l, lint) for f, l, lint in part}
            cache[key] = sorted(got)
            cache_file.write_text(json.dumps(cache))
            return got

        def skip(i, c, why):
            print(f"[{i}/{len(found)}] {c[:12]}: {why}, skipped", file=sys.stderr)
            skipped.append({"commit": c, "why": why})

        skipped = []
        git(repo, "worktree", "add", "--quiet", "--detach", str(tree), found[0][0] if found else "HEAD")
        try:
            for i, (c, side, names) in enumerate(found, 1):
                p = git(repo, "rev-parse", f"{c}^").strip()
                print(f"[{i}/{len(found)}] {c[:12]} ({side})", file=sys.stderr, flush=True)
                # The packages are P's: one that C deleted fails C's build, and is skipped, rather than look fixed.
                git(tree, "checkout", "--quiet", "--detach", "--force", p)
                by_ws = packages(tree, names)
                if not by_ws:
                    skip(i, c, "none of its files is in a package")
                    continue
                at_p = run_clippy(p, by_ws)
                at_c = run_clippy(c, by_ws) if at_p is not None else None
                if at_p is None or at_c is None:
                    skip(i, c, "clippy did not finish on P or C")
                    continue
                before, after = sites(repo, p, at_p, memo), sites(repo, c, at_c, memo)
                # A key's sites at P beyond its count at C are fixed; the last ones, since an edit keeps the first.
                fixed = {key: v[len(after.get(key, [])):] for key, v in before.items() if len(v) > len(after.get(key, []))}
                if not fixed:
                    continue
                if side == "pr":
                    base = git(repo, "merge-base", p, args.main, check=False).strip()
                else:
                    base = git(repo, "rev-parse", "--verify", "--quiet", f"{c}^^", check=False).strip()
                if not base:
                    skip(i, c, "no base for P's change")
                    continue
                # What was already at the base isn't P's change: `--base` can't report it, so recall doesn't count it.
                git(tree, "checkout", "--quiet", "--detach", "--force", base)
                there = {n for pkgs in packages(tree, names).values() for n, _ in pkgs}
                at_base_pkgs = {ws: [x for x in pkgs if x[0] in there] for ws, pkgs in by_ws.items()}
                at_b = run_clippy(base, {ws: v for ws, v in at_base_pkgs.items() if v})
                if at_b is None:
                    skip(i, c, "clippy did not finish at the base")
                    continue
                at_base = sites(repo, base, at_b, memo)
                new, old = set(), set()
                for key, v in fixed.items():
                    fresh = max(0, len(before[key]) - len(at_base.get(key, [])))
                    new |= set(v[len(v) - min(fresh, len(v)):])
                    old |= set(v[: len(v) - min(fresh, len(v))])
                git(tree, "checkout", "--quiet", "--detach", "--force", p)
                # nagz, like cargo, leaves a nested workspace to itself: it runs in each workspace clippy ran in, and
                # only the packages clippy ran on count.
                dirs = [d for pkgs in by_ws.values() for _, d in pkgs]
                added = set()
                for ws in by_ws:
                    got = nagz(tree / ws, binary, ["--base", base], soft=True)
                    if got is None:
                        added = None
                        break
                    added |= {(f if ws == "." else f"{ws}/{f}", l, lint) for f, l, lint in got}
                if added is None:
                    skip(i, c, "nagz failed")
                    continue
                added = {x for x in added if any(d == "." or x[0].startswith(d + "/") for d in dirs)}
                caught = new & added
                extra = added - at_p
                fixes.append({"commit": c, "side": side, "base": base, "fixed": sorted(new), "at_base": sorted(old),
                              "caught": sorted(caught), "extra": sorted(extra)})
                for f_, l_, lint in sorted(new - caught):
                    examples.setdefault(lint, []).append(
                        {"commit": c, "file": f_, "line": l_, "text": line_text(repo, p, f_, l_, memo)})
                print(f"[{i}/{len(found)}] {c[:12]}: fixed {len(new)} (+{len(old)} already at the base), caught {len(caught)}, extra {len(extra)}", file=sys.stderr)
                for kind, items in (("fixed", new), ("at_base", old), ("caught", caught), ("extra", extra)):
                    for _, _, lint in items:
                        e = lints.setdefault(lint, {"fixed": 0, "at_base": 0, "caught": 0, "extra": 0})
                        e[kind] += 1
        finally:
            git(repo, "worktree", "remove", "--force", str(tree), check=False)
    for e in lints.values():
        e["recall"] = round(e["caught"] / e["fixed"], 3) if e["fixed"] else None
    lints = dict(sorted(lints.items()))
    t = {k: sum(e[k] for e in lints.values()) for k in ("fixed", "at_base", "caught", "extra")}
    head = git(repo, "rev-parse", args.until).strip()
    meta = (f"{name}: {len(fixes)} fix commits of {len(found)} candidates ({len(skipped)} skipped) up to {head[:12]}"
            f"{' (pull requests too)' if args.prs else ''}; {version(['cargo', 'clippy', '--version'])}; toolchain {TOOLCHAIN}.")
    text = replay_markdown(name, meta, lints, examples, ported(), len(found), skipped)
    (out / f"{name}-replay.md").write_text(text)
    doc = {"repo": name, "until": head, "prs": args.prs, "candidates": len(found), "totals": t, "lints": lints, "missed": examples, "fixes": fixes,
           "skipped": skipped}
    (out / f"{name}-replay.json").write_text(json.dumps(doc, indent=2) + "\n")
    print(text)
    if not measured(lints):
        sys.exit(f"nothing was measured: {len(found)} candidate commits, no finding that a fix removed was measured, {len(skipped)} skipped")
    base_file = REPO / f"scoreboard/{name}-replay.json"
    if args.update:
        base_file.write_text(json.dumps({k: {x: v[x] for x in ("fixed", "caught", "recall")} for k, v in lints.items()}, indent=2) + "\n")
    if args.check:
        if not base_file.exists():
            sys.exit(f"no baseline {base_file.relative_to(REPO)}: run with --update once and commit it")
        want = json.loads(base_file.read_text())
        bad = [f"{lint}: recall {e['recall']:.0%} at the baseline, now {lints.get(lint, {}).get('recall') or 0:.0%}"
               for lint, e in want.items()
               if e["recall"] is not None and (lints.get(lint, {}).get("recall") or 0) < e["recall"]]
        if bad:
            sys.exit("replay recall fell:\n  " + "\n  ".join(bad))
        print("no lint's replay recall fell" + (f", but {len(skipped)} of {len(found)} candidate commits weren't checked: "
              + ", ".join(x["commit"][:12] for x in skipped) if skipped else ""))


def main():
    p = argparse.ArgumentParser()
    sub = p.add_subparsers(dest="cmd", required=True)
    f = sub.add_parser("fixtures"); f.add_argument("--check", action="store_true"); f.add_argument("--update", action="store_true")
    s = sub.add_parser("corpus"); s.add_argument("names", nargs="*"); s.add_argument("--all", action="store_true")
    s.add_argument("--jobs", type=int, default=3); s.add_argument("--checkouts")
    s.add_argument("--check", action="store_true"); s.add_argument("--update", action="store_true")
    l = sub.add_parser("corpora")
    r = sub.add_parser("replay"); r.add_argument("repo"); r.add_argument("--prs", action="store_true")
    r.add_argument("--main", default="origin/main"); r.add_argument("--since"); r.add_argument("--until")
    r.add_argument("--grep", default="clippy"); r.add_argument("--every", action="store_true")
    r.add_argument("--limit", type=int, default=0); r.add_argument("--jobs", type=int, default=3)
    r.add_argument("--check", action="store_true"); r.add_argument("--update", action="store_true")
    for x in (f, s, l, r):
        x.add_argument("--out")
    a = p.parse_args()
    if a.cmd != "corpora" and a.out is None:
        a.out = str(target_directory() / "scoreboard")
    if a.cmd == "corpus" and a.checkouts is None:
        a.checkouts = str(pathlib.Path(tempfile.gettempdir()) / "nagz-checkouts")
    try:
        {"fixtures": fixtures, "corpus": corpus, "corpora": lambda _: print(json.dumps(corpora())), "replay": replay}[a.cmd](a)
    except Failed as e:
        sys.exit(str(e))


if __name__ == "__main__":
    main()
