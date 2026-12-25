"""What fails a repository's pull requests in CI, what it costs, and whether nagz would have said so first (nagz#12).

    python3 -I ci_failures.py fetch <owner/repo> <dir> --until 2026-12-19 [--workflow ci.yml] [--skip ci-ok,..]
    python3 -I ci_failures.py table <dir>
    python3 -I ci_failures.py heads <dir> compile|doc
    python3 -I ci_failures.py compare <dir> compile|doc <outputs>

`fetch` reads the failed runs of a workflow and the logs of their failed jobs with `gh`, but for the jobs that `--skip`
names, and goes on where it stopped.
`table` counts causes, runs and minutes for two kinds of failure: a compile error with rustc's code, and an intra-doc
link lint. A cause is the first error of a run by path, code, message and line: runs with the same one failed for the
same reason. A cause that a push to `main` failed for too is one that pull requests got from `main`.
`heads` prints one run for each cause, with the commit that CI checked out and the workspace (`.` or a directory that
the step changed to). `compare` reads `<outputs>/<run>.txt`, a tool's findings on that commit in rustc's format, and
says for each cause how many of CI's lines the tool has, and how many more. A log or an output that is missing is
named and counted, never taken for "no error"; exit code 1 says so."""
import argparse, collections, concurrent.futures, datetime, json, pathlib, re, subprocess, sys

ANSI = re.compile(r"\x1b\[[0-9;]*m")
STAMP = re.compile(r"^\ufeff?(\d{4}-\d\d-\d\dT[\d:.]+Z) ?")
ERROR = re.compile(r"^error(?:\[(E\d+)\])?: (.*)")
PLACE = re.compile(r"^\s*--> (.+?):(\d+):\d+")
NOTE = re.compile(r"^\s*= note: `(E\d+)`")
CHECKOUT = re.compile(r"\+([0-9a-f]{40}):refs/remotes/")
STEP = re.compile(r"^##\[group\]Run (.*)")
CD = re.compile(r"\bcd ([\w./-]+) &&")
DOC = re.compile(r"unresolved link to|links to private item|is both an? |incompatible link kind")
KINDS = ("compile", "doc")


def gh(path, raw=False):
    """What GitHub answers, or None for a log that is gone (404)."""
    for _ in range(4):
        r = subprocess.run(["gh", "api", path], capture_output=True)
        if r.returncode == 0:
            return r.stdout if raw else json.loads(r.stdout)
        if raw and b"HTTP 404" in r.stderr:
            return None
    sys.exit(f"ci_failures: {path}: {r.stderr.decode(errors='replace').strip()}")


def pages(path, key):
    out, page = [], 1
    while True:
        got = gh(f"{path}&per_page=100&page={page}")
        out += got[key]
        if len(got[key]) < 100:
            return out, got["total_count"]
        page += 1


def fetch(repo, out, workflow, until, skip):
    (out / "logs").mkdir(parents=True, exist_ok=True)
    runs, total = pages(f"repos/{repo}/actions/workflows/{workflow}/runs?status=failure&created=<={until}", "workflow_runs")
    if len(runs) != total:
        # GitHub lists at most 1,000 runs of a search.
        sys.exit(f"ci_failures: GitHub has {total} failed runs and listed {len(runs)}")
    with concurrent.futures.ThreadPoolExecutor(6) as pool:
        jobs = list(pool.map(lambda r: pages(f"repos/{repo}/actions/runs/{r['id']}/jobs?filter=all", "jobs")[0], runs))
    kept = [
        {
            **{k: r[k] for k in ("id", "event", "head_branch", "head_sha", "created_at")},
            "jobs": [{k: j[k] for k in ("id", "name", "conclusion", "started_at", "completed_at")} for j in js],
        }
        for r, js in zip(runs, jobs)
    ]
    wanted = [j["id"] for r in kept for j in r["jobs"] if j["conclusion"] == "failure" and j["name"] not in skip]

    def log(job):
        file = out / "logs" / f"{job}.txt"
        if not file.exists():
            text = gh(f"repos/{repo}/actions/jobs/{job}/logs", raw=True)
            if text is None:
                return job
            file.write_bytes(text)

    with concurrent.futures.ThreadPoolExecutor(8) as pool:
        gone = [j for j in pool.map(log, wanted) if j]
    (out / "runs.json").write_text(json.dumps({"runs": kept, "wanted": wanted, "gone": gone}))
    print(f"{len(kept)} failed runs, {len(wanted)} logs, {len(gone)} of them gone")


def relative(path, workspace):
    """A path of a log from the repository's root: the steps of one workspace print it from there."""
    path = path.replace("\\", "/")
    path = re.sub(r"^(?:/.*?/_?work|[A-Z]:/a)/([^/]+)/\1/", "/", path)
    if path.startswith("/"):
        return path[1:]
    parts = [] if workspace == "." else workspace.split("/")
    for part in path.split("/"):
        if part == ".." and parts:
            parts.pop()
        elif part != ".":
            parts.append(part)
    return "/".join(parts)


def errors(text, workspace="."):
    """The errors that rustc prints, with their first place, and the commit that the job checked out."""
    found, pending, commit = [], None, None
    for line in text.split("\n"):
        stamp = STAMP.match(line)
        line = ANSI.sub("", line[stamp.end() :] if stamp else line).rstrip("\r")
        if commit is None and (m := CHECKOUT.search(line)):
            commit = m[1]
        if m := STEP.match(line):
            cd = CD.search(m[1])
            workspace, pending = cd[1] if cd else ".", None
        elif m := ERROR.match(line):
            pending = {"code": m[1], "message": m[2], "at": stamp and stamp[1]}
        elif pending and (m := PLACE.match(line)):
            found.append({**pending, "path": relative(m[1], workspace), "line": int(m[2]), "workspace": workspace})
            pending = None
        elif found and not found[-1]["code"] and (m := NOTE.match(line)):
            found[-1]["code"] = m[1]  # nagz-hir-spike prints the code of an error as a note
    return found, commit


def of_kind(kind, found):
    return [e for e in found if (e["code"] if kind == "compile" else not e["code"] and DOC.search(e["message"]))]


def seconds(a, b):
    a, b = (datetime.datetime.fromisoformat(t.replace("Z", "+00:00")) for t in (a, b))
    return max(0.0, (b - a).total_seconds())


def minutes(jobs):
    return sum(seconds(j["started_at"], j["completed_at"]) for j in jobs if j["conclusion"] != "skipped") / 60


def causes(runs, logs, kind):
    """The runs that failed for each cause. `logs` has the errors and the commit of each job."""
    out = collections.defaultdict(list)
    for run in runs:
        jobs = [(j, of_kind(kind, logs[j["id"]][0])) for j in run["jobs"] if j["id"] in logs]
        jobs = [(j, es) for j, es in jobs if es]
        if not jobs:
            continue
        lines = {}
        for e in sorted((e for _, es in jobs for e in es), key=lambda e: e["workspace"] != "."):
            lines.setdefault((e["path"], e["code"] or "", e["message"], e["line"]), e)  # the root's step first
        # A log doesn't show a step's `working-directory`: its `src/a.rs` is the `desktop/src/a.rs` of another job.
        lines = {k: e for k, e in lines.items() if not any(o[0].endswith("/" + k[0]) and o[1:] == k[1:] for o in lines)}
        commits = [logs[j["id"]][1] for j, _ in jobs]
        out[min(lines)].append(
            {
                "run": run["id"],
                "main": run["event"] == "push" and run["head_branch"] == "main",
                "pull": run["event"] == "pull_request",
                "commit": next((c for c in commits if c), None),
                "workspace": lines[min(lines)]["workspace"],
                "lines": {(p, n) for p, _, _, n in lines},
                "jobs": sorted({j["name"] for j, _ in jobs}),
                "failed": minutes([j for j, _ in jobs]),
                "whole": minutes(run["jobs"]),
                "red": min(seconds(run["created_at"], j["completed_at"]) for j, _ in jobs) / 60,
            }
        )
    return out


def median(values):
    values = sorted(values)
    half = len(values) // 2
    return values[half] if len(values) % 2 else (values[half - 1] + values[half]) / 2


def table(runs, logs):
    rows = ["| | causes | runs | of pull requests | failed jobs, min | their runs, min | until red, median min |", "|---|--:|--:|--:|--:|--:|--:|"]

    def row(name, groups):
        rs = [r for g in groups for r in g]
        cost = [round(sum(r[k] for r in rs)) for k in ("failed", "whole")]
        red = f"{median([r['red'] for r in rs]):.1f}" if rs else "-"
        rows.append(f"| {name} | {len(groups)} | {len(rs)} | {sum(r['pull'] for r in rs)} | {cost[0]:,} | {cost[1]:,} | {red} |")

    for kind, name in (("compile", "a compile error"), ("doc", "a doc link")):
        found = list(causes(runs, logs, kind).values())
        main = [g for g in found if any(r["main"] for r in g)]
        row(f"{name}, on `main` too", main)
        row(f"{name}, in pull requests only", [g for g in found if g not in main])
    return rows


def load(directory):
    saved = json.loads((directory / "runs.json").read_text())
    logs, missing = {}, list(saved["gone"])
    for job in set(saved["wanted"]) - set(missing):
        file = directory / "logs" / f"{job}.txt"
        if file.exists():
            logs[job] = errors(file.read_text(errors="replace"))
        else:
            missing.append(job)
    return saved["runs"], logs, missing


def compare(found, outputs):
    """For each cause: CI's lines, those that the tool has, and the tool's others (None: no output)."""
    out = []
    for cause, runs in found.items():
        run = runs[0]
        file = outputs / f"{run['run']}.txt"
        if not file.exists():
            out.append((cause, run, None, None))
            continue
        # The tool's paths are from the workspace, whose errors CI's step printed from there too.
        got = {(e["path"], e["line"]) for e in errors(file.read_text(), run["workspace"])[0]}
        out.append((cause, run, run["lines"] & got, got - run["lines"]))
    return out


def main():
    top = argparse.ArgumentParser(prog="ci_failures.py")
    sub = top.add_subparsers(dest="command", required=True)
    p = sub.add_parser("fetch")
    p.add_argument("repo")
    p.add_argument("dir", type=pathlib.Path)
    p.add_argument("--until", required=True)
    p.add_argument("--workflow", default="ci.yml")
    p.add_argument("--skip", default="")
    for name in ("table", "heads", "compare"):
        p = sub.add_parser(name)
        p.add_argument("dir", type=pathlib.Path)
        if name != "table":
            p.add_argument("kind", choices=KINDS)
        if name == "compare":
            p.add_argument("outputs", type=pathlib.Path)
    a = top.parse_args()
    if a.command == "fetch":
        return fetch(a.repo, a.dir, a.workflow, a.until, a.skip.split(","))
    runs, logs, missing = load(a.dir)
    bad = len(missing)
    if missing:
        print(f"ci_failures: {bad} logs are missing: {' '.join(map(str, sorted(missing)))}", file=sys.stderr)
    if a.command == "table":
        print("\n".join(table(runs, logs)))
        print(f"\nAll {len(runs)} failed runs: {minutes([j for r in runs for j in r['jobs']]):,.0f} min of jobs.")
        return bad > 0
    found = causes(runs, logs, a.kind)
    if a.command == "heads":
        for rs in found.values():
            print(rs[0]["run"], rs[0]["commit"] or "unknown", rs[0]["workspace"])
        return bad > 0
    print("| run | first error | runs | CI's lines | found | more |\n|---|---|--:|--:|--:|--:|")
    for (path, code, message, line), run, have, more in compare(found, a.outputs):
        bad += have is None
        counts = "no output | " if have is None else f"{len(have)} | {len(more)}"
        print(f"| {run['run']} | `{path}:{line}` {code or message} | {len(found[path, code, message, line])} | {len(run['lines'])} | {counts} |")
    return bad > 0


if __name__ == "__main__":
    sys.exit(main())
