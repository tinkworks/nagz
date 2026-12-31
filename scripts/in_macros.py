#!/usr/bin/env python3
"""nagz against real clippy on code that a macro of the same crate writes (docs: README, "What a file's macros write").

    scripts/in_macros.py [LINT..] [--jobs N]

NAGZ=path uses that nagz binary and builds nothing.

It puts all the code of a fixture (fixtures/**/*.rs.txt) into a macro of the file, in three ways:
- body: the definition has it, `macro_rules! wrapped { () => { .. } } wrapped! {}`;
- tts: the call gives it as `$($t:tt)*`;
- items: the call gives it as `$($i:item)*`.
It does so three times: with the macro in the file of the call, with it in another one (`shared.rs`, by a `#[macro_use] mod shared;`), whose ways
are `body, shared` and so on, and with it in a library (`lib/`, a package that the crate depends on by a path), called by its path.
A fixture that has a `$`, a `macro_rules!`, a module in another file or a `//!` further down is left out, and so is one that doesn't
compile so. Each is a crate of its own for the pinned clippy, with and without `--test`, and for nagz, every ported lint at warn.

It prints, for each lint (or each LINT, by its name with or without `clippy::`) and each way, the findings both give, those only nagz
gives and those only clippy gives, by line and column. It exits 1 when nagz gives one that clippy doesn't, and names those. What a lint
has here says what it is in `Lint::within`: with clippy's findings in `body` it is `Written`, with those in `tts` alone `Given`.
"""
import argparse, collections, concurrent.futures, importlib.util, json, os, pathlib, re, subprocess, sys, tempfile

HERE = pathlib.Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("scoreboard", HERE / "scoreboard.py")
sb = importlib.util.module_from_spec(spec)
spec.loader.exec_module(sb)

WAYS = {
    "body": ("macro_rules! wrapped { () => { ", " } } ", "wrapped! {}\n"),
    "tts": ("macro_rules! wrapped { ($($t:tt)*) => { $($t)* } } ", "wrapped! { ", " }\n"),
    "items": ("macro_rules! wrapped { ($($i:item)*) => { $($i)* } } ", "wrapped! { ", " }\n"),
}
SHARED = ", shared"
LIBRARY = ", library"


def wrapped(text, way):
    """The files of a crate with all of `text` after its first comments and attributes in a macro, each line where it was; None when it can't be."""
    if "$" in text or "macro_rules" in text or text.startswith("// bin") or re.search(r"^\s*(pub )?mod \w+;", text, re.M):
        return None
    lines = text.split("\n")
    head = 0
    while head < len(lines) and re.match(r"\s*$|//(?!/)|#!", lines[head]):
        head += 1
    rest = "\n".join(lines[head:])
    if re.search(r"^\s*#!\[|^//!", rest, re.M):
        return None
    top = "".join(line + "\n" for line in lines[:head])
    first, second, third = WAYS[way.removesuffix(SHARED).removesuffix(LIBRARY)]
    of_body = way.startswith("body")
    if way.endswith(LIBRARY):
        definition, call = (first + rest + second, third) if of_body else (first, second + rest + third)
        return {"src/lib.rs": top + "outside::" + call, "lib/src/lib.rs": "#[macro_export] " + definition + "\n"}
    if not way.endswith(SHARED):
        return {"src/lib.rs": top + (first + rest + second if of_body else first + second + rest) + third}
    shared = "#[macro_use] mod shared; "
    if of_body:
        # The comments stay, so that each line is where it was.
        above = "".join(("" if line.startswith("#!") else line) + "\n" for line in lines[:head])
        return {"src/lib.rs": top + shared + third, "src/shared.rs": above + first + rest + second + "\n"}
    return {"src/lib.rs": top + shared + second + rest + third, "src/shared.rs": first + "\n"}


def clippy(crate, lints):
    """clippy's (lint, file, line, column) set, with and without `--test`; None when the code doesn't compile."""
    found, extern = set(), []
    if (crate / "lib").is_dir():
        made = crate / "liboutside.rmeta"
        r = subprocess.run(["rustc", "--edition=2024", "--crate-type=lib", "--crate-name=outside", "--emit=metadata", "-o", str(made), "--cap-lints=allow",
                            "lib/src/lib.rs"], cwd=crate, env=sb.env(), capture_output=True)
        if r.returncode:
            return None
        extern = ["--extern", f"outside={made}"]
    for test in ([], ["--test"]):
        r = subprocess.run(["clippy-driver", "--edition=2024", "--crate-type=lib", "--emit=metadata", "-o", str(crate / "out"), "--error-format=json",
                            "--cap-lints=warn", *test, *extern, *(x for l in lints for x in ("-W", l)), "src/lib.rs"], cwd=crate, env=sb.env(), capture_output=True, text=True)
        for line in r.stderr.splitlines():
            m = json.loads(line) if line.startswith("{") else {}
            if m.get("level") == "error":
                return None
            code = (m.get("code") or {}).get("code")
            if code in lints:
                found |= {(code, s["file_name"], s["line_start"], s["column_start"]) for s in m["spans"] if s["is_primary"]}
    return found


def nagz(crate, lints, binary):
    of = lambda prefix: "".join(f'{l.removeprefix("clippy::")} = "warn"\n' for l in lints if l.startswith("clippy::") == prefix)
    package = lambda name: f'[package]\nname = "{name}"\nversion = "0.0.0"\nedition = "2024"\n'
    depends = ""
    if (crate / "lib").is_dir():
        (crate / "lib/Cargo.toml").write_text(package("outside"))
        depends = '[dependencies]\noutside = { path = "lib" }\n'
    (crate / "Cargo.toml").write_text(f'{package("x")}{depends}[workspace]\nmembers = ["."]\n[lints.rust]\n{of(False)}[lints.clippy]\n{of(True)}')
    r = subprocess.run([str(binary), str(crate), "--preview", "all"], capture_output=True, text=True)
    if r.returncode not in (0, 1) and not sb.only_lints(r.returncode, r.stderr):
        sys.exit(f"nagz failed ({r.returncode}):\n{r.stderr[-2000:]}")
    found, at = set(), None
    for line in r.stdout.splitlines():
        if m := re.match(r"\s+--> (.*/)?(src/[^/]+):(\d+):(\d+)$", line):
            # Clippy isn't asked for the library itself.
            at = None if (m[1] or "").endswith("lib/") else (m[2], int(m[3]), int(m[4]))
        elif (m := re.match(r"\s+= note: `([^`]+)`", line)) and at:
            found.add((m[1], *at))
    return found


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("lints", nargs="*")
    p.add_argument("--jobs", type=int, default=os.cpu_count() or 1)
    args = p.parse_args()
    ported = sorted(sb.ported())
    asked = {n if n in ported else f"clippy::{n}" for n in args.lints} or set(ported)
    if unknown := asked - set(ported):
        sys.exit(f"not ported: {', '.join(sorted(unknown))}")
    binary = sb.nagz_binary()
    ways = [way + at for at in ("", SHARED, LIBRARY) for way in WAYS]
    with tempfile.TemporaryDirectory() as d:
        crates = []
        for f in sorted((sb.REPO / "fixtures").rglob("*.rs.txt")):
            name = str(f.relative_to(sb.REPO / "fixtures")).removesuffix(".rs.txt")
            for way in ways:
                if (files := wrapped(f.read_text(), way)) is not None:
                    crate = pathlib.Path(d) / f"{name.replace('/', '-')}-{way.replace(', ', '-')}"
                    for path, text in files.items():
                        (crate / path).parent.mkdir(parents=True, exist_ok=True)
                        (crate / path).write_text(text)
                    crates.append((name, way, crate, {path: text.split("\n") for path, text in files.items()}))
        # nagz is asked last: clippy-driver reads the levels of no `Cargo.toml`, and shouldn't find one that differs.
        with concurrent.futures.ThreadPoolExecutor(args.jobs) as pool:
            theirs = list(pool.map(lambda c: clippy(c[2], ported), crates))
            ours = list(pool.map(lambda c: nagz(c[2], ported, binary), crates))
    counts, wrong, compared = collections.defaultdict(lambda: collections.defaultdict(lambda: [0, 0, 0])), [], set()
    for (name, way, _, files), clip, ngz in zip(crates, theirs, ours):
        if clip is None:
            continue
        compared.add((name, way))
        for site in {s for s in clip | ngz if s[0] in asked}:
            kind = 0 if site in clip and site in ngz else 1 if site in ngz else 2
            counts[site[0]][way][kind] += 1
            if kind == 1:
                wrong.append(f"{site[0]} {name} ({way}) {site[1]}:{site[2]}:{site[3]}: {files[site[1]][site[2] - 1].strip()[:120]}")
    if not compared:
        sys.exit("no fixture was compared")
    print("| lint | " + " | ".join(f"{way}: both, nagz only, clippy only" for way in ways) + " |\n|---|" + "---|" * len(ways))
    for lint in sorted(counts):
        print(f"| `{lint}` | " + " | ".join(", ".join(map(str, counts[lint][way])) for way in ways) + " |")
    print(f"\n{len({n for n, _ in compared})} fixtures compared, {len(compared)} crates; {len(crates) - len(compared)} that don't compile so")
    for line in wrong:
        print("only nagz:", line)
    sys.exit(1 if wrong else 0)


if __name__ == "__main__":
    main()
