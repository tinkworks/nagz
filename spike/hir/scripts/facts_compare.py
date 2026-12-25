"""The lints of the spike's engine and index against clippy, by (file, line, lint).

    facts_compare.py <clippy's --message-format=json output> <what nagz-hir-spike printed>

Prints a Markdown table, then what is on one side only. Exit code 2 if a side has no findings: nothing was compared."""
import json, os, re, sys

LINTS = ["clippy::large_enum_variant", "clippy::clone_on_copy", "clippy::needless_borrow", "unused_must_use", "clippy::unwrap_used"]
clippy, ours = {l: set() for l in LINTS}, {l: set() for l in LINTS}
for line in open(sys.argv[1]):
    message = json.loads(line) if line.startswith("{") else {}
    message = message.get("message") or {}
    lint = (message.get("code") or {}).get("code") if isinstance(message, dict) else None
    if lint in clippy:
        for span in message["spans"]:
            if span["is_primary"]:
                # The macro call, for what a macro of the workspace writes.
                while lint == "unused_must_use" and span.get("expansion"):
                    span = span["expansion"]["span"]
                clippy[lint].add((os.path.normpath(span["file_name"]), span["line_start"]))
text = open(sys.argv[2]).read()
for path, line, lint in re.findall(r"  --> (.*?):(\d+):\d+\n   = note: `(.*?)`", text):
    ours[lint].add((path, int(line)))
if not any(clippy.values()) or not any(ours.values()):
    sys.exit(2)
print("| lint | both | index only | clippy only |\n|---|--:|--:|--:|")
for lint in LINTS:
    a, b = clippy[lint], ours[lint]
    print(f"| `{lint}` | {len(a & b):,} | {len(b - a):,} | {len(a - b):,} |")
for lint in LINTS:
    for side, only in (("index only", ours[lint] - clippy[lint]), ("clippy only", clippy[lint] - ours[lint])):
        for path, line in sorted(only)[:40]:
            print(f"{side}: {path}:{line} {lint}")
