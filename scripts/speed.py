#!/usr/bin/env python3
"""What a change costs nagz: the table a pull request shows, and the check of the speed record (README, "Speed").

    scripts/speed.py table --before NAGZ --after NAGZ --large DIR --small DIR [--reps N] [--threads N] [--default] [--out DIR]
    scripts/speed.py record --base REV
    scripts/speed.py targets --nagz NAGZ

`table` runs two release builds of nagz on the commits that two git checkouts have, in turn, so that what else the
machine does meets both. Per workspace it takes the time and the most memory held without a cache, with every file in it,
and with one file changed (`--base HEAD`), and writes each run as a report of tinkworks/perf-report, whose `compare` says of
each metric FASTER, SLOWER, NO REAL DIFFERENCE or, with too few runs or too much noise, CAN'T TELL. It prints that as
Markdown, and below it what perf-report doesn't compare: the medians of processor time and, on macOS, of instructions.
It copies the commit to a temporary directory below cargo's target directory, where perf-report is built too, once, from
the commit pinned here; the reports go with it, or stay in the new directory `--out`. Times decide nothing in CI: the test `speed` counts work instead.
Both check the lints in preview too, or with `--default` only those that a user of the workspaces gets.
It exits 1 when the two print different findings, 2 when there is no comparison, and 3 when perf-report can't tell for some metric.

`record` fails when tests/speed/record.toml has a higher number than at REV and no new `why` says why.

`targets` checks a release build against the owner's speed targets, tests/speed/targets.toml: it counts nagz's
instructions with valgrind's cachegrind, so that the speed of the machine doesn't matter, and exits 1 when a run needs
more than its target allows. It exits 2 when it couldn't measure. Linux on x86-64 only: elsewhere the counts differ.
"""
import argparse, concurrent.futures, ctypes, json, os, pathlib, platform, re, shutil, statistics, subprocess, sys, tempfile, time, tomllib

REPO = pathlib.Path(__file__).resolve().parent.parent
RECORD = "tests/speed/record.toml"
TARGETS = REPO / "tests/speed/targets.toml"
MAC = sys.platform == "darwin"
# By its commit, which no one can change, until it has a release that ci/tools.txt can pin (tinkworks/perf-report#4).
PERF_REPORT = "543d9ce44c506094a7afecc7841134d0758c420b"
MAX_RUNS = 20  # What perf-report compares at most, of each build.
WITHIN = 5  # Percent: where the runs can't show that a metric moved by no more than this, the answer is CAN'T TELL.


def git(at, *args):
    # Large files that git keeps elsewhere are no Rust files, and must not be fetched.
    env = dict(os.environ, GIT_LFS_SKIP_SMUDGE="1")
    return subprocess.run(["git", "-C", str(at), *args], check=True, capture_output=True, text=True, env=env).stdout


def reaped(command, out, err):
    """Run a command, and give its exit status and what it used."""
    if MAC:
        child = subprocess.Popen(["/usr/bin/time", "-l", *command], stdout=out, stderr=err)
        _, status, usage = os.wait4(child.pid, 0)
        child.returncode = os.waitstatus_to_exitcode(status)
        return child.returncode, usage
    # Linux counts the memory of the process that starts a program as the program's own peak, and this one holds more than nagz
    # does on a small workspace. So a shell, which holds little, starts it and ends, and this process, which takes over what its
    # descendants leave (PR_SET_CHILD_SUBREAPER), waits for it. The shell says its number on the pipe that it has as standard input.
    if ctypes.CDLL(None, use_errno=True).prctl(36, 1, 0, 0, 0):
        raise OSError(ctypes.get_errno(), "prctl(PR_SET_CHILD_SUBREAPER)")
    number, says = os.pipe()
    try:
        subprocess.run(["/bin/sh", "-c", '"$@" & echo $! >&0', "sh", *command], stdin=says, stdout=out, stderr=err, check=True)
        pid = int(os.read(number, 32))
    finally:
        os.close(number), os.close(says)
    _, status, usage = os.wait4(pid, 0)
    return os.waitstatus_to_exitcode(status), usage


def run(command):
    """One run: its output, and wall ms, processor ms, peak MB and, on macOS, millions of instructions."""
    started = time.perf_counter()
    with tempfile.TemporaryFile() as out, tempfile.TemporaryFile() as err:
        code, usage = reaped(command, out, err)
        wall = (time.perf_counter() - started) * 1000
        out.seek(0), err.seek(0)
        text, notes = out.read(), err.read().decode()
    # 4 with these errors alone: every file was checked, and not every lint that the workspace has at deny.
    lints = all("nagz didn't check them" in e or "no lint is on" in e for e in notes.splitlines() if e.startswith("error: "))
    if code not in (0, 1) and not (code == 4 and lints):
        sys.exit(f"{' '.join(command)}: exit {code}\n{notes}")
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
    """The machine, as a report of perf-report names its kind."""
    if MAC:
        cpu, memory = (subprocess.check_output(["sysctl", "-n", k], text=True).strip() for k in ("machdep.cpu.brand_string", "hw.memsize"))
    else:
        cpu = re.search(r"model name\s*: (.*)", pathlib.Path("/proc/cpuinfo").read_text())
        cpu = cpu[1] if cpu else platform.machine()
        memory = os.sysconf("SC_PAGE_SIZE") * os.sysconf("SC_PHYS_PAGES")
    arch = {"arm64": "aarch64"}.get(platform.machine(), platform.machine())
    return {"os": "macos" if MAC else sys.platform, "arch": arch, "cpu": cpu, "cpus": os.cpu_count(), "memory_gib": round(int(memory) / 2**30)}


class NoComparison(Exception):
    """perf-report couldn't be built, or gave no answer."""


def perf_report(target):
    """The program of the pinned perf-report, built below cargo's target directory when it isn't there."""
    root = target.resolve() / "tools" / f"perf-report-{PERF_REPORT}"
    program = root / "bin" / "perf-report"
    if not program.exists():
        r = subprocess.run(["cargo", "install", "--quiet", "--locked", "--git", "https://github.com/tinkworks/perf-report", "--rev", PERF_REPORT, "--root", str(root), "perf-report"],
                           capture_output=True, text=True)
        if r.returncode or not program.exists():
            raise NoComparison(f"can't build perf-report at {PERF_REPORT}: exit {r.returncode}\n{r.stderr}")
    return str(program)


def reports(rows, kind, to):
    """Write one report for each run of each build: `rows` has a label and, by build, the numbers of its runs. Gives the files by build."""
    files = {}
    for name in ("before", "after"):
        files[name] = []
        for i in range(len(rows[0][1][name])):
            metrics = [{"name": f"{label}: {title}", "value": runs[name][i][key], "unit": unit, "better": "lower"}
                       for label, runs in rows for key, title, unit in (("wall", "time", "ms"), ("peak", "peak memory", "MB"))]
            file = to / f"{name}-{i + 1}.json"
            file.write_text(json.dumps({"version": 1, "machine": kind, "metrics": metrics}, indent=1) + "\n")
            files[name].append(str(file))
    return files


def compared(program, files):
    """What perf-report says of the two builds, and of how many metrics it can't tell."""
    r = subprocess.run([program, "compare", "--within", str(WITHIN), "--main", *files["before"], "--change", *files["after"]], capture_output=True, text=True)
    unsure = re.search(r"^\d+ faster, .*\b(\d+) can't tell, (\d+) not compared$", r.stdout, re.M)
    if r.returncode or not unsure:
        raise NoComparison(f"perf-report compare: exit {r.returncode}\n{r.stdout}{r.stderr}")
    return r.stdout.rstrip(), int(unsure[1]) + int(unsure[2])


def medians(rows):
    """The Markdown table of what perf-report doesn't compare yet: counts are tinkworks/perf-report#6."""
    keys = [("cpu", "processor, ms")] + [("instructions", "instructions, M")] * MAC
    lines = ["| | build | " + " | ".join(title for _, title in keys) + " |", "|---|---|" + "---|" * len(keys)]
    for label, runs in rows:
        for name in runs:
            cells = []
            for key, _ in keys:
                values = [r[key] for r in runs[name]]
                middle = statistics.median(values)
                digits = 1 if middle < 100 else 0
                cells.append(f"{middle:.{digits}f} ({min(values):.{digits}f} to {max(values):.{digits}f})")
            lines.append(f"| {label if name == 'before' else ''} | {name} | " + " | ".join(cells) + " |")
    return "\n".join(lines)


def table(args):
    target = pathlib.Path(os.environ.get("CARGO_TARGET_DIR", REPO / "target"))
    target.mkdir(parents=True, exist_ok=True)
    try:
        program = perf_report(target)  # First: a build takes the machine that the runs are timed on.
        if args.out:
            pathlib.Path(args.out).mkdir(parents=True)  # A new one: reports of another comparison would mix with these.
        with tempfile.TemporaryDirectory(prefix="speed-", dir=target) as tmp:
            return timed(args, program, pathlib.Path(tmp))
    except (NoComparison, OSError) as e:
        print(f"speed.py table has no comparison: {e}", file=sys.stderr)
        return 2


def timed(args, program, tmp):
    load = os.getloadavg()[0]
    rows, same = [], True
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
        # Each once: with `--threads 1` two of them are one.
        for what, threads in dict.fromkeys([("no cache", args.threads), ("no cache", 1), ("cached", args.threads), ("one file changed", args.threads)]):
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
    said, unsure = compared(program, reports(rows, machine(), pathlib.Path(args.out) if args.out else tmp))
    print(f"```text\n{said}\n```\n\n{medians(rows)}")
    print(f"\n`perf-report compare --within {WITHIN}` at {PERF_REPORT[:7]}, main is the build before and the change the one after; below it, the median (fastest to slowest). "
          f"{args.reps} runs of each build in turn on {time.strftime('%Y-%m-%d')}, {platform.system()} {platform.release()}; "
          f"load {load:.1f} before, {os.getloadavg()[0]:.1f} after. Commands: `nagz DIR --threads N{'' if args.default else ' --preview all'}`, with `--cache FILE` and with `--base HEAD`. "
          f"Findings: {'the same' if same else '**different**'}.")
    if unsure:
        print(f"perf-report can't tell for {unsure} of the metrics: that is no pass", file=sys.stderr)
    return 1 if not same else 3 if unsure else 0


def runs_of_each(text):
    if not 1 <= int(text) <= MAX_RUNS:
        raise argparse.ArgumentTypeError(f"{text}: perf-report compares 1 to {MAX_RUNS} runs of each build")
    return int(text)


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


class Unmeasured(Exception):
    """A run that gave no number to judge."""


def limit(target):
    """The instructions that a target allows: those of the build whose time was measured, and as many as the time between
    that and the target has room for, at the same speed or at `per_second` where most of that run wasn't nagz's own."""
    speed = target.get("per_second", target["instructions"] / target["measured_seconds"])
    return target["instructions"] + (target["seconds"] - target["measured_seconds"]) * speed


def cold(parts, cached):
    """The instructions of a run without a cache, from runs that each found all but one part of the files in the cache:
    every one of them also did what the run that finds all of them does."""
    return sum(parts) - (len(parts) - 1) * cached


def split(sizes, parts):
    """The files, by size, dealt out into parts that take about the same time."""
    out = [[] for _ in range(parts)]
    for i, file in enumerate(sorted(sizes, key=lambda f: (-sizes[f], f))):
        out[i % parts if i // parts % 2 == 0 else parts - 1 - i % parts].append(file)
    return out


def counted(command, hits):
    """The instructions of one run of nagz, without those of the git it starts. `hits` judges how many files were in the
    cache, of how many: a cache that did something else would make the sum of the parts wrong."""
    r = subprocess.run(["valgrind", "--tool=cachegrind", "--cache-sim=no", "--cachegrind-out-file=/dev/null", *command], capture_output=True, text=True)
    refs, files = re.search(r"I\s+refs:\s+([\d,]+)", r.stderr), re.search(r"\b(?:files|changed)=(\d+) .*?\bcache_hits=(\d+)", r.stderr)
    if r.returncode not in (0, 1) or not refs or not files or not int(files[1]) or not hits(int(files[2]), int(files[1])):
        raise Unmeasured(f"{' '.join(command)}: exit {r.returncode}\n{r.stderr}")
    return int(refs[1].replace(",", ""))


def fetched(workspace, at):
    """The workspace at its commit, checked out in `at`."""
    git(".", "init", "-q", str(at))
    git(at, "fetch", "-q", "--depth", "1", f"https://github.com/{workspace['repository']}", workspace["commit"])
    git(at, "checkout", "-q", "--detach", workspace["commit"])  # A clone of a shallow repository has its HEAD alone.
    return at


def measure(nagz, workspace, tmp, pool):
    """Start the runs of a workspace; gives a function that waits for them: instructions by run, and the peak in MB."""
    lints, source = every_lint(nagz), tmp / "source"

    def copy(name):
        git(".", "clone", "-q", "--shared", str(source), str(tmp / name))
        return tmp / name

    whole = copy("whole")
    peak = max(run([nagz, str(whole), "--threads", "4", *lints])[1]["peak"] for _ in range(3))
    runs = {}
    wanted = {t["run"] for t in workspace["targets"]}
    if "cached" not in wanted:  # A small one: its run without a cache needs no parts.
        runs["no cache"] = [pool.submit(counted, [nagz, str(whole), "--threads", "1", *lints], lambda hits, _: hits == 0)]
    else:
        cache = tmp / "cache.json"
        run([nagz, str(whole), "--threads", "4", *lints, "--cache", str(cache)])

        def with_cache(name, checkout, hits):
            own = shutil.copy(cache, tmp / f"{name}.json")  # nagz locks and rewrites it.
            return pool.submit(counted, [nagz, str(checkout), "--threads", "1", *lints, "--cache", str(own)], hits)

        sizes = {f: (whole / f).stat().st_size for f in git(whole, "ls-files", "*.rs").splitlines()}
        runs["no cache"] = []
        for i, part in enumerate(split(sizes, os.cpu_count() or 1)):
            changed = copy(f"part-{i}")
            for file in part:
                with (changed / file).open("a") as f:
                    f.write("\n// Not in the cache.\n")
            runs["no cache"].append(with_cache(f"part-{i}", changed, lambda hits, files: hits < files))
        runs["cached"] = [with_cache("whole", whole, lambda hits, files: hits == files)]
    if "one file changed" in wanted:
        edited = copy("edited")
        edit(edited)
        runs["one file changed"] = [pool.submit(counted, [nagz, str(edited), "--threads", "1", *lints, "--base", "HEAD"], lambda *_: True)]

    def wait():
        got = {name: [f.result() for f in futures] for name, futures in runs.items()}
        out = {name: values[0] for name, values in got.items()}
        out["no cache"] = cold(got["no cache"], out.get("cached", 0))
        return out, peak

    return wait


def judge(workspaces, measured):
    """The table of the targets, and what is over: `measured` has instructions by run and the peak, by workspace."""
    lines, over = ["| workspace | run | target | allows | needs | of it |", "|---|---|--:|--:|--:|--:|"], []

    def row(name, what, target, unit, allowed, needs):
        lines.append(f"| {name} | {what} | {target} | {allowed:,.{unit[1]}f} {unit[0]} | {needs:,.{unit[1]}f} {unit[0]} | {needs / allowed * 100:.0f}% |")
        if needs > allowed:
            over.append(f"{name}, {what}: over its target of {target}, by {(needs / allowed - 1) * 100:.1f}%")

    for name, workspace in workspaces.items():
        instructions, peak = measured[name]
        for target in workspace["targets"]:
            row(name, target["run"], f"{target['seconds']} s", ("G instructions", 2), limit(target) / 1e9, instructions[target["run"]] / 1e9)
        row(name, "no cache, peak memory", f"{workspace['peak_mb']} MB", ("MB", 0), workspace["peak_mb"], peak)
    return lines, over


def targets(args):
    if MAC or platform.machine() != "x86_64" or not shutil.which("valgrind"):
        print("speed.py targets needs Linux on x86-64 and valgrind", file=sys.stderr)
        return 2
    workspaces = tomllib.loads(TARGETS.read_text())
    nagz = str(pathlib.Path(args.nagz).resolve())
    try:
        # Not below cargo's target directory: nagz takes a clippy.toml and cargo's configuration from above its root, and would
        # lint the workspaces at this repository's levels.
        with tempfile.TemporaryDirectory(prefix="nagz-speed-") as tmp, concurrent.futures.ThreadPoolExecutor(os.cpu_count()) as pool:
            places = {name: pathlib.Path(tmp) / name for name in workspaces}
            for name, workspace in workspaces.items():
                fetched(workspace, places[name] / "source")
            waits = {name: measure(nagz, workspace, places[name], pool) for name, workspace in workspaces.items()}
            measured = {name: wait() for name, wait in waits.items()}
    except (Unmeasured, OSError, subprocess.CalledProcessError) as e:
        print(f"speed.py targets couldn't measure: {e}\n{getattr(e, 'stderr', None) or ''}", file=sys.stderr)
        return 2
    lines, over = judge(workspaces, measured)
    print("\n".join(lines))
    for line in over:
        print(f"\n{line}")
        print(line, file=sys.stderr)
    return 1 if over else 0


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    t = commands.add_parser("table")
    for option in ("--before", "--after", "--large", "--small"):
        t.add_argument(option, required=True)
    t.add_argument("--reps", type=runs_of_each, default=10)
    t.add_argument("--threads", type=int, default=4)
    t.add_argument("--default", action="store_true")
    t.add_argument("--out")
    commands.add_parser("record").add_argument("--base", required=True)
    g = commands.add_parser("targets")
    g.add_argument("--nagz", required=True)
    args = parser.parse_args()
    sys.exit({"table": table, "record": record, "targets": targets}[args.command](args))


if __name__ == "__main__":
    main()
