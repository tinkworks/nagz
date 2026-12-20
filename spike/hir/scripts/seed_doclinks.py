"""Seeds a simee checkout for the doc-link experiment (tinkworks/nagz#12): rustdoc::broken_intra_doc_links and
rustdoc::private_intra_doc_links.

- broken: every 4th intra-doc link written in backticks (`[`Name`]`, `[`a::b`]`) gets `NagzSeed` appended to its last
  path segment, so it names nothing.
- private: above every 4th `pub fn`/`pub struct`/`pub enum`/`pub trait` at the top level of a file that also has a
  private top-level `fn`, a doc line links that private function.

Run on a copy: `python3 -I seed_doclinks.py <simee copy>`. Prints how many of each it wrote."""
import pathlib
import re
import sys

root = pathlib.Path(sys.argv[1])
LINK = re.compile(r"\[`((?:crate|self|super|Self)?(?:::)?[A-Za-z_][A-Za-z0-9_]*(?:::[A-Za-z_][A-Za-z0-9_]*)*)`\](?![(\[])")
PRIVATE_FN = re.compile(r"^fn ([a-z_][a-z0-9_]*)\s*[<(]", re.M)
PUB_ITEM = re.compile(r"^pub (fn|struct|enum|trait) ")
counts = {"broken": 0, "private": 0}
seen = 0

for f in sorted(root.rglob("*.rs")):
    rel = f.relative_to(root).parts
    if rel[:1] == ("target",) or "tests" in rel or "benches" in rel or "examples" in rel:
        continue
    text = f.read_text()
    lines = text.split("\n")
    out = []
    privates = PRIVATE_FN.findall(text)
    pub_seen = 0
    in_test = False
    for line in lines:
        stripped = line.lstrip()
        if stripped.startswith("#[cfg(test)]"):
            in_test = True
        if stripped.startswith("///") or stripped.startswith("//!"):

            def bump(m):
                global seen
                seen += 1
                if seen % 4:
                    return m.group(0)
                counts["broken"] += 1
                return f"[`{m.group(1)}NagzSeed`]"

            line = LINK.sub(bump, line)
        if privates and not in_test and PUB_ITEM.match(line):
            pub_seen += 1
            if pub_seen % 4 == 1:
                out.append(f"/// Seeded by nagz: see [`{privates[0]}`].")
                counts["private"] += 1
        out.append(line)
    new = "\n".join(out)
    if new != text:
        f.write_text(new)
print(counts)
