"""Replays a repository's commits against the index of tinkworks/nagz#9: an index of the first commit, then for each next one
`check` (no engine), and `verify`, which brings the index up to date and compares it with a new one.

    facts_replay.py <nagz-hir-spike> <checkout to move> <index file> <first>..<last> [threads]

Prints a Markdown table: "reached" is what a commit's change can reach, "left unknown" what of it the text alone doesn't answer.
Exit code 1 if an updated index isn't what a new one is. The checkout is moved: give it a clone."""
import re, subprocess, sys

binary, repo, index, commits, *threads = sys.argv[1:]
threads = threads[0] if threads else "4"


def git(*args):
    return subprocess.run(["git", "-C", repo, *args], check=True, capture_output=True, text=True).stdout


def facts(what):
    run = subprocess.run([binary, repo, "--threads", threads, "--facts", index, what], capture_output=True, text=True)
    return run.returncode, run.stderr


def number(pattern, text, default="-"):
    found = re.search(pattern, text)
    return found.group(1) if found else default


first = commits.split("..")[0]
git("checkout", "-q", "--detach", first)
code, said = facts("build")
if code not in (0, 3) or "not saved" in said:
    sys.exit(f"no index of {first}: {said}")
print(f"index of {first[:7]}: {number(r'done in ([0-9.]+) s', said)} s, {number(r', ([0-9]+) KB', said)} KB", flush=True)
print("| commit | files | items edited | reached | left unknown | of | check | peak | update, engine loaded | bodies | differences |")
print("|---|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|", flush=True)
bad = 0
for commit in git("rev-list", "--reverse", "--first-parent", commits).split():
    files = len(git("diff", "--name-only", f"{commit}~", commit, "--", "*.rs").split())
    git("checkout", "-q", "--detach", commit)
    _, checked = facts("check")
    code, verified = facts("verify")
    differ = number(r"verified in [0-9.]+ s: (\d+) differences", verified)
    why = number(r"not used: (.*)\. No type lint", checked, "")
    row = [commit[:7], files, number(r"(\d+) of them edited", checked), number(r"(\d+) of \d+ items unknown", checked)]
    row += [number(r"by their text; (\d+) are left", checked)]
    row += [number(r"of (\d+) items unknown", checked), number(r"checked in ([0-9.]+) s", checked), number(r"checked .* peak RSS (.*)", checked)]
    row += [number(r"answered in ([0-9.]+) s", verified), number(r"with (\d+) bodies", verified), differ]
    print("| " + " | ".join(map(str, row)) + " |" + (f" {why[:160]}" if why else ""), flush=True)
    if code == 1 or differ == "-":
        bad += 1
        print("\n".join(l[:600] for l in verified.splitlines() if "verify:" in l or "error" in l)[:3000], flush=True)
sys.exit(1 if bad else 0)
