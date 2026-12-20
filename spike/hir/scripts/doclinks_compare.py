"""Compares the spike's doc-link findings with rustdoc's, as (file, line, lint).

    python3 -I doclinks_compare.py <cargo doc --message-format=json output> <spike stdout> [--show N]

Prints, per lint, how many both report, the spike only (false positives) and rustdoc only (false negatives), and
the first N of each disagreement."""
import collections
import json
import re
import sys

LINTS = ("rustdoc::broken_intra_doc_links", "rustdoc::private_intra_doc_links")


def rustdoc(path):
    out = set()
    for line in open(path):
        try:
            m = json.loads(line)
        except ValueError:
            continue
        if m.get("reason") != "compiler-message":
            continue
        msg = m["message"]
        code = (msg.get("code") or {}).get("code")
        if code not in LINTS:
            continue
        for s in msg.get("spans", []):
            if s.get("is_primary"):
                out.add((s["file_name"], s["line_start"], code))
                break
    return out


def spike(path):
    out = set()
    loc = None
    for line in open(path):
        m = re.match(r"\s*--> (.+):(\d+):(\d+)$", line)
        if m:
            loc = (m.group(1), int(m.group(2)))
            continue
        m = re.match(r"\s*= note: `(.+)`$", line)
        if m and loc and m.group(1) in LINTS:
            out.add((loc[0], loc[1], m.group(1)))
            loc = None
    return out


r = rustdoc(sys.argv[1])
s = spike(sys.argv[2])
show = int(sys.argv[sys.argv.index("--show") + 1]) if "--show" in sys.argv else 0
print("| lint | both | spike only (false positives) | rustdoc only (false negatives) |")
print("|---|--:|--:|--:|")
for lint in LINTS:
    rl = {x for x in r if x[2] == lint}
    sl = {x for x in s if x[2] == lint}
    print(f"| `{lint}` | {len(rl & sl):,} | {len(sl - rl):,} | {len(rl - sl):,} |")
for lint in LINTS:
    for name, diff in (("spike only", s - r), ("rustdoc only", r - s)):
        items = sorted(x for x in diff if x[2] == lint)
        if show and items:
            print(f"\n{lint}, {name}:")
            for x in items[:show]:
                print(f"  {x[0]}:{x[1]}")
            by = collections.Counter(x[0].split("/src/")[0] for x in items)
            print("  by crate:", dict(by.most_common(8)))
