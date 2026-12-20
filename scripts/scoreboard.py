#!/usr/bin/env python3
"""The parity scoreboard: nagz against real clippy, per lint, over a corpus (docs: README, scoreboard/).

    scripts/scoreboard.py fixtures [--check] [--update] [--out DIR]
    scripts/scoreboard.py simee CHECKOUT [--force-warn LINT,LINT] [--out DIR]
    scripts/scoreboard.py replay REPO [--prs] [--since DATE] [--until REV] [--grep RE | --every] [--limit N] [--check] [--update]

NAGZ=path uses that nagz binary and builds nothing.

Both tools run on the same tree at the same levels: clippy from the pinned toolchain, nagz from
`target/debug/nagz` (built if missing). A finding is (file, line, lint); two on one line count once.
For each lint it counts findings both give, findings only nagz gives (false positives) and findings
only clippy gives (false negatives). Writes DIR/<corpus>.json and DIR/<corpus>.md (default
target/scoreboard).

`fixtures` builds one crate of every fixtures/**/*.rs.txt, with every lint a fixture marks (`//~ lint`)
at warn, checks that clippy fires exactly where the marks are. Findings of clippy's that no mark names are listed and counted too (so the fixtures are true), and with
--check compares with scoreboard/fixtures.json: a lint that was at parity (and fired) and no longer is fails the run.
--update writes that file. `simee` runs on a checkout at the commit in scoreboard/simee.pin, with
simee's own lint levels, and never fails: it is read by hand. With --force-warn both tools report those
lints alone, at every place they fire, one an attribute allows too (rustc's --force-warn): simee allows most
of its sites, so this is what counts a lint's misses there. Only files clippy compiled count then, since
nagz also reads the code of the targets and features this build leaves out.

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
import argparse, json, os, pathlib, re, shutil, subprocess, sys, tempfile, tomllib

REPO = pathlib.Path(__file__).resolve().parent.parent
TOOLCHAIN = tomllib.loads((REPO / "rust-toolchain.toml").read_text())["toolchain"]["channel"]
# rustc lints beside clippy's that nagz ports.
RUSTC_LINTS = {"unsafe_code"}
# The fixtures whose module isn't `pub`: clippy doesn't look for `single_component_path_imports` in a `pub` one. A
# `pub use` exports their items all the same, which `missing_safety_doc` needs.
PRIVATE = {"single_component_path_imports", "violations"}


def env():
    e = dict(os.environ, RUSTUP_TOOLCHAIN=TOOLCHAIN, CARGO_INCREMENTAL="0", CARGO_PROFILE_DEV_DEBUG="0")
    e.pop("RUSTFLAGS", None)
    return e


def clippy(root, extra):
    """The set of (file, line, lint) clippy reports in `root`."""
    r = subprocess.run(["cargo", "clippy", "--all-targets", "--message-format=json", "--quiet", *extra],
                       cwd=root, env=env(), capture_output=True, text=True)
    found = parse_clippy(r.stdout, root)
    if found is None:
        sys.exit("clippy did not finish:\n" + r.stderr[-3000:])
    return found


def parse_clippy(stdout, root):
    """The (file, line, lint) set in clippy's JSON messages; None when the build didn't finish."""
    found, rootp = set(), str(root.resolve()) + "/"
    ok = False
    for line in stdout.splitlines():
        try:
            m = json.loads(line)
        except ValueError:
            continue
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
        f = f[len(rootp):] if f.startswith(rootp) else f
        if f.startswith("/") or f.startswith("target/"):
            continue
        found.add((f, spans[0]["line_start"], code))
    return found if ok else None


def compiled(root):
    """The files of `root` that clippy's run compiled, from cargo's dep-info."""
    found, rootp = set(), str(root) + "/"
    for d in (root / "target").rglob("*.d"):
        for path in re.findall(r"(?:^|\s)(\S+\.rs)\b", d.read_text()):
            path = path.removeprefix(rootp)
            if not path.startswith(("/", "target/")):
                found.add(path)
    if not found:
        sys.exit(f"no dep-info under {root}/target: can't tell which files clippy compiled")
    return found


def nagz(root, binary, extra=(), soft=False):
    """nagz's (file, line, lint) set; with soft, None when it failed rather than ending the run."""
    r = subprocess.run([str(binary), str(root), *extra], capture_output=True, text=True)
    found, path = set(), None
    for line in r.stdout.splitlines():
        m = re.match(r"\s+--> (.+):(\d+):(\d+)$", line)
        if m:
            path = (m[1], int(m[2]))
        m = re.match(r"\s+= note: `([^`]+)`", line)
        if m and path:
            found.add((path[0], path[1], m[1]))
    if r.returncode not in (0, 1):
        if soft:
            print(f"  nagz failed ({r.returncode}): {r.stderr.strip()[-400:]}", file=sys.stderr)
            return None
        sys.exit(f"nagz failed ({r.returncode}):\n{r.stderr[-2000:]}")
    return found


def nagz_binary():
    if os.environ.get("NAGZ"):
        return pathlib.Path(os.environ["NAGZ"]).resolve()
    b = REPO / "target/debug/nagz"
    subprocess.run(["cargo", "build", "--locked", "--quiet", "--bin", "nagz"], cwd=REPO, env=env(), check=True)
    return b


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
    return any((REPO / p).with_name(p.name + ".rs.txt").is_file() for p in f.relative_to(REPO).parents if p.name)


def fixtures(args):
    # `x/` beside the fixture `x.rs.txt` holds the files that it loads: copied beside it, and no fixtures of their own.
    files = sorted(f for f in (REPO / "fixtures").rglob("*.rs.txt") if not beside_a_fixture(f))
    marks = {}
    for f in files:
        for i, l in enumerate(f.read_text().splitlines(), 1):
            m = re.search(r"//~(\^*) (\S+)\s*$", l)
            if m:
                marks.setdefault(f.name.removesuffix(".rs.txt"), set()).add((i - len(m[1]), m[2]))
    lints = sorted({m for ms in marks.values() for _, m in ms})
    with tempfile.TemporaryDirectory() as d:
        d = pathlib.Path(d)
        (d / "src").mkdir()
        names = [f.name.removesuffix(".rs.txt").replace("-", "_") for f in files]
        for f, n in zip(files, names):
            shutil.copy(f, d / "src" / f"{n}.rs")
            loaded = f.with_name(f.name.removesuffix(".rs.txt"))
            for x in sorted(p for p in loaded.rglob("*") if p.is_file()):
                to = d / "src" / n / x.relative_to(loaded)
                to.parent.mkdir(parents=True, exist_ok=True)
                shutil.copy(x, to.with_name(to.name.removesuffix(".txt") if to.name.endswith(".rs.txt") else to.name))
        (d / "src/lib.rs").write_text("".join(f"mod {n};\npub use {n}::*;\n" if n in PRIVATE else f"pub mod {n};\n" for n in names))
        levels = "".join(f'{l.split("::")[1]} = "warn"\n' for l in lints if l.startswith("clippy::"))
        rustc = "".join(f'{l} = "warn"\n' for l in lints if not l.startswith("clippy::"))
        (d / "Cargo.toml").write_text(f'[package]\nname = "fixture"\nversion = "0.0.0"\nedition = "2024"\n[lints]\nworkspace = true\n[workspace]\n[workspace.lints.rust]\n{rustc}[workspace.lints.clippy]\n{levels}')
        clip = clippy(d, [])
        want = {(f"src/{n}.rs", line, lint) for f, n in zip(files, names) for line, lint in marks.get(f.name.removesuffix(".rs.txt"), ())}
        if want - clip:
            for x in sorted(want - clip): print("marked, clippy silent:", x)
            sys.exit("a fixture disagrees with real clippy: fix the fixture (marks are what clippy does)")
        for x in sorted(clip - want): print("clippy fires, unmarked (counted as clippy-only unless nagz agrees):", x)
        ngz = nagz(d, nagz_binary())
        result = table(clip, ngz)
    doc = write(pathlib.Path(args.out), "fixtures", "Fixtures", f"{len(files)} fixtures, {sum(map(len, marks.values()))} seeded findings", result)
    base = REPO / "scoreboard/fixtures.json"
    if args.update:
        base.write_text(json.dumps({k: {x: v[x] for x in ("both", "nagz_only", "clippy_only")} for k, v in doc["lints"].items()}, indent=2) + "\n")
    if args.check:
        want = json.loads(base.read_text())
        bad = []
        for lint, e in want.items():
            if e["nagz_only"] == 0 and e["clippy_only"] == 0 and e["both"] > 0:
                got = doc["lints"].get(lint, {"both": 0, "nagz_only": 0, "clippy_only": 0})
                if got["nagz_only"] or got["clippy_only"] or got["both"] < e["both"]:
                    bad.append(f"{lint}: was at parity ({e['both']} both), now both={got['both']} nagz-only={got['nagz_only']} clippy-only={got['clippy_only']}")
        if bad:
            sys.exit("parity regressed:\n  " + "\n  ".join(bad))
        print("no lint at parity regressed")


def simee(args):
    root = pathlib.Path(args.checkout).resolve()
    pin = (REPO / "scoreboard/simee.pin").read_text().split()[0]
    head = subprocess.run(["git", "rev-parse", "HEAD"], cwd=root, capture_output=True, text=True).stdout.strip()
    if head != pin:
        sys.exit(f"{root} is at {head or 'no commit'}, the pin is {pin}: git -C {root} checkout {pin}")
    force = [l for l in args.force_warn.split(",") if l]
    flags = ["--", *(x for l in force for x in ("--force-warn", l))] if force else []
    clip = clippy(root, ["--profile", "ci", "-j", str(args.jobs), *flags])
    ngz = nagz(root, nagz_binary(), [x for l in force for x in ("--force-warn", l)])
    name, corpus = "simee", f"auto-mobile-oss/simee at {pin[:12]}"
    if force:
        files = compiled(root)
        clip, ngz = ({x for x in found if x[2] in force and x[0] in files} for found in (clip, ngz))
        name, corpus = "simee-force-warn", f"{corpus}, --force-warn, the {len(files)} files clippy compiled"
    write(pathlib.Path(args.out), name, name, corpus, table(clip, ngz))


def ported():
    """The lints nagz ports, by the names its src/lints.rs gives them."""
    names = set(re.findall(r'=> "((?:clippy::)?[a-z_]+)"', (REPO / "src/lints.rs").read_text()))
    return names | RUSTC_LINTS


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
    lints, fixes, memo = {}, [], {}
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
    md = [f"## {name} replay", "", meta, "",
          "Fixed: clippy's findings at a fix's parent that the fix removed and its change added (not at its base); "
          "fixed at the base: those the change didn't add, which `--base` rightly doesn't report.", "",
          "| lint | ported | fixed | caught | missed | recall | extra (false positives) | fixed at the base |",
          "|---|---|--:|--:|--:|--:|--:|--:|"]
    has = ported()
    for lint, e in lints.items():
        r = "" if e["recall"] is None else f"{e['recall']:.0%}"
        md.append(f"| `{lint}` | {'yes' if lint in has else 'no'} | {e['fixed']} | {e['caught']} | {e['fixed'] - e['caught']} | {r} | {e['extra']} | {e['at_base']} |")
    r = f"{t['caught'] / t['fixed']:.0%}" if t["fixed"] else ""
    md.append(f"| **all** | | **{t['fixed']}** | **{t['caught']}** | **{t['fixed'] - t['caught']}** | **{r}** | **{t['extra']}** | **{t['at_base']}** |")
    md.append("")
    md.append("Unresolved sites: none counted; the syntax tier resolves no names, so it has nothing to leave unresolved.")
    text = "\n".join(md) + "\n"
    (out / f"{name}-replay.md").write_text(text)
    doc = {"repo": name, "until": head, "prs": args.prs, "candidates": len(found), "totals": t, "lints": lints, "fixes": fixes,
           "skipped": skipped}
    (out / f"{name}-replay.json").write_text(json.dumps(doc, indent=2) + "\n")
    print(text)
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
        print("no lint's replay recall fell")


p = argparse.ArgumentParser()
sub = p.add_subparsers(dest="cmd", required=True)
f = sub.add_parser("fixtures"); f.add_argument("--check", action="store_true"); f.add_argument("--update", action="store_true")
s = sub.add_parser("simee"); s.add_argument("checkout"); s.add_argument("--jobs", type=int, default=3); s.add_argument("--force-warn", default="")
r = sub.add_parser("replay"); r.add_argument("repo"); r.add_argument("--prs", action="store_true")
r.add_argument("--main", default="origin/main"); r.add_argument("--since"); r.add_argument("--until")
r.add_argument("--grep", default="clippy"); r.add_argument("--every", action="store_true")
r.add_argument("--limit", type=int, default=0); r.add_argument("--jobs", type=int, default=3)
r.add_argument("--check", action="store_true"); r.add_argument("--update", action="store_true")
for x in (f, s, r):
    x.add_argument("--out", default=str(REPO / "target/scoreboard"))
a = p.parse_args()
{"fixtures": fixtures, "simee": simee, "replay": replay}[a.cmd](a)
