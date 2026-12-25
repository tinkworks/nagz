#!/usr/bin/env python3
"""What a change costs nagz: the table a pull request shows, and the check of the speed record (README, "Speed").

    scripts/speed.py table --before NAGZ --after NAGZ --large DIR --small DIR [--reps N] [--threads N] [--default]
    scripts/speed.py record --base REV

`table` runs two release builds of nagz on the commits that two git checkouts have, in turn, so that what else the
machine does meets both. It prints Markdown: per workspace the time without a cache, with every file in it, and with one
file changed (`--base HEAD`), each as the median of N runs with the fastest and the slowest, then processor time, the
most memory held and, on macOS, the instructions. It copies the commit to a temporary directory below cargo's target
directory and writes nowhere else. Times decide nothing in CI: the test `speed` counts work instead.
Both check the lints in preview too, or with `--default` only those that a user of the workspaces gets.
It exits 1 when the two print different findings.

`record` fails when tests/speed/record.toml has a higher number than at REV and no new `why` says why.
"""
import argparse, os, pathlib, platform, re, statistics, subprocess, sys, tempfile, time, tomllib

REPO = pathlib.Path(__file__).resolve().parent.parent
RECORD = "tests/speed/record.toml"
MAC = sys.platform == "darwin"


def git(at, *args):
    # Large files that git keeps elsewhere are no Rust files, and must not be fetched.
    env = dict(os.environ, GIT_LFS_SKIP_SMUDGE="1")
    return subprocess.run(["git", "-C", str(at), *args], check=True, capture_output=True, text=True, env=env).stdout


def run(command):
    """One run: its output, and wall ms, processor ms, peak MB and, on macOS, millions of instructions."""
    started = time.perf_counter()
    with tempfile.TemporaryFile() as out, tempfile.TemporaryFile() as err:
        child = subprocess.Popen((["/usr/bin/time", "-l"] if MAC else []) + command, stdout=out, stderr=err)
        _, status, usage = os.wait4(child.pid, 0)
        wall = (time.perf_counter() - started) * 1000
        child.returncode = os.waitstatus_to_exitcode(status)
        out.seek(0), err.seek(0)
        text, notes = out.read(), err.read().decode()
    # 4 with these errors alone: every file was checked, and not every lint that the workspace has at deny.
    lints = all("nagz didn't check them" in e or "no lint is on" in e for e in notes.splitlines() if e.startswith("error: "))
    if child.returncode not in (0, 1) and not (child.returncode == 4 and lints):
        sys.exit(f"{' '.join(command)}: exit {child.returncode}\n{notes}")
    numbers = {"wall": wall, "cpu": (usage.ru_utime + usage.ru_stime) * 1000, "peak": usage.ru_maxrss / 1024}
    if MAC:
        numbers["peak"] = int(re.search(r"(\d+)\s+peak memory footprint", notes)[1]) / 2**20
        numbers["instructions"] = int(re.search(r"(\d+)\s+instructions retired", notes)[1]) / 1e6
    return text, numbers


def every_lint(nagz):
    """The arguments with which this build checks the lints in preview too: none for one from before there were any."""
    r = subprocess.run([nagz, "--preview"], capture_output=True, text=True)
    return [] if "unknown argument" in r.stderr else ["--preview", "all"]


def edit(checkout):
    """Change one file, of the middle size among those of at least 1 kB: a new function at its end."""
    files = [f for f in git(checkout, "ls-files", "*.rs").splitlines() if (checkout / f).stat().st_size >= 1000]
    file = checkout / sorted(files, key=lambda f: ((checkout / f).stat().st_size, f))[len(files) // 2]
    with file.open("a") as f:
        f.write("\nfn added_by_speed_py(a: Option<u32>) -> u32 {\n    return a.map(|a| a + 1).unwrap_or(0);\n}\n")


def machine():
    if MAC:
        cpu, memory = (subprocess.check_output(["sysctl", "-n", k], text=True).strip() for k in ("machdep.cpu.brand_string", "hw.memsize"))
    else:
        cpu = re.search(r"model name\s*: (.*)", pathlib.Path("/proc/cpuinfo").read_text())
        cpu = cpu[1] if cpu else platform.machine()
        memory = os.sysconf("SC_PAGE_SIZE") * os.sysconf("SC_PHYS_PAGES")
    return f"{cpu}, {os.cpu_count()} cores, {int(memory) / 2**30:.0f} GB, {platform.system()} {platform.release()}"


def table(args):
    target = pathlib.Path(os.environ.get("CARGO_TARGET_DIR", REPO / "target"))
    target.mkdir(exist_ok=True)
    load = os.getloadavg()[0]
    rows, same = [], True
    with tempfile.TemporaryDirectory(prefix="speed-", dir=target) as tmp:
        tmp = pathlib.Path(tmp)
        builds = {"before": args.before, "after": args.after}
        lints = {name: [] if args.default else every_lint(nagz) for name, nagz in builds.items()}
        for size in ("large", "small"):
            checkout = tmp / size
            git(".", "clone", "-q", "--shared", str(pathlib.Path(getattr(args, size)).resolve()), str(checkout))
            caches = {}
            for name, nagz in builds.items():
                caches[name] = str(tmp / f"{size}-{name}.json")
                run([nagz, str(checkout), *lints[name], "--cache", caches[name]])
            count = len(git(checkout, "ls-files", "*.rs").splitlines())
            for what, threads in [("no cache", args.threads), ("no cache", 1), ("cached", args.threads), ("one file changed", args.threads)]:
                if what == "one file changed":
                    edit(checkout)
                extra = {"cached": lambda n: ["--cache", caches[n]], "one file changed": lambda _: ["--base", "HEAD"]}.get(what, lambda _: [])
                runs, printed = {n: [] for n in builds}, {}
                for _ in range(args.reps):
                    for name, nagz in builds.items():
                        printed[name], numbers = run([nagz, str(checkout), "--threads", str(threads), *lints[name], *extra(name)])
                        runs[name].append(numbers)
                same &= printed["before"] == printed["after"]
                rows.append((f"{size} ({count} files), {what}, {threads} thread{'s' * (threads > 1)}", runs))
    keys = [("wall", "time, ms"), ("cpu", "processor, ms"), ("peak", "peak, MB")] + [("instructions", "instructions, M")] * MAC
    print("| | build | " + " | ".join(title for _, title in keys) + " |\n|---|---|" + "---|" * len(keys))
    for label, runs in rows:
        for name in builds:
            cells = []
            for key, _ in keys:
                values = [r[key] for r in runs[name]]
                middle = statistics.median(values)
                digits = 1 if middle < 100 else 0
                cell = f"{middle:.{digits}f} ({min(values):.{digits}f} to {max(values):.{digits}f})"
                if name == "after":
                    cell += f", {(middle / statistics.median(r[key] for r in runs['before']) - 1) * 100:+.1f}%"
                cells.append(cell)
            print(f"| {label if name == 'before' else ''} | {name} | " + " | ".join(cells) + " |")
    print(f"\nMedian of {args.reps} runs of each build in turn (fastest to slowest) on {time.strftime('%Y-%m-%d')}: {machine()}; "
          f"load {load:.1f} before, {os.getloadavg()[0]:.1f} after. Commands: `nagz DIR --threads N{'' if args.default else ' --preview all'}`, with `--cache FILE` and with `--base HEAD`. "
          f"Findings: {'the same' if same else '**different**'}.")
    return 0 if same else 1


def lints_of(entry):
    """How many lints a meter has: their names, or before #67 their number."""
    return entry["lints"] if isinstance(entry["lints"], int) else len(entry["lints"])


def raised(old, new, budget):
    """The numbers of `new` that are higher than in `old` by more than the budget of the lints that the meter got, and
    have no reason written since."""
    out = []
    for name, entry in new.items():
        before = old.get(name)
        if not before:
            continue
        added = max(lints_of(entry) - lints_of(before), 0)
        more = entry["allocations"] > before["allocations"] + budget * added or (entry["calls"] > before["calls"] * 1.02 and not added)
        if more and entry.get("why") in (None, "", before.get("why")):
            out.append(f"{name}: {before['allocations']} to {entry['allocations']} allocations, {before['calls']} to {entry['calls']} calls")
    return out


def record(args):
    if subprocess.run(["git", "-C", str(REPO), "rev-parse", "--verify", "-q", f"{args.base}^{{commit}}"], capture_output=True).returncode:
        sys.exit(f"{args.base}: no such commit here")
    if not git(REPO, "ls-tree", "--name-only", args.base, RECORD):
        print(f"{args.base} has no {RECORD}: nothing to compare with")
        return 0
    old, new = tomllib.loads(git(REPO, "show", f"{args.base}:{RECORD}")), tomllib.loads((REPO / RECORD).read_text())
    found = raised(old["meters"], new["meters"], old["budget"])
    if new["budget"] > old["budget"]:
        found.append(f"budget: {old['budget']} to {new['budget']}")
    for line in found:
        print(f"{RECORD}: {line}, and no new `why` says why")
    return 1 if found else 0


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    t = commands.add_parser("table")
    for option in ("--before", "--after", "--large", "--small"):
        t.add_argument(option, required=True)
    t.add_argument("--reps", type=int, default=10)
    t.add_argument("--threads", type=int, default=4)
    t.add_argument("--default", action="store_true")
    commands.add_parser("record").add_argument("--base", required=True)
    args = parser.parse_args()
    sys.exit(table(args) if args.command == "table" else record(args))


if __name__ == "__main__":
    main()
