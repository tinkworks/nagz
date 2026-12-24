"""Seeds compile errors in the macOS code of a workspace, and compares what rustc and `--errors` say of them (nagz#12).

    python3 -I errors_replay.py seed <checkout> <dir>
    python3 -I errors_replay.py rustc <checkout> <dir> <round> <out.jsonl> -- <cargo check arguments>
    python3 -I errors_replay.py compare <out.jsonl> <spike's stdout> <round> <checkout> <dir> [--host <spike's stdout>] [--show N]

`seed` writes <dir>/<round>/<path> for the files that hold macOS code, each round with one family of errors, since rustc
stops at the first family: `names` (a call of a function that isn't there, a path through a type that isn't there, a type
that isn't there), `imports` (of a name that isn't there) and `types` (an argument too many, a value of another type).
Only a crate's own library is seeded, or its binary where it has none: rustc doesn't check the rest of a package whose
library fails. `seeds.json` there says where. `rustc` checks one crate after the other, dependents first, with the round's files in place, and puts the
checkout's own back. `compare` counts (file, line, code). An empty or failed side is an error, never zeros. With
`--host`, the spike's output for the same overlay without `--target`, it also says which seeds only the target shows."""
import collections, json, pathlib, re, subprocess, sys

MAC = re.compile(r'target_os = "macos"|target_vendor = "apple"')
MOD = re.compile(r'#\[cfg\((?:target_os = "macos"|target_vendor = "apple"|all\(target_os = "macos"[^\n]*)\)\]\s*(?:pub(?:\([^)]*\))? )?mod (\w+);')
CALL = re.compile(r"(?<![\w.:!])(?<!fn )([a-z][a-z0-9_]{3,})(?=\()")
USE = re.compile(r"^\s*use [\w:]+::(\w+);$")
PATH = re.compile(r"(?<![\w:<&])([A-Z]\w+)(?=::[a-z]\w*\()")
TYPE = re.compile(r"(?<=: )&?([A-Z]\w+)(?=[,)])")
ARG = re.compile(r"(?<!fn )\b[a-z][a-z0-9_]{3,}\((?:[^()\"|']*[^()\"|',\s])()\)")
VALUE = re.compile(r"(?<=[ (])(true|false|\d+)(?=[;,)]|$)")
SEEDS = {
    "names": (("E0425", CALL, "nagz_missing"), ("E0433", PATH, "NagzMissing"), ("E0425", TYPE, "NagzMissing")),
    "imports": (("E0432", USE, "NagzMissing"),),
    "types": (("E0061", ARG, ", ()"), ("E0308", VALUE, '"nagz"')),
}
SKIP = re.compile(r"^\s*(//|#|\*|macro_rules|\"|fn |pub |const |static |impl |struct |mod )")
KEYWORDS = {"match", "while", "return", "unsafe", "assert", "matches"}
EVERY, PER_FILE = 12, 12
# A comment, a string, a raw string or a character: a seed there would be no error, or one of syntax.
TEXT = re.compile(r'//[^\n]*|/\*.*?\*/|b?r(#*)".*?"\1|b?"(?:\\.|[^"\\])*"|\'(?:\\.[^\']*|[^\\\'])\'', re.S)


def mac_files(root):
    """The files under a `mod` or in themselves for macOS, and those with a part for it."""
    out = set()
    for f in sorted(root.glob("*/*/**/*.rs")):
        if f.relative_to(root).parts[0] not in ("apps", "crates"):
            continue
        parts = f.relative_to(root).parts
        package = root / parts[0] / parts[1]
        in_binary = parts[3:] == ("main.rs",) or parts[3:4] == ("bin",)
        if parts[2] != "src" or (in_binary and (package / "src/lib.rs").exists()):
            continue
        text = f.read_text()
        if MAC.search(text):
            out.add(f)
        base = f.parent if f.name in ("lib.rs", "main.rs", "mod.rs") else f.with_suffix("")
        for name in MOD.findall(text):
            for m in (base / f"{name}.rs", *(base / name).rglob("*.rs")):
                if m.is_file():
                    out.add(m)
    return sorted(out)


def seed(root, out):
    seeds = []
    for rnd, kinds in SEEDS.items():
        for f in mac_files(root):
            text = f.read_text()
            lines = text.split("\n")
            code_only = TEXT.sub(lambda m: re.sub(r"[^\n]", "\0", m.group(0)), text).split("\n")
            rel, last, count = str(f.relative_to(root)), -EVERY, 0
            for i, line in enumerate(code_only):
                if i - last < EVERY or count == PER_FILE or SKIP.match(line):
                    continue
                for k in range(len(kinds)):
                    code, pattern, new = kinds[(count + k) % len(kinds)]
                    m = pattern.search(line)
                    if m and m.group(1) not in KEYWORDS:
                        lines[i] = lines[i][: m.start(1)] + new + lines[i][m.end(1) :]
                        seeds.append({"round": rnd, "file": rel, "line": i + 1, "code": code})
                        last, count = i, count + 1
                        break
            if count:
                new = out / rnd / rel
                new.parent.mkdir(parents=True, exist_ok=True)
                new.write_text("\n".join(lines))
    (out / "seeds.json").write_text(json.dumps(seeds))
    print(dict(collections.Counter((s["round"], s["code"]) for s in seeds)))


def rustc(root, out, rnd, to, args):
    meta = json.loads(subprocess.check_output(["cargo", "metadata", "--format-version=1", "--no-deps", "--locked"], cwd=root))
    members = {str(pathlib.Path(p["manifest_path"]).parent.relative_to(root)): p for p in meta["packages"]}
    seeded = sorted({"/".join(s["file"].split("/")[:2]) for s in json.loads((out / "seeds.json").read_text()) if s["round"] == rnd})
    names = {p["name"]: d for d, p in members.items()}
    uses = {d: {names[x["name"]] for x in p["dependencies"] if x["name"] in names and x["kind"] != "dev"} for d, p in members.items()}
    order, seen = [], set()

    def visit(d):
        if d not in seen:
            seen.add(d)
            for u in sorted(uses[d]):
                visit(u)
            order.append(d)

    for d in sorted(members):
        visit(d)
    with open(to, "w") as sink:
        for d in reversed([d for d in order if d in seeded]):
            files = [f for f in (out / rnd / d).rglob("*.rs")]
            own = {f: (root / f.relative_to(out / rnd)).read_bytes() for f in files}
            try:
                for f in files:
                    (root / f.relative_to(out / rnd)).write_bytes(f.read_bytes())
                run = subprocess.run(["cargo", "check", "-p", members[d]["name"], "--message-format=json", *args], cwd=root, capture_output=True, text=True)
            finally:
                for f, text in own.items():
                    (root / f.relative_to(out / rnd)).write_bytes(text)
            errors = [m for m in map(json.loads, run.stdout.splitlines()) if m["reason"] == "compiler-message" and m["message"]["level"] == "error"]
            sink.write(json.dumps({"crate": d, "exit": run.returncode, "errors": [e["message"] for e in errors]}) + "\n")
            print(d, run.returncode, len(errors), "" if errors else run.stderr[-300:], flush=True)


def rustc_found(path, root):
    out, silent = set(), []
    code = lambda e: (e["code"] or {}).get("code") or ("ra::UnresolvedMacroCall" if "cannot find" in e["message"] else "ra::syntax")
    for crate in map(json.loads, open(path)):
        before = len(out)
        for e in crate["errors"]:
            for s in filter(lambda s: s["is_primary"], e["spans"]):
                # In a macro of the standard library's: where it is called.
                while s.get("expansion") and s["file_name"].startswith("/"):
                    s = s["expansion"]["span"]
                out.add((s["file_name"], s["line_start"], code(e)))
                break
        if len(out) == before:
            silent.append(crate["crate"])
    if not out:
        sys.exit(f"{path}: no error of rustc's")
    return out, silent


def spike_found(path, rnd):
    text = open(path).read()
    parts = [p for p in text.split("\n== ") if p.split("\n", 1)[0].rstrip("/").endswith("/" + rnd)]
    if len(parts) != 1:
        sys.exit(f"{path}: no one part for the overlay {rnd}")
    found = re.findall(r"--> (.+):(\d+):\d+\n   = note: `(.+)`", parts[0])
    return {(f, int(l), c) for f, l, c in found}


def compare(rustc_out, spike_out, rnd, root, out, host, show):
    real, silent = rustc_found(rustc_out, root)
    ours = spike_found(spike_out, rnd)
    seeded = json.loads((out / "seeds.json").read_text())
    print(f"{rnd}: {sum(s['round'] == rnd for s in seeded)} seeds; crates where rustc has no error: {silent or 'none'}")
    codes = sorted({c for _, _, c in real | ours})
    print("| code | both | spike only | rustc only |\n|---|--:|--:|--:|")
    for c in codes:
        a, b = {x for x in real if x[2] == c}, {x for x in ours if x[2] == c}
        print(f"| {c} | {len(a & b)} | {len(b - a)} | {len(a - b)} |")
    at = lambda s: {(f, l) for f, l, _ in s}
    r, o = at(real), at(ours)
    hit = {(s["file"], s["line"]) for s in seeded if s["round"] == rnd}
    for c in sorted({s["code"] for s in seeded if s["round"] == rnd}):
        mine = {(s["file"], s["line"]) for s in seeded if s["round"] == rnd and s["code"] == c} & r
        print(f"seeds for {c} that rustc reports: {len(mine)}, of them the spike: {len(mine & o)}")
    print(f"lines with no seed: rustc {len(r - hit)}, spike {len(o - hit)}, both {len(r & o - hit)}")
    print(f"lines, any code: both {len(r & o)}, spike only {len(o - r)}, rustc only {len(r - o)}")
    if host:
        h = at(spike_found(host, rnd))
        print(f"of rustc's lines, the spike without --target reports {len(r & h)}, and only with it {len((r & o) - h)}")
    for what, some in (("spike only", ours - real), ("rustc only", real - ours)):
        for f, l, c in sorted(some)[:show]:
            text = (out / rnd / f if (out / rnd / f).is_file() else root / f).read_text().split("\n")[l - 1]
            print(f"{what}: {c} {f}:{l}: {text.strip()[:150]}")


def main():
    args, cargo = sys.argv[1:], []
    if "--" in args:
        i = args.index("--")
        args, cargo = args[:i], args[i + 1 :]
    options = {}
    for name in ("--host", "--show"):
        if name in args:
            i = args.index(name)
            options[name] = args[i + 1]
            del args[i : i + 2]
    path = lambda p: pathlib.Path(p).resolve()
    match args:
        case ["seed", root, out]:
            seed(path(root), path(out))
        case ["rustc", root, out, rnd, to]:
            rustc(path(root), path(out), rnd, to, cargo)
        case ["compare", a, b, rnd, root, out]:
            compare(a, b, rnd, path(root), path(out), options.get("--host"), int(options.get("--show", 0)))
        case _:
            sys.exit(__doc__)


main()
