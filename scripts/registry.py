#!/usr/bin/env python3
"""nagz against real clippy on the most downloaded crates of crates.io, for some lints (docs: README, "The parity scoreboard").

    scripts/registry.py fetch DIR [--count N]
    scripts/registry.py compare DIR LINT.. [--jobs N] [--timeout SECONDS] [--limit N] [--out FILE]
    scripts/registry.py classify DIR

`fetch` downloads the newest release of the N most downloaded crates (default 250) into DIR/crates/NAME-VERSION, one folder
each. The files are somebody else's code: nothing here runs them but cargo, as a build of a dependency does.

`compare` runs clippy (the toolchain in rust-toolchain.toml; `cargo clippy --all-targets`, else `--lib --bins`) with each LINT
forced on (`--force-warn`: an `allow` doesn't hide a site) and nagz (the same lints forced) in each crate, and keeps the sites
(file, line, lint) of the files that clippy compiled, as `scoreboard.py corpus` does. It prints, per lint, the findings both
give, those only nagz gives (false positives) and those only clippy gives (false negatives), each with the text of its line, and
writes DIR/registry.json. A crate that doesn't build is listed and counts for nothing. LINT is a clippy lint's name
(`map_unwrap_or`), with or without `clippy::`.

`classify` reads DIR/registry.json and says, for the sites only nagz gives, which are in code that a `cfg` leaves out of
clippy's build or in tests that its run couldn't build (README: nagz reports code under a `cfg` that is off): read off the text of
the file, by indentation, so a guess that a person checks for what it can't explain. It exits 1 when some site has no such reason.

The first run needs the network (crates.io, for the crates and their dependencies); all of them share DIR/target.
"""
import argparse, collections, importlib.util, io, json, os, pathlib, re, shutil, subprocess, sys, tarfile, time, urllib.request

HERE = pathlib.Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("scoreboard", HERE / "scoreboard.py")
sb = importlib.util.module_from_spec(spec)
spec.loader.exec_module(sb)

AGENT = {"User-Agent": "nagz-registry-check (https://github.com/tinkworks/nagz)"}


def get(url):
    with urllib.request.urlopen(urllib.request.Request(url, headers=AGENT), timeout=60) as r:
        return r.read()


def fetch(args):
    root = pathlib.Path(args.dir) / "crates"
    root.mkdir(parents=True, exist_ok=True)
    got, page = [], 1
    while len(got) < args.count:
        listing = json.loads(get(f"https://crates.io/api/v1/crates?sort=downloads&per_page=100&page={page}"))["crates"]
        if not listing:
            break
        for c in listing:
            version = c.get("max_stable_version") or c["newest_version"]
            folder = root / f"{c['name']}-{version}"
            if not folder.is_dir():
                try:
                    data = get(f"https://static.crates.io/crates/{c['name']}/{c['name']}-{version}.crate")
                    with tarfile.open(fileobj=io.BytesIO(data), mode="r:gz") as t:
                        for m in t.getmembers():
                            # `NAME-VERSION/..`: the first component goes.
                            parts = pathlib.PurePosixPath(m.name).parts[1:]
                            if not parts or not (m.isfile() or m.isdir()):
                                continue
                            m.name = str(pathlib.PurePosixPath(*parts))
                            t.extract(m, folder, filter="data")
                except Exception as e:  # one crate that can't be fetched doesn't end the run
                    print(f"{c['name']}: {e}", file=sys.stderr)
                    shutil.rmtree(folder, ignore_errors=True)
                    continue
            got.append(folder.name)
            if len(got) == args.count:
                break
        page += 1
        time.sleep(1)
    (pathlib.Path(args.dir) / "crates.json").write_text(json.dumps(got, indent=1) + "\n")
    print(f"{len(got)} crates in {root}")


def line_text(folder, file, line):
    try:
        return (folder / file).read_text(errors="replace").splitlines()[line - 1].strip()[:140]
    except (OSError, IndexError):
        return ""


def _indent(line):
    return len(line) - len(line.lstrip())


def _attributes(lines, at):
    """The attributes directly above line `at` (0-based), as one text, in source order."""
    out, k = [], at - 1
    while k >= 0:
        s = lines[k].strip()
        if s.startswith("#["):
            out.append(s)
        elif s.startswith("//"):
            pass
        elif re.fullmatch(r"[)\],]+", s) or s.endswith((",", "(", ")]")) or re.match(r"(any|all|not|feature|target_|test|windows|unix|debug_assertions|doc|miri)", s):
            out.append(s)
        else:
            break
        k -= 1
    return " ".join(reversed(out))


def _causes(text):
    """What the attributes in `text` say of when the code is built: "test" or "cfg"."""
    found = set()
    for m in re.finditer(r"cfg\(", text):
        depth, k = 1, m.end()
        while k < len(text) and depth:
            depth += {"(": 1, ")": -1}.get(text[k], 0)
            k += 1
        found.add("test" if re.fullmatch(r"\s*test\s*", text[m.end():k - 1]) else "cfg")
    if re.search(r"#\[(?:tokio::)?test\b|#\[bench\b", text):
        found.add("test")
    return found


ITEM = re.compile(r"^\s*(pub(\([^)]*\))?\s+)?((unsafe|async|const|default|extern(\s+\"[^\"]*\")?)\s+)*(fn|impl|mod|trait|struct|enum|macro_rules!|union|static|const|type)\b")


def guards(folder, file, line):
    """Why clippy may not have seen the code at `file`:`line` of the crate in `folder`, though it compiled the file: the
    set of "cfg" (an item, a block or a `mod` around it, or the file, has a `cfg`), "test" (`cfg(test)` or a test function: a
    run that couldn't build the tests doesn't see it), "target" (a test, bench or example), "macro_rules" (in a macro's body).
    Empty when nothing explains it. Read off the text by indentation, so it is a guess: what it can't explain is looked at by hand."""
    path = pathlib.Path(folder) / file
    try:
        lines = path.read_text(errors="replace").splitlines()
    except OSError:
        return set()
    at = line - 1
    if not 0 <= at < len(lines):
        return set()
    found = _causes(_attributes(lines, at))
    need = _indent(lines[at])
    # A struct or an enum whose fields or variants are under a `cfg` has the finding at its head.
    if lines[at].rstrip().endswith("{"):
        for below in lines[at + 1:at + 40]:
            if below.strip() and _indent(below) <= need:
                break
            found |= _causes(below.strip()) if below.strip().startswith("#[") else set()
    for m in range(at - 1, -1, -1):
        l = lines[m]
        if not l.strip() or not (_indent(l) < need and l.rstrip().endswith("{")):
            continue
        need = _indent(l)
        found |= _causes(_attributes(lines, m))
        head = m
        while head > 0 and not ITEM.match(lines[head]) and m - head < 25 and not (lines[head].rstrip().endswith("{") and lines[head].lstrip().startswith(("if ", "match ", "for ", "while ", "loop", "else", "} else", "let ", "unsafe {"))):
            head -= 1
        head = head if ITEM.match(lines[head]) else m
        found |= _causes(_attributes(lines, head))
        if "macro_rules!" in l:
            found.add("macro_rules")
        if need == 0:
            break
    if re.search(r"^#!\[cfg\(", "\n".join(lines[:40]), re.M):
        found.add("cfg")
    stem = path.stem if path.stem not in ("mod", "lib", "main") else path.parent.name
    for other in pathlib.Path(folder).rglob("*.rs"):
        try:
            text = other.read_text(errors="replace").splitlines()
        except OSError:
            continue
        for n, l in enumerate(text):
            if re.match(rf"\s*(pub(\([^)]*\))?\s+)?mod\s+{re.escape(stem)}\s*;", l):
                found |= _causes(_attributes(text, n))
    if pathlib.PurePosixPath(file).parts[:1] in (("tests",), ("benches",), ("examples",), ("build.rs",)):
        found.add("target")
    return found - {"target"} if found == {"target"} else found


def classify(args):
    """Sort the sites only nagz gives, in DIR/registry.json, by what may explain them."""
    work = pathlib.Path(args.dir).resolve()
    doc = json.loads((work / "registry.json").read_text())
    unexplained = []
    print("| lint | nagz only | under a `cfg` or in tests clippy didn't build | no explanation |\n|---|--:|--:|--:|")
    for lint, t in doc["lints"].items():
        mine = [x for x in t["nagz_only"]]
        bad = []
        for site in mine:
            where = site.split("  ")[0]
            crate, rest = where.split("/", 1)
            file, number = rest.rsplit(":", 1)
            if not guards(work / "crates" / crate, file, int(number)) - {"macro_rules"}:
                bad.append(site)
        unexplained += [(lint, x) for x in bad]
        print(f"| `{lint}` | {len(mine)} | {len(mine) - len(bad)} | {len(bad)} |")
    for lint, site in unexplained:
        print(f"unexplained {lint}: {site}")
    sys.exit(1 if unexplained else 0)


def compare(args):
    work = pathlib.Path(args.dir).resolve()
    names = [n if "::" in n else f"clippy::{n}" for n in args.lints]
    force = [x for n in names for x in ("--force-warn", n)]
    binary = sb.nagz_binary()
    env = dict(sb.env(), CARGO_TARGET_DIR=str(work / "target"))
    crates = json.loads((work / "crates.json").read_text())[: args.limit or None]
    totals = {n: {"both": [], "nagz_only": [], "clippy_only": []} for n in names}
    built, failed = [], []
    for i, crate in enumerate(crates, 1):
        folder = work / "crates" / crate
        out = None
        for targets in (["--all-targets"], ["--lib", "--bins"]):
            try:
                r = subprocess.run(["cargo", "clippy", "--message-format=json", "--quiet", "-j", str(args.jobs), *targets, "--", *force],
                                   cwd=folder, env=env, capture_output=True, text=True, timeout=args.timeout)
            except subprocess.TimeoutExpired:
                break
            found = sb.parse_clippy(r.stdout, folder)
            if found is not None:
                out = (r.stdout, found)
                break
        if out is None:
            failed.append(crate)
            print(f"[{i}/{len(crates)}] {crate}: clippy did not finish", flush=True)
            continue
        try:
            files = sb.compiled(folder, out[0])
        except sb.Failed:
            files = set()
        clip = {x for x in out[1] if x[2] in names and x[0] in files}
        ngz = sb.nagz(folder, binary, force, soft=True)
        if ngz is None:
            failed.append(crate)
            continue
        ngz = {x for x in ngz if x[2] in names and x[0] in files}
        built.append(crate)
        for site in clip | ngz:
            kind = "both" if site in clip and site in ngz else "nagz_only" if site in ngz else "clippy_only"
            totals[site[2]][kind].append(f"{crate}/{site[0]}:{site[1]}  {line_text(folder, site[0], site[1])}")
        counts = {k: sum(len(v[k]) for v in totals.values()) for k in ("both", "nagz_only", "clippy_only")}
        print(f"[{i}/{len(crates)}] {crate}: so far {counts}", flush=True)
    doc = {"toolchain": sb.TOOLCHAIN, "clippy": sb.version(["cargo", "clippy", "--version"]), "crates": len(built), "failed": failed,
           "lints": {n: {k: sorted(v) for k, v in t.items()} for n, t in totals.items()}}
    (work / "registry.json").write_text(json.dumps(doc, indent=1) + "\n")
    print(f"\n{len(built)} crates compared, {len(failed)} that did not build: {', '.join(failed)}\n")
    print("| lint | both | nagz only (false positives) | clippy only (false negatives) |\n|---|--:|--:|--:|")
    for n, t in totals.items():
        print(f"| `{n}` | {len(t['both'])} | {len(t['nagz_only'])} | {len(t['clippy_only'])} |")
    for n, t in totals.items():
        for kind in ("nagz_only", "clippy_only"):
            for x in sorted(t[kind]):
                print(f"{n} {kind}: {x}")
    sys.exit(1 if any(t["nagz_only"] for t in totals.values()) else 0)


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = p.add_subparsers(dest="cmd", required=True)
    f = sub.add_parser("fetch")
    f.add_argument("dir")
    f.add_argument("--count", type=int, default=250)
    k = sub.add_parser("classify")
    k.add_argument("dir")
    c = sub.add_parser("compare")
    c.add_argument("dir")
    c.add_argument("lints", nargs="+")
    c.add_argument("--jobs", type=int, default=2)
    c.add_argument("--timeout", type=int, default=900)
    c.add_argument("--limit", type=int, default=0)
    args = p.parse_args()
    {"fetch": fetch, "classify": classify, "compare": compare}[args.cmd](args)


if __name__ == "__main__":
    main()
