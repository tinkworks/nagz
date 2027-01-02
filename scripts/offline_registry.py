#!/usr/bin/env python3
"""Lints of nagz against real clippy on the crates of a local cargo registry (README, "Batch 12 on crates.io").

    scripts/offline_registry.py run --nagz PATH --lints LINT.. [--work DIR] [--target DIR] [--out FILE] [--registry GLOB] [CRATE..]
    scripts/offline_registry.py table [--out FILE]

`run` copies each crate (all of the registry, or the ones named) to DIR, keeps the dependencies of its manifest that are
not optional, and runs `cargo clippy --offline --lib --bins` with `--all-features` (without, if that doesn't build), then again
with `--profile test`, force-warning the lints, and nagz on the copy with `--force-warn`. A finding is (file, line, column,
lint, message). A crate that doesn't build offline is skipped: its dependencies may not be in the registry. For each crate it
writes the findings both give, those only nagz gives and those only clippy gives, and which files the build read.
`table` prints, by lint, what both give, what only nagz gives by what explains it (a `cfg` that is off, code that only a test
build has, a file that no build read, or nothing of those, which is a false positive) and what only clippy gives.
"""
import argparse, collections, glob, json, os, pathlib, re, shutil, subprocess, sys, time, tomllib

REPO = pathlib.Path(__file__).resolve().parent.parent
TOOLCHAIN = tomllib.loads((REPO / "rust-toolchain.toml").read_text())["toolchain"]["channel"]


def dependency(name, spec):
    """One line of `[dependencies]`: the crate as the registry has it, without what needs a crate that may not be there."""
    spec = {"version": spec} if isinstance(spec, str) else spec
    if spec.get("optional") or ("path" in spec and "version" not in spec):
        return None
    features = ", ".join(f'"{f}"' for f in spec.get("features", []))
    package = f', package = "{spec["package"]}"' if "package" in spec else ""
    defaults = "true" if spec.get("default-features", True) else "false"
    return f'{name} = {{ version = "{spec.get("version", "*")}", default-features = {defaults}, features = [{features}]{package} }}'


def rewrite_manifest(crate):
    """Rewrite the crate's Cargo.toml to what builds offline: its targets, its dependencies and its features."""
    table = tomllib.load(open(crate + "/Cargo.toml", "rb"))
    package = table["package"]
    out = ["[package]", f'name = "{package["name"]}"', f'version = "{package["version"]}"', f'edition = "{package.get("edition", "2018")}"']
    if "build" in package:
        out.append(f"build = {json.dumps(package['build'])}")
    lib = table.get("lib", {})
    out.append("[lib]")
    for key in ("path", "name"):
        if key in lib:
            out.append(f'{key} = "{lib[key]}"')
    if lib.get("proc-macro"):
        out.append("proc-macro = true")
    for b in table.get("bin", []):
        out += ["[[bin]]", f'name = "{b["name"]}"', f'path = "{b.get("path", "src/bin/" + b["name"] + ".rs")}"']
        if b.get("required-features"):
            out.append(f"required-features = {json.dumps(b['required-features'])}")
    for section in ("dependencies", "build-dependencies"):
        out.append(f"[{section}]")
        tables = [table.get(section, {})]
        for key, target in table.get("target", {}).items():
            if not any(w in key for w in ("windows", "wasm", "android", "ios", "macos", "redox", "wasi", "hermit", "fuchsia")):
                tables.append(target.get(section, {}))
        for deps in tables:
            out += [line for name, spec in deps.items() if (line := dependency(name, spec))]
    features = table.get("features", {})
    out.append("[features]")
    for name, members in features.items():
        out.append(f'{name} = [{", ".join(chr(34) + m + chr(34) for m in members if m in features)}]')
    out.append("[workspace]")
    open(crate + "/Cargo.toml", "w").write("\n".join(out) + "\n")


# rustc's own lints that nagz ports, which have no `clippy::`.
RUSTC = {"dead_code", "deprecated", "ellipsis_inclusive_range_patterns", "non_camel_case_types", "non_snake_case", "non_upper_case_globals", "path_statements",
         "redundant_semicolons", "unexpected_cfgs", "unsafe_code", "unused_attributes", "unused_braces", "unused_doc_comments", "unused_imports", "unused_labels", "unused_macros", "unused_parens", "while_true"}


def full(lint):
    return lint if lint in RUSTC else "clippy::" + lint


def clippy_findings(stdout, lints):
    """What clippy's JSON says about `lints`, and whether the build finished."""
    found, finished = set(), False
    for line in stdout.splitlines():
        try:
            m = json.loads(line)
        except ValueError:
            continue
        finished = m.get("success", finished) if m.get("reason") == "build-finished" else finished
        msg = m.get("message")
        code = (msg or {}).get("code") or {}
        if m.get("reason") == "compiler-message" and code.get("code", "") in map(full, lints):
            for s in msg["spans"]:
                if s["is_primary"] and s["file_name"].startswith("src/"):
                    found.add((s["file_name"], s["line_start"], s["column_start"], code["code"], msg["message"]))
                    break
    return found, finished


def nagz_findings(nagz, crate, lints):
    cmd = [nagz, crate, "--preview", "all", "--check-cfg-off"] + [x for lint in lints for x in ("--force-warn", full(lint))]
    lines = subprocess.run(cmd, capture_output=True, text=True).stdout.splitlines()
    found = set()
    for i, line in enumerate(lines):
        m = re.match(r"\s+--> (src/\S+):(\d+):(\d+)", line)
        lint = re.search(r"`((?:clippy::)?\w+)`", lines[i + 1]) if m and i + 1 < len(lines) else None
        if lint and lint[1] in map(full, lints):
            found.add((m[1], int(m[2]), int(m[3]), lint[1], lines[i - 1].split(": ", 1)[1]))
    return found


def run(args):
    env = dict(os.environ, RUSTUP_TOOLCHAIN=args.toolchain, CARGO_TARGET_DIR=args.target, CARGO_INCREMENTAL="0",
               CARGO_PROFILE_DEV_DEBUG="0", CARGO_BUILD_JOBS="2")
    result = {}
    for source in sorted(glob.glob(os.path.expanduser(args.registry))):
        name = os.path.basename(source.rstrip("/"))
        if args.crates and name not in args.crates:
            continue
        crate = os.path.join(args.work, name)
        shutil.rmtree(crate, ignore_errors=True)
        shutil.copytree(source, crate)
        try:
            rewrite_manifest(crate)
        except (KeyError, ValueError) as e:
            result[name] = {"error": f"manifest: {e}"}
            continue
        for f in glob.glob(crate + "/**/*.rs", recursive=True):
            os.utime(f)  # so that cargo checks it again
        started = time.time() - 1

        def clippy(targets, features):
            cmd = ["cargo", "clippy", "--offline", *targets, *features, "--message-format=json", "--quiet", "--", "-A", "clippy::all"]
            cmd += [x for lint in args.lints for x in ("--force-warn", full(lint))]
            return subprocess.run(cmd, cwd=crate, env=env, capture_output=True, text=True, timeout=900)

        try:
            features = ["--all-features"]
            theirs, finished = clippy_findings((r := clippy(["--lib", "--bins"], features)).stdout, args.lints)
            if not finished:
                features = []
                theirs, finished = clippy_findings((r := clippy(["--lib", "--bins"], features)).stdout, args.lints)
            if finished:
                more, again = clippy_findings(clippy(["--lib", "--bins", "--profile", "test"], features).stdout, args.lints)
                theirs |= more if again else set()
        except subprocess.TimeoutExpired:
            result[name] = {"error": "timeout"}
            continue
        if not finished:
            result[name] = {"error": "clippy failed: " + r.stderr.strip()[-300:]}
            shutil.rmtree(crate, ignore_errors=True)
            continue
        ours = nagz_findings(args.nagz, crate, args.lints)
        package = tomllib.load(open(crate + "/Cargo.toml", "rb"))["package"]["name"]
        read = set()
        for dep_info in glob.glob(f"{args.target}/debug/build/{package}/*/out/*.d"):
            if os.path.getmtime(dep_info) >= started:
                read |= {t for t in dep_info_text(dep_info) if t.endswith(".rs") and not t.startswith("/")}
        only_ours = sorted(ours - theirs)
        result[name] = {
            "both": sorted(ours & theirs),
            "extra": [x for x in only_ours if x[0] in read],
            "unread": [x for x in only_ours if x[0] not in read],
            "missed": sorted(theirs - ours),
            "files_read": len(read),
        }
        print(name, len(ours & theirs), len(result[name]["extra"]), len(result[name]["unread"]), len(theirs - ours), flush=True)
        shutil.rmtree(crate, ignore_errors=True)
        json.dump(result, open(args.out, "w"), indent=1)
    json.dump(result, open(args.out, "w"), indent=1)


def dep_info_text(path):
    return open(path).read().replace(":", " ").split()


def indent(line):
    return len(line) - len(line.lstrip())


def explained_by(lines, line):
    """What explains a finding that clippy doesn't make, from the text around it: `cfg`, `test`, or None."""
    if any(re.match(r"\s*#!\[cfg\(", l) for l in lines[:80]):
        return "cfg"
    # The attributes after the docs, before the item.
    j = line
    while j < len(lines) and j - line < 400 and (lines[j].lstrip().startswith(("///", "//!", "#[")) or not lines[j].strip()):
        if re.match(r"\s*#\[cfg\(", lines[j]) and not re.match(r"\s*#\[cfg\(test\)\]", lines[j]):
            return "cfg"
        j += 1
    # The items around it, outermost last, and the attributes above each header.
    heads, i, current = [line - 1], line - 1, indent(lines[line - 1]) if line - 1 < len(lines) else 0
    while i > 0:
        i -= 1
        text = lines[i]
        if not text.strip() or text.lstrip().startswith(("//", "#[", ")", "]", "}")):
            continue
        if indent(text) < current:
            current = indent(text)
            heads.append(i)
            if current == 0:
                break
    for head in heads:
        while head > 0 and lines[head - 1].strip() and not lines[head - 1].strip().startswith(("#[", "//", "#![")) \
                and not lines[head - 1].strip().endswith(("}", ";", "{")):
            head -= 1
        k = head - 1
        while k >= 0 and lines[k].lstrip().startswith(("#[", "//", "#![")):
            if re.match(r"\s*#\[cfg\(", lines[k]):
                return "test" if re.match(r"\s*#\[cfg\(test\)\]", lines[k]) else "cfg"
            if re.match(r"\s*#\[test\]", lines[k]):
                return "test"
            k -= 1
    return None


def declared_under(crate, rel, depth=0):
    """What the `mod` that loads `rel` says: `cfg` or `test` when the declaration, or one of the files above, has it."""
    if depth > 8 or rel in ("src/lib.rs", "src/main.rs") or not rel.startswith("src/"):
        return None
    base, folder = os.path.basename(rel), os.path.dirname(rel)
    name, parent = (os.path.basename(folder), os.path.dirname(folder)) if base == "mod.rs" else (base[:-3], folder)
    for above in [parent + "/mod.rs", parent + ".rs"] if parent != "src" else ["src/lib.rs", "src/main.rs"]:
        path = os.path.join(crate, above)
        if not os.path.exists(path):
            continue
        lines = open(path, errors="replace").read().split("\n")
        if any(re.match(r"\s*#!\[cfg\(", l) for l in lines[:80]):
            return "cfg"
        for at, text in enumerate(lines):
            by_path = re.match(r'\s*#\[path\s*=\s*"([^"]*)"\]', text) and text.split('"')[1].endswith(base)
            if by_path or re.match(r"\s*(pub(\([^)]*\))?\s+)?mod\s+" + re.escape(name) + r"\s*;", text):
                k = at - 1
                while k >= 0 and lines[k].lstrip().startswith(("#[", "//")):
                    if re.match(r"\s*#\[cfg\(", lines[k]):
                        return "test" if re.match(r"\s*#\[cfg\(test\)\]", lines[k]) else "cfg"
                    k -= 1
                return declared_under(crate, above, depth + 1)
    return None


def table(args):
    result = json.load(open(args.out))
    built = {k: v for k, v in result.items() if "error" not in v}
    rows = collections.defaultdict(collections.Counter)
    for name, v in built.items():
        matches = glob.glob(os.path.expanduser(os.path.join(os.path.dirname(args.registry), name)))
        if not matches:
            continue
        files = {}
        for lint, key in [(x, "both") for x in v["both"]] + [(x, "missed") for x in v["missed"]]:
            rows[lint[3].removeprefix("clippy::")][key] += 1
        for x in v["extra"] + v["unread"]:
            if x[0] not in files:
                files[x[0]] = open(os.path.join(matches[0], x[0]), errors="replace").read().split("\n")
            why = "unread" if x in v["unread"] else explained_by(files[x[0]], x[1]) or declared_under(matches[0], x[0]) or "unexplained"
            rows[x[3].removeprefix("clippy::")][why] += 1
    print(f"{len(result)} crates, {len(built)} built offline, {sum(v['files_read'] for v in built.values())} files read\n")
    print("| lint | both | nagz only: `cfg` off | nagz only: test code | nagz only: file not read | nagz only: unexplained | clippy only |")
    print("|---|--:|--:|--:|--:|--:|--:|")
    for lint, r in sorted(rows.items()):
        print(f"| `{lint}` | {r['both']} | {r['cfg']} | {r['test']} | {r['unread']} | {r['unexplained']} | {r['missed']} |")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)
    for name in ("run", "table"):
        p = sub.add_parser(name)
        p.add_argument("--out", default="registry.json")
        p.add_argument("--registry", default="~/.cargo/registry/src/*/*")
    runner = sub.choices["run"]
    runner.add_argument("--nagz", required=True)
    runner.add_argument("--lints", nargs="+", required=True)
    runner.add_argument("--work", default="registry-work")
    runner.add_argument("--target", default="registry-target")
    runner.add_argument("--toolchain", default=TOOLCHAIN)
    runner.add_argument("crates", nargs="*")
    options = parser.parse_args()
    if options.command == "run":
        options.work, options.target, options.nagz, options.out = (os.path.abspath(p) for p in (options.work, options.target, options.nagz, options.out))
        os.makedirs(options.work, exist_ok=True)
        options.lints = [lint.removeprefix("clippy::") for lint in options.lints]
        run(options)
    else:
        table(options)
