#!/usr/bin/env python3
"""Writes src/syntax/std-reexports.txt: which items that `std` or `alloc` names are another crate's, by the answers of the pinned toolchain's clippy.
For `alloc_instead_of_core`, `std_instead_of_alloc` and `std_instead_of_core` (src/syntax/std_crates.rs).

    scripts/std_reexports.py [OUT]

A line is a module, a crate and the items there that clippy would take from that crate, each with the minor version of the Rust that `msrv` has to allow.
With `-` for the crate it is the items that clippy passes over, as they are unstable where they are from: in a `use` of several, they aren't in the way
of one finding for all of it.

Every public path in std's docs is asked with clippy itself, so run it with the pinned toolchain (rust-toolchain.toml), after
`rustup component add rust-docs`. What is another platform's isn't in it, and `std::arch` is by src/syntax/std_crates.rs."""
import concurrent.futures, json, os, pathlib, re, subprocess, sys, tempfile

OUT = pathlib.Path(__file__).resolve().parent.parent / "src/syntax/std-reexports.txt"
LINTS = {"alloc_instead_of_core": "core", "std_instead_of_alloc": "alloc", "std_instead_of_core": "core"}
# An item of `core` in each crate, which is beside the one that is asked about.
BESIDE = {"std": "mem::drop", "alloc": "slice::from_ref"}
# What `std::intrinsics` has by accident is refused by `unstable_imports` alone, and clippy has its finding there.
HEAD = "#![allow(unused, deprecated, unstable_imports)]\n#![warn(" + ", ".join(f"clippy::{lint}" for lint in LINTS) + ")]\nextern crate alloc;\n"


def output(*command):
    return subprocess.run(command, capture_output=True, text=True, check=True).stdout.strip()


def documented(docs):
    """The path of each item in the docs of `std` and `alloc`."""
    # The docs of a module have no variants that it exports.
    paths = {f"std::prelude::v1::{name}" for name in ("Err", "None", "Ok", "Some")}
    for index in [p for krate in BESIDE for p in (docs / krate).rglob("index.html")]:
        module = "::".join(index.parent.relative_to(docs).parts)
        for item in re.findall(r"<dt[^>]*>(.*?)</dt>", index.read_text(), re.S):
            link = re.search(r'<a class="(\w+)" href="[^"]+" title="\w+ ([^"]+)"', item)
            if link and link[1] not in ("primitive", "keyword"):
                paths.add(f"{module}::{link[2].split('::')[-1].rstrip('!')}")
    return sorted(paths)


def ask(sysroot, lines, msrv=None):
    """What rustc refuses of `lines`, each a `use`, and the lint and the column that clippy has for each of the others."""
    with tempfile.TemporaryDirectory() as directory:
        at = pathlib.Path(directory)
        (at / "clippy.toml").write_text("" if msrv is None else f'msrv = "1.{msrv}"\n')
        (at / "a.rs").write_text(HEAD + "".join(f"{line}\n" for line in lines))
        command = [sysroot / "bin/clippy-driver", "--edition", "2021", "--crate-type", "lib", "--emit=metadata", "--error-format=json"]
        env = {**os.environ, "CLIPPY_CONF_DIR": directory, "SYSROOT": str(sysroot), "LD_LIBRARY_PATH": str(sysroot / "lib")}
        run = subprocess.run([*command, "-o", at / "o.rmeta", at / "a.rs"], capture_output=True, text=True, env=env)
    refused, found = set(), {}
    for message in map(json.loads, run.stderr.splitlines()):
        for span in message["spans"]:
            line = span["line_start"] - 1 - HEAD.count("\n")
            code = (message["code"] or {}).get("code", "").removeprefix("clippy::")
            if span["is_primary"] and message["level"] == "error":
                if line < 0:
                    raise SystemExit(message["rendered"])
                refused.add(lines[line])
            elif span["is_primary"] and code in LINTS:
                found.setdefault(lines[line], []).append((code, span["column_start"]))
    if run.returncode and not refused:
        raise SystemExit(run.stderr)
    return refused, found


def main():
    release = int(output("rustc", "--version").split()[1].split(".")[1])
    sysroot = pathlib.Path(output("rustc", "--print", "sysroot"))
    uses = {f"use {path} as _A{i};": path for i, path in enumerate(documented(sysroot / "share/doc/rust/html"))}
    # Nearly all that rustc refuses is unstable, and some of it only shows when the rest is gone.
    while refused := ask(sysroot, list(uses))[0]:
        uses = {use: path for use, path in uses.items() if use not in refused}
    now = ask(sysroot, list(uses))[1]
    with concurrent.futures.ThreadPoolExecutor() as pool:
        by_msrv = list(pool.map(lambda minor: ask(sysroot, list(now), minor)[1], range(release)))
    modules = {}
    for use, [(lint, _)] in now.items():
        since = next((minor for minor in range(release) if use in by_msrv[minor]), release)
        if any(by_msrv[minor].get(use) != now[use] for minor in range(since, release)):
            raise SystemExit(f"`{use}` has a finding in some versions after 1.{since} and in others none")
        module, name = uses[use].rsplit("::", 1)
        modules.setdefault((module, LINTS[lint]), []).append(f"{name}:{since}")
    # Beside an item of `core`, one that is in the way leaves the finding on that item, and one that isn't leaves it on the crate's name.
    pairs = {}
    for use, path in uses.items():
        krate, rest = path.split("::", 1)
        if use not in now:
            pairs[f"use {krate}::{{{BESIDE[krate]} as _B{len(pairs)}, {rest} as _C{len(pairs)}}};"] = path
    beside = ask(sysroot, list(pairs))[1]
    for use, path in pairs.items():
        [(_, column)] = beside[use]
        if column == len("use ") + 1:
            module, name = path.rsplit("::", 1)
            modules.setdefault((module, "-"), []).append(name)
    out = pathlib.Path(sys.argv[1]) if len(sys.argv) > 1 else OUT
    out.write_text("".join(f"{module} {krate} {' '.join(sorted(names))}\n" for (module, krate), names in sorted(modules.items())))


if __name__ == "__main__":
    main()
