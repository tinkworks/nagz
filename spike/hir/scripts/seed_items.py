"""Seeds a simee checkout for the lints of tinkworks/nagz#9 that ask about items, after `seed.py`: every one-line `let x = self.a.b;`
clones what it copies (`clippy::clone_on_copy`), and `clippy.toml` puts `enum-variant-size-threshold` at 16 bytes, so that
`clippy::large_enum_variant` has enums to report."""
import pathlib, re, sys

root = pathlib.Path(sys.argv[1])
LET = re.compile(r"^(\s*let (?:mut )?\w+ = self(?:\.[a-z_]\w*)+);", re.M)
seeded = 0
for f in root.rglob("*.rs"):
    if "target" in f.relative_to(root).parts[:1]:
        continue
    text = f.read_text()
    new, n = LET.subn(r"\1.clone();", text)
    if n:
        seeded += n
        f.write_text(new)
conf = root / "clippy.toml"
text = conf.read_text() if conf.exists() else ""
if "enum-variant-size-threshold" not in text:
    conf.write_text("enum-variant-size-threshold = 16\n" + text)
print({"clone": seeded})
