#!/usr/bin/env python3
"""The parity scoreboard: nagz against real clippy, per lint, over a corpus (docs: README, scoreboard/).

    scripts/scoreboard.py fixtures [--check] [--update] [--out DIR]
    scripts/scoreboard.py simee CHECKOUT [--force-warn LINT,LINT] [--out DIR]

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
"""
import argparse, json, os, pathlib, re, shutil, subprocess, sys, tempfile, tomllib

REPO = pathlib.Path(__file__).resolve().parent.parent
TOOLCHAIN = tomllib.loads((REPO / "rust-toolchain.toml").read_text())["toolchain"]["channel"]
# rustc lints beside clippy's that nagz ports.
RUSTC_LINTS = {"unsafe_code"}


def env():
    e = dict(os.environ, RUSTUP_TOOLCHAIN=TOOLCHAIN, CARGO_INCREMENTAL="0", CARGO_PROFILE_DEV_DEBUG="0")
    e.pop("RUSTFLAGS", None)
    return e


def clippy(root, extra, nagz_root=None):
    """The set of (file, line, lint) clippy reports in `root`."""
    r = subprocess.run(["cargo", "clippy", "--all-targets", "--message-format=json", "--quiet", *extra],
                       cwd=root, env=env(), capture_output=True, text=True)
    found, rootp = set(), str(root.resolve()) + "/"
    ok = False
    for line in r.stdout.splitlines():
        try:
            m = json.loads(line)
        except ValueError:
            continue
        if m.get("reason") == "build-finished":
            ok = True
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
    if not ok:
        sys.exit("clippy did not finish:\n" + r.stderr[-3000:])
    return found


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


def nagz(root, binary, force=()):
    r = subprocess.run([str(binary), str(root), *(x for l in force for x in ("--force-warn", l))], capture_output=True, text=True)
    found, path = set(), None
    for line in r.stdout.splitlines():
        m = re.match(r"\s+--> (.+):(\d+):(\d+)$", line)
        if m:
            path = (m[1], int(m[2]))
        m = re.match(r"\s+= note: `(.+)`$", line)
        if m and path:
            found.add((path[0], path[1], m[1]))
    if r.returncode not in (0, 1):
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


def fixtures(args):
    files = sorted((REPO / "fixtures").rglob("*.rs.txt"))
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
        (d / "src/lib.rs").write_text("".join(f"pub mod {n};\n" for n in names))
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
    ngz = nagz(root, nagz_binary(), force)
    name, corpus = "simee", f"auto-mobile-oss/simee at {pin[:12]}"
    if force:
        files = compiled(root)
        clip, ngz = ({x for x in found if x[2] in force and x[0] in files} for found in (clip, ngz))
        name, corpus = "simee-force-warn", f"{corpus}, --force-warn, the {len(files)} files clippy compiled"
    write(pathlib.Path(args.out), name, name, corpus, table(clip, ngz))


p = argparse.ArgumentParser()
sub = p.add_subparsers(dest="cmd", required=True)
f = sub.add_parser("fixtures"); f.add_argument("--check", action="store_true"); f.add_argument("--update", action="store_true")
s = sub.add_parser("simee"); s.add_argument("checkout"); s.add_argument("--jobs", type=int, default=3); s.add_argument("--force-warn", default="")
for x in (f, s):
    x.add_argument("--out", default=str(REPO / "target/scoreboard"))
a = p.parse_args()
{"fixtures": fixtures, "simee": simee}[a.cmd](a)
