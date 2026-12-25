"""Seeds a simee checkout for the lints of tinkworks/nagz#9 that ask about items, after `seed.py`: every one-line `let x = self.a.b;`
clones what it copies (`clippy::clone_on_copy`), `clippy.toml` puts `enum-variant-size-threshold` at 16 bytes, so that
`clippy::large_enum_variant` has enums to report, and every `f(&x` borrows twice (`clippy::needless_borrow`) where `f` is the only
function of its name and takes a `&T` without parameters first."""
import collections, pathlib, re, sys

root = pathlib.Path(sys.argv[1])
LET = re.compile(r"^(\s*let (?:mut )?\w+ = self(?:\.[a-z_]\w*)+);", re.M)
FN = re.compile(r"\bfn (\w+)")
TAKES = re.compile(r"^(?:pub(?:\([^)]*\))? )?(?:async )?fn (\w+)\(\s*\w+: &(?:str|[A-Z]\w*)\s*[,)]", re.M)
seeded = borrowed = 0
sources = [f for f in root.rglob("*.rs") if "target" not in f.relative_to(root).parts[:1]]
texts = [f.read_text() for f in sources]
count = collections.Counter(name for text in texts for name in FN.findall(text))
takes = {name for text in texts for name in TAKES.findall(text) if count[name] == 1}
CALL = re.compile(r"(?<![\w.:])(" + "|".join(sorted(takes)) + r")\(&(?=[a-z_]\w*[,)])(?!mut\b)") if takes else None
for f, text in zip(sources, texts):
    new, n = LET.subn(r"\1.clone();", text)
    new, m = CALL.subn(r"\1(&&", new) if CALL else (new, 0)
    if n or m:
        seeded, borrowed = seeded + n, borrowed + m
        f.write_text(new)
conf = root / "clippy.toml"
text = conf.read_text() if conf.exists() else ""
if "enum-variant-size-threshold" not in text:
    conf.write_text("enum-variant-size-threshold = 16\n" + text)
print({"clone": seeded, "borrow": borrowed})
