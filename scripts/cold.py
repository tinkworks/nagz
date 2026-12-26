#!/usr/bin/env python3
"""`nagz --types` beside `cargo clippy --all-targets` as a CI runner has them: time, memory and findings (docs: README, "Types").

    scripts/cold.py NAGZ DIR.. [--target DIR] [--max-memory MIB]

NAGZ is a release build with the feature `types`, each DIR a workspace. For each it runs both tools, one after the other, in a target
directory of its own that starts empty (`--target`, default a temporary one, removed at the end): with nothing built, and
again with the dependencies built and the workspace's own crates not, as a CI cache has them. What cargo downloads is fetched before.
Three lints are on, by `--force-warn`, so an `allow` hides no place: `unwrap_used`, `expect_used` and `disallowed_methods`.

It prints a table: seconds, the most memory of the tool with all the processes it started (their resident sets, added up ten times a
second), and the findings by file, line, column and message that both have and that one of them has alone. It exits with 1 when one has
some alone and with 2 when a run failed. Use a quiet machine: each run is done once.
"""
import argparse, os, pathlib, re, subprocess, sys, tempfile, time

LINTS = ["clippy::unwrap_used", "clippy::expect_used", "clippy::disallowed_methods"]
# `file:line:column: level: message`, which both print with `--message-format short`.
FINDING = re.compile(r"^(\S.*?)(:\d+:\d+): (?:warning|error)(?:\[[^]]*\])?: (.*)$")
SAYS = ("used `unwrap", "used `expect", "use of a disallowed method")


def resident(root):
    """The bytes that the process `root` and all below it have resident now."""
    page, children, sizes = os.sysconf("SC_PAGE_SIZE"), {}, {}
    for process in filter(str.isdigit, os.listdir("/proc")):
        try:
            stat = pathlib.Path("/proc", process, "stat").read_text()
            pages = pathlib.Path("/proc", process, "statm").read_text().split()[1]
        except (OSError, IndexError):
            continue  # It ended meanwhile.
        # The name before the last `)` may have anything in it.
        children.setdefault(int(stat[stat.rindex(")") + 2:].split()[1]), []).append(int(process))
        sizes[int(process)] = int(pages) * page
    total, todo = 0, [root]
    while todo:
        process = todo.pop()
        total += sizes.get(process, 0)
        todo += children.get(process, [])
    return total


def run(command, cwd, env):
    """Seconds, the peak in bytes, the exit code, and what it printed on stdout and stderr."""
    with tempfile.TemporaryFile("w+") as out, tempfile.TemporaryFile("w+") as err:
        start, peak = time.monotonic(), 0
        process = subprocess.Popen(command, cwd=cwd, env=env, stdout=out, stderr=err)
        while process.poll() is None:
            peak = max(peak, resident(process.pid))
            time.sleep(0.1)
        seconds = time.monotonic() - start
        out.seek(0), err.seek(0)
        return seconds, peak, process.returncode, out.read(), err.read()


def findings(text):
    found = (FINDING.match(line) for line in text.splitlines())
    # clippy has a `#[path]` module as `tests/../../other/src/a.rs`, once for each crate that loads it.
    return {(os.path.normpath(m[1]) + m[2], m[3]) for m in found if m and m[3].startswith(SAYS)}


def compare(nagz, folder, target, max_memory):
    """The rows of a workspace, and whether both tools have the same findings. `target` is for this workspace alone."""
    env = {**os.environ, "CARGO_INCREMENTAL": "0", "CARGO_TERM_COLOR": "never"}
    subprocess.run(["cargo", "fetch", "--quiet"], cwd=folder, env=env, check=True)
    on = [word for lint in LINTS for word in ("--preview", lint, "--force-warn", lint)]
    limit = ["--max-memory", str(max_memory)] if max_memory else []
    tools = {
        "nagz --types": [nagz, ".", "--types", "--message-format", "short", *limit, *on],
        "cargo clippy": ["cargo", "clippy", "--offline", "--workspace", "--all-targets", "--message-format", "short", "--",
                         "--cap-lints", "warn", *(word for lint in LINTS for word in ("--force-warn", lint))],
    }
    rows, found = [], {}
    for tool, command in tools.items():
        here = {**env, "CARGO_TARGET_DIR": str(target / tool.split()[-1].strip("-"))}
        for built in ("nothing", "dependencies"):
            if built == "dependencies":
                subprocess.run(["cargo", "clean", "--offline", "--quiet", "--workspace"], cwd=folder, env=here, check=True)
            seconds, peak, code, out, err = run(command, folder, here)
            # nagz has 4 for a lint at deny that it doesn't port, too; without this line it checked nothing with types.
            ran = code == 0 if tool == "cargo clippy" else re.search("^types: ", err, re.M)
            if not ran:
                fail(tool, folder, code, err)
            found.setdefault(tool, set()).update(findings(out + err))
            rows.append((folder.name, tool, built, seconds, peak))
    ours, clippys = found.values()
    return rows, (folder.name, len(ours & clippys), sorted(ours - clippys), sorted(clippys - ours))


def fail(tool, folder, code, err):
    print(f"{tool} failed in {folder} ({code}):\n{err[-2000:]}", file=sys.stderr)
    sys.exit(2)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("nagz", type=pathlib.Path)
    parser.add_argument("dirs", type=pathlib.Path, nargs="+", metavar="DIR")
    parser.add_argument("--target", type=pathlib.Path)
    parser.add_argument("--max-memory", type=int)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(dir=args.target) as target:
        done = [compare(args.nagz.resolve(), folder.resolve(), pathlib.Path(target).resolve() / str(n), args.max_memory)
                for n, folder in enumerate(args.dirs)]
    print("| | | built before | seconds | peak memory |\n| --- | --- | --- | ---: | ---: |")
    for name, tool, built, seconds, peak in (row for rows, _ in done for row in rows):
        print(f"| {name} | `{tool}` | {built} | {seconds:.1f} | {peak / 2**30:.1f} GB |")
    print("\n| | both | nagz only | clippy only |\n| --- | ---: | ---: | ---: |")
    for _, (name, both, ours, clippys) in done:
        print(f"| {name} | {both} | {len(ours)} | {len(clippys)} |")
    alone = [(who, place, says) for _, (_, _, *each) in done for who, some in zip(("nagz", "clippy"), each) for place, says in some]
    for who, place, says in alone[:40]:
        print(f"{who} only: {place}: {says}", file=sys.stderr)
    sys.exit(bool(alone))


if __name__ == "__main__":
    main()
