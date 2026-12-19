"""Seeds a simee checkout for the tier 3 spike: every `allow`/`expect` of clippy::unwrap_used comes out, every one-line
`let _ = <call>;` drops its `let _ =`, and unused_must_use goes from deny to warn so the result still compiles."""
import pathlib, re, sys

root = pathlib.Path(sys.argv[1])
LET = re.compile(r"^(\s*)let _ = (.+(\)|\.await));(\s*(//.*)?)$")
ATTR = re.compile(r"(#!?\[(?:cfg_attr\(test,\s*)?(?:allow|expect)\()([^\]]*)\)(\)?)\]")
counts = {"allow": 0, "let": 0}

def balanced(s):
    d = 0
    for ch in s:
        d += ch in "([{"
        d -= ch in ")]}"
        if d < 0:
            return False
    return d == 0

def strip(m):
    inner = m.group(2)
    if "clippy::unwrap_used" not in inner:
        return m.group(0)
    parts = [p.strip() for p in inner.split(",")]
    keep = [p for p in parts if p and p != "clippy::unwrap_used" and not p.startswith("reason")]
    reason = [p for p in parts if p.startswith("reason")]
    counts["allow"] += 1
    if not keep:
        return ""
    return m.group(1) + ", ".join(keep + reason) + ")" + m.group(3) + "]"

for f in root.rglob("*.rs"):
    if "target" in f.relative_to(root).parts[:1]:
        continue
    text = f.read_text()
    out = []
    for line in text.split("\n"):
        line2 = ATTR.sub(strip, line)
        m = LET.match(line2)
        if m and balanced(m.group(2)) and '"' not in m.group(2):
            line2 = f"{m.group(1)}{m.group(2)};{m.group(4)}"
            counts["let"] += 1
        out.append(line2)
    new = "\n".join(out)
    if new != text:
        f.write_text(new)

for toml in root.rglob("Cargo.toml"):
    if "target" in toml.relative_to(root).parts[:1]:
        continue
    t = toml.read_text()
    n = t.replace('unused_must_use = "deny"', 'unused_must_use = "warn"')
    if n != t:
        toml.write_text(n)
print(counts)
