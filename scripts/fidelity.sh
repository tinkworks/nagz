#!/usr/bin/env bash
# Run real clippy on the fixtures in fixtures/*.rs.txt (not levels.rs.txt, and not those below fixtures/) and compare where
# it fires with the marks in the files (the lines the unit test expects of nagz). Each fixture is a module of one crate,
# Needs cargo, clippy and python3.
#   scripts/fidelity.sh
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/src"
printf '[package]\nname = "fixture"\nversion = "0.0.0"\nedition = "2024"\n[workspace]\n' > "$work/Cargo.toml"
: > "$work/src/lib.rs"
for f in "$here"/fixtures/*.rs.txt; do
    name=$(basename "$f" .rs.txt)
    [ "$name" = levels ] && continue
    # One with options of its own (`<name>.clippy.toml`) needs a crate of its own: scoreboard.py fixtures runs it.
    [ -f "$here/fixtures/$name.clippy.toml" ] && continue
    cp "$f" "$work/src/$name.rs"
    # `single_component_path_imports` is looked for in a module that isn't `pub`.
    if [ "$name" = violations ]; then
        printf 'mod %s;\npub use %s::*;\n' "$name" "$name" >> "$work/src/lib.rs"
    else
        printf 'pub mod %s;\n' "$name" >> "$work/src/lib.rs"
    fi
done
# The pinned toolchain's clippy, as the scoreboard uses: lints change between releases.
cp "$here/rust-toolchain.toml" "$work/"
(cd "$work" && cargo clippy --message-format=json --quiet > "$work/out.json" 2> "$work/err.txt") || { cat "$work/err.txt" >&2; exit 1; }
python3 -I - "$work/out.json" "$work/src" <<'PY'
import json, os, sys
marks = set()
for name in sorted(os.listdir(sys.argv[2])):
    if name == "lib.rs":
        continue
    for i, l in enumerate(open(os.path.join(sys.argv[2], name)), 1):
        if "//~" in l:
            mark = l.split("//~", 1)[1]
            up = len(mark) - len(mark.lstrip("^"))
            marks.add((name, i - up, mark[up:].strip()))
# What a mark names is what is compared: clippy's other lints in a fixture are not this script's business.
wanted = {m[2] for m in marks}
found = set()
for line in open(sys.argv[1]):
    m = json.loads(line)
    if m.get("reason") != "compiler-message":
        continue
    c = m["message"].get("code")
    if not c or not (c["code"].startswith("clippy::") or c["code"] == "unsafe_code"):
        continue
    spans = [s for s in m["message"]["spans"] if s["is_primary"]]
    if c["code"] in wanted:
        found.add((os.path.basename(spans[0]["file_name"]), spans[0]["line_start"], c["code"]))
for f in sorted(marks - found): print("marked, clippy silent:", f)
for f in sorted(found - marks): print("clippy fires, unmarked:", f)
print("agree" if found == marks else "DISAGREE", len(found), "findings by clippy,", len(marks), "marks")
sys.exit(0 if found == marks else 1)
PY
