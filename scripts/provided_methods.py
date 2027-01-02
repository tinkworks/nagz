#!/usr/bin/env python3
"""Writes src/syntax/provided-by-std.txt: the methods that std's public traits have a body for and that are stable, each with the minor version of the Rust
that made it so, from the library's source. For `missing_trait_methods` (src/syntax/provided_methods.rs).

    scripts/provided_methods.py [OUT]

Run it with the pinned toolchain (rust-toolchain.toml), after `rustup component add rust-src`."""
import pathlib, re, subprocess, sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
TRAITS = ROOT / "src/syntax/params-of-std.txt"
OUT = ROOT / "src/syntax/provided-by-std.txt"
# Those with such a method that have none with a parameter beside `self`, which params-of-std.txt leaves out.
WITHOUT_PARAMETERS = ["cmp::Eq", "iter::ExactSizeIterator", "task::Wake"]


def output(*command):
    return subprocess.run(command, capture_output=True, text=True, check=True).stdout.strip()


def without_comments(text):
    """`text` with a space for each character of a comment and of what is in a string but for those of attributes, so that a brace is one of the code."""
    blank = lambda m: re.sub(r"[^\n]", " ", m[0])
    return re.sub(r"//[^\n]*|/\*.*?\*/", blank, text, flags=re.S)


def closing(text, at):
    """Where the brace that opens at `at` closes."""
    depth = 0
    for i in range(at, len(text)):
        depth += {"{": 1, "}": -1}.get(text[i], 0)
        if depth == 0:
            return i
    raise ValueError("a brace that nothing closes")


def items(body):
    """Each function of a trait's `body`: its attributes, its name, and whether it has a body."""
    at = 0
    head = re.compile(r"\bfn\s+(\w+)")
    while found := head.search(body, at):
        attributes = body[at:found.start()]
        # What ends it: a `;` or a body, past the brackets of its parameters and arrays.
        depth, i = 0, found.end()
        while depth or body[i] not in ";{":
            depth += {"(": 1, "[": 1, ")": -1, "]": -1}.get(body[i], 0)
            i += 1
        has_body = body[i] == "{"
        at = closing(body, i) + 1 if has_body else i + 1
        yield attributes, found[1], has_body


def main():
    release = int(output("rustc", "--version").split()[1].split(".")[1])
    library = pathlib.Path(output("rustc", "--print", "sysroot")) / "lib/rustlib/src/rust/library"
    names = sorted([line.split(" ")[0] for line in TRAITS.read_text().splitlines()] + WITHOUT_PARAMETERS)
    wanted = {}
    for name in names:
        wanted.setdefault(name.rsplit("::", 1)[1], []).append(name)
    lines = {}
    for path in sorted(p for krate in ("core", "alloc", "std") for p in (library / krate / "src").rglob("*.rs")):
        parts = path.relative_to(library).with_suffix("").parts
        if "tests" in parts or "sys" in parts:
            continue
        text = without_comments(path.read_text())
        for found in re.finditer(r"^pub (?:(?:unsafe|auto|const) )*trait (\w+)", text, re.M):
            of = [n for n in wanted.get(found[1], []) if set(n.split("::")[:-1]) <= set(parts)]
            if not of:
                continue
            opens = text.index("{", found.end())
            methods = []
            for attributes, name, has_body in items(text[opens + 1 : closing(text, opens)]):
                since = re.search(r'#\[stable\([^)]*since\s*=\s*"([^"]+)"', attributes)
                if has_body and since:
                    minor = release if since[1] == "CURRENT_RUSTC_VERSION" else int(since[1].split(".")[1])
                    methods.append(f"{name}:{minor}")
            for name in of:
                if name in lines and lines[name] != methods:
                    raise SystemExit(f"two traits are {name}")
                lines[name] = methods
    missing = sorted(set(names) - set(lines))
    print("not found:", ", ".join(missing) or "none", file=sys.stderr)
    out = pathlib.Path(sys.argv[1]) if len(sys.argv) > 1 else OUT
    out.write_text("".join(f"{name} {' '.join(lines[name])}\n" for name in names if lines.get(name)))


if __name__ == "__main__":
    main()
