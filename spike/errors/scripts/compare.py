#!/usr/bin/env python3
"""Seeds simee, runs `cargo check` and the spike on the same tree, and compares the errors by code, file and line.

compare.py seed <simee copy> <out dir> <target dir> <spike's target dir> [<target> [<cargo flag>...]]
                                    the rounds in SETS, one seeded tree each; for another target, those in TARGET_SETS
compare.py table <out dir>                                                  the table over every round in <out dir>

`seed` changes the copy and puts it back with `git checkout`: it must be a clean clone of its own.
"""
import collections
import json
import pathlib
import re
import subprocess
import sys
import time

# Packages that don't use each other, directly or through others, dev-dependencies included: an error in one never
# keeps `cargo check` from reaching another. Their dependents aren't checked, and aren't seeded.
SETS = {
    "a": ["sim-api", "emu-vmm", "emu-container", "sim-aap", "../xtask"],
    "b": ["sim-android", "sim-camera", "sim-recording", "emu-sdk", "sim-plan", "emu-gfxstream", "sim-api-core",
          "emu-whpx", "sim-audio", "emu-kvm"],
}
# The code only that target has. emu-vmm uses the other two, so it has a round of its own.
TARGET_SETS = {
    "x86_64-pc-windows-msvc": {"whpx": ["emu-whpx"], "vmm": ["emu-vmm/src/hv"]},
    "x86_64-unknown-linux-gnu": {"kvm": ["emu-kvm"], "vmm": ["emu-vmm/src/hv"]},
}
# rustc doesn't type check after an unknown macro or import, nor borrow check a body with a type error: a phase each.
PHASES = ["expansion", "names", "types", "items", "borrows"]
PER_KIND = {"a": 3, "b": 2, "whpx": 4, "kvm": 4, "vmm": 4}


def calm():
    while float(subprocess.run(["sysctl", "-n", "vm.loadavg"], capture_output=True, text=True).stdout.split()[1]) >= 16:
        time.sleep(10)


def cargo_errors(text, root):
    """Every error with a code, or a syntax or macro one, at its first primary span's outermost place."""
    found = {}
    for line in text.splitlines():
        if not line.startswith("{"):
            continue
        message = json.loads(line)
        if message.get("reason") != "compiler-message" or message["message"]["level"] != "error":
            continue
        message = message["message"]
        code = (message["code"] or {}).get("code", "")
        if not re.fullmatch(r"E\d{4}", code):
            if code or "cannot find macro" not in message["message"] and "expected" not in message["message"]:
                continue  # a denied lint, or "aborting due to"
            code = "macro" if "cannot find macro" in message["message"] else "syntax"
        spans = [s for s in message["spans"] if s["is_primary"]]
        if not spans:
            continue
        span = spans[0]
        while span["expansion"] and not (pathlib.Path(root) / span["file_name"]).is_file():
            span = span["expansion"]["span"]
        others = [s["line_start"] for s in message["spans"] if s["file_name"] == span["file_name"]]
        key = (code, span["file_name"], span["line_start"])
        found[key] = {"end": span["line_end"], "message": message["message"], "labels": others}
    return found


def run_cargo(root, target_dir, out, args=()):
    calm()
    start = time.time()
    env = dict(__import__("os").environ, CARGO_BUILD_JOBS="6", CARGO_TARGET_DIR=target_dir)
    done = subprocess.run(["cargo", "check", "--workspace", "--all-targets", "--locked", "--keep-going",
                           "--message-format=json", *args], cwd=root, env=env, capture_output=True, text=True)
    pathlib.Path(out).write_text(done.stdout)
    pathlib.Path(str(out) + ".err").write_text(done.stderr)
    if not any(line.startswith("{") for line in done.stdout.splitlines()):
        sys.exit(f"cargo check gave no messages: {done.stderr[-2000:]}")
    return time.time() - start


def run_spike(root, spike, out, args=()):
    calm()
    env = dict(__import__("os").environ, CARGO_BUILD_JOBS="6")
    start = time.time()
    done = subprocess.run([spike, root, "--json", "--threads", "6", *args], env=env, capture_output=True, text=True)
    pathlib.Path(out).write_text(done.stdout)
    pathlib.Path(str(out) + ".err").write_text(done.stderr)
    if done.returncode not in (0, 1, 3):
        sys.exit(f"the spike failed ({done.returncode}): {done.stderr[-2000:]}")
    return time.time() - start


def seed(root, out, target_dir, bins, target=None, *flags):
    out = pathlib.Path(out)
    out.mkdir(parents=True, exist_ok=True)
    if subprocess.run(["git", "status", "--porcelain", "--untracked-files=no"], cwd=root, capture_output=True,
                      text=True).stdout.strip():
        sys.exit(f"{root} has changes")
    args = ["--target", target, *flags] if target else []
    for name, packages in (TARGET_SETS[target] if target else SETS).items():
        for phase in PHASES:
            stem = f"{phase}-{name}"
            if (out / f"{stem}.spike.json").exists():
                continue
            dirs = [pathlib.Path(root) / "crates" / p for p in packages]
            dirs = [str((d if "/src/" in str(d) else d / "src").resolve()) for d in dirs]
            try:
                seeds = subprocess.run([f"{bins}/seed", phase, str(PER_KIND[name]), "1", *dirs], capture_output=True,
                                       text=True, check=True).stdout
                (out / f"{stem}.seeds").write_text(seeds.replace(str(pathlib.Path(root).resolve()) + "/", ""))
                cargo = run_cargo(root, target_dir, out / f"{stem}.cargo.json", args)
                spike = run_spike(root, f"{bins}/nagz-errors-spike", out / f"{stem}.spike.json", args)
            finally:
                subprocess.run(["git", "checkout", "-q", "--", "."], cwd=root, check=True)
            print(f"{stem}: {len(seeds.splitlines())} seeds, cargo check {cargo:.1f} s, spike {spike:.1f} s", flush=True)
    (out / "root").write_text(str(root))


def match(truth, findings):
    """Pairs each of rustc's errors with the spike's: same file and line and code, else same file and line."""
    by_line = collections.defaultdict(list)
    for finding in findings:
        by_line[finding["place"]["file"], finding["place"]["line"]].append(finding)
    result, used = {}, set()
    for key, info in truth.items():
        code, file, line = key
        here = by_line.get((file, line), [])
        same = [f for f in here if f["code"] == code]
        result[key] = "same" if same else "line" if here else None
        if result[key] is None:
            # rust-analyzer may point at another line of the same expression.
            near = [f for f in findings if f["place"]["file"] == file and f["code"] == code
                    and f["place"]["line"] <= info["end"] and line <= f["place"]["end_line"]]
            if near:
                result[key], here = "overlap", near
        used.update(id(f) for f in here)
    return result, [f for f in findings if id(f) not in used]


def table(out):
    out = pathlib.Path(out)
    root = (out / "root").read_text()
    rows = collections.defaultdict(collections.Counter)
    extra = []
    for cargo in sorted(out.glob("*.cargo.json")):
        stem = cargo.name.removesuffix(".cargo.json")
        truth = cargo_errors(cargo.read_text(), root)
        answer = json.loads((out / f"{stem}.spike.json").read_text().splitlines()[0])
        unknown = {(n["place"]["file"], n["place"]["line"]) for n in answer["not_checked"] if n["place"]}
        packages = {"/".join(p.split("/")[:2]) for p in (k[1] for k in truth)}
        # cargo says which targets failed: a package with only its library there never had its tests checked.
        failed = re.findall(r"could not compile `(\S+)` \((lib[a-z ]*)\)", (out / f"{stem}.cargo.json.err").read_text())
        names = {m["package_id"].split("#")[-1].split("@")[0]: m["package_id"].split(root)[-1].split("#")[0].strip("/")
                 for m in map(json.loads, filter(lambda l: l.startswith("{"), cargo.read_text().splitlines()))
                 if m.get("reason") == "compiler-message" and root in m["package_id"]}
        untested = tuple(names.get(p, "?") + "/" for p, t in failed if t == "lib" and (p, "lib test") not in failed)
        result, rest = match(truth, answer["findings"])
        seeded = {line.split("\t")[1] for line in (out / f"{stem}.seeds").read_text().splitlines()}
        for (code, file, line), how in result.items():
            rows[code]["rustc"] += 1
            rows[code][how or "missed"] += 1
            if how is None:
                if "-v" in sys.argv:
                    print(f"missed {stem} {code} {file}:{line} {truth[code, file, line]['message'][:110]}")
                if any(f == file and abs(l - line) <= 3 for f, l in unknown):
                    rows[code]["flagged"] += 1
        # Where cargo check stopped (a dependent of a seeded package) it says nothing, so nothing is false there.
        for f in rest:
            place = f["place"]
            if f"{place['file']}:{place['line']}" in seeded:
                why = "seeded"  # a real error; rustc stopped before it
            elif not any(place["file"].startswith(p + "/") for p in packages) or place["file"].startswith(untested):
                why = "unchecked"
            elif any(file == place["file"] for _, file, _ in truth):
                why = "beside"  # in a file with a real error: often what follows from it
            else:
                why = "alone"
            extra.append((stem, f, why))
    total = collections.Counter()
    print("| code | rustc | same line and code | same line, other code | same expression, other line | missed |")
    print("|---|--:|--:|--:|--:|--:|")
    for code, row in sorted(rows.items(), key=lambda r: -r[1]["rustc"]):
        total.update(row)
        print(f"| {code} | {row['rustc']} | {row['same']} | {row['line']} | {row['overlap']} | {row['missed']} |")
    print(f"| all | {total['rustc']} | {total['same']} | {total['line']} | {total['overlap']} | {total['missed']} |")
    print("\nonly the spike, by phase: at a seeded line rustc never reached | in a package rustc never reached | "
          "in a file with a real error | in a file without one")
    by_phase = collections.defaultdict(collections.Counter)
    for stem, _, why in extra:
        by_phase[stem][why] += 1
    for stem, row in by_phase.items():
        print(f"{stem}: {row['seeded']} | {row['unchecked']} | {row['beside']} | {row['alone']}")
    for stem, f, why in extra:
        if why in ("beside", "alone") and not stem.startswith("expansion") or "-v" in sys.argv:
            p = f["place"]
            print(f"extra {why} {stem} {f['code']} [{f['source']}] {p['file']}:{p['line']} {f['message'][:120]}")


if __name__ == "__main__":
    if len(sys.argv) >= 6 and sys.argv[1] == "seed":
        seed(*sys.argv[2:])
    elif len(sys.argv) >= 3 and sys.argv[1] == "table":
        table(sys.argv[2])
    else:
        sys.exit(__doc__)
