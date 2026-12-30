#!/usr/bin/env python3
"""scoreboard/engines.toml against clippy's source: python3 -I scripts/engines.py <rust-clippy checkout at the tag it names>

A search for where clippy asks rustc for a constant, for MIR or for a layout. Every file that asks needs a lint in the table, and every
lint there needs its files to ask for what it says. What the engine of a lint is, a person decides: this only says where to look, after a
new toolchain. Exits with 1 on a difference, with 2 when it can't compare."""
import pathlib, re, subprocess, sys, tomllib

TABLE = pathlib.Path(__file__).resolve().parent.parent / "scoreboard/engines.toml"
# Clippy's own helpers are here by name, since the question is in clippy_utils then.
ASKS = {
    "const": r"ConstEvalCtxt|\bconst_eval_\w+|try_to_target_usize|is_zero_integer_const|\binteger_const\(|\beval_int\(|switch_to_(?:eager|lazy)_eval"
             r"|get_vec_init_kind|get_discriminant_value|read_explicit_enum_value|\bInteriorMut::|is_const_evaluatable|is_const_param_evaluatable",
    "mir": r"rustc_middle::mir|clippy_utils::mir|optimized_mir|mir_for_ctfe|mir_coroutine_witnesses|is_min_const_fn|ExprUseVisitor"
           r"|is_default_equivalent|instance_mir",
    "layout": r"layout_of|\.layout\b|approx_ty_size|AdtVariantInfo|is_uninit_value_valid_for_ty",
}
# What asks rustc itself, wherever it is, and the functions of clippy_utils that do. One that isn't here is a difference: read who calls
# it, and add the name that the lints use to ASKS, unless it is one of `QUIET`, which the head of the table explains.
QUERY = re.compile(r"\b(?:\w+_mir|mir_\w+_witnesses|mir_for_ctfe|const_eval_(?:poly|resolve)|layout_of|try_to_target_usize)\(|ConstEvalCtxt::")
FUNCTION = re.compile(r"^( *)(?:pub(?:\([^)]*\))? )?(?:const )?(?:unsafe )?fn (\w+)", re.M)
HELPERS = {
    "approx_ty_size", "enclosing_mir", "eval_int", "eval_is_empty", "expr", "expr_eagerness", "expr_local", "fetch_path", "get_vec_init_kind",
    "integer_const", "interior_mut_ty_chain_inner", "is_default_equivalent_call", "is_uninit_value_valid_for_ty",
    "is_uninit_value_valid_for_ty_fallback", "mir_to_const", "read_explicit_enum_value",
}
QUIET = {"eq_expr", "hash_expr"}
DECLARED = re.compile(r"declare_clippy_lint!\s*\{(.*?)\n\}", re.S)
HEAD = re.compile(r"^\s*pub\s+([A-Z0-9_]+)\s*,\s*([a-z_]+)\s*,", re.M)


def read(source):
    """What each file of clippy_lints/src asks for, and the group of each lint."""
    asks, groups = {}, {}
    for path in sorted(source.rglob("*.rs")):
        text = path.read_text(encoding="utf-8")
        found = {kind for kind, pattern in ASKS.items() if re.search(pattern, text)}
        if found:
            asks[path.relative_to(source).as_posix()] = found
        for declared in DECLARED.finditer(text):
            if head := HEAD.search(declared[1]):
                groups[head[1].lower()] = head[2]
    return asks, groups


def unknown_helpers(utils):
    """The functions of clippy_utils that ask rustc and that nobody has read, a line for each."""
    for path in sorted(utils.rglob("*.rs")):
        text = path.read_text(encoding="utf-8")
        for function in FUNCTION.finditer(text):
            end = re.compile(rf"^{function[1]}\}}", re.M).search(text, function.end())
            asked = QUERY.search(text, function.start(), end.start() if end else len(text))
            if asked and function[2] not in HELPERS | QUIET:
                yield f"{path.relative_to(utils).as_posix()}: `{function[2]}` asks rustc ({asked[0]}), and scripts/engines.py doesn't know it"


def differences(lints, asks, groups):
    """What is wrong with the table, a line for each."""
    claimed = {}
    for name, lint in lints.items():
        if name not in groups:
            yield f"{name}: clippy has no such lint"
        elif groups[name] != lint["group"]:
            yield f"{name}: the group is {groups[name]}, not {lint['group']}"
        there = set().union(*(asks.get(file, set()) for file in lint["files"]))
        for kind in sorted(set(lint["asks"]) - there):
            yield f"{name}: nothing in {', '.join(lint['files'])} asks for {kind}"
        for file in lint["files"]:
            claimed.setdefault(file, set()).update(lint["asks"])
    for file, found in asks.items():
        for kind in sorted(found - claimed.get(file, set())):
            yield f"{file}: asks for {kind}, and no lint of the table says so"


def main(args):
    if len(args) != 1:
        print(__doc__, file=sys.stderr)
        return 2
    root = pathlib.Path(args[0])
    table = tomllib.loads(TABLE.read_text(encoding="utf-8"))
    head = subprocess.run(["git", "-C", root, "describe", "--tags", "--exact-match", "HEAD"], capture_output=True, text=True)
    if head.returncode or head.stdout.strip() != table["clippy"]:
        print(f"{root}: not a checkout of {table['clippy']}: {(head.stdout or head.stderr).strip()}", file=sys.stderr)
        return 2
    asks, groups = read(root / "clippy_lints/src")
    if not asks or not groups:
        print(f"{root}: no lint in clippy_lints/src", file=sys.stderr)
        return 2
    wrong = [*unknown_helpers(root / "clippy_utils/src"), *differences(table["lints"], asks, groups)]
    print("\n".join(wrong) or f"{len(table['lints'])} lints in {len(asks)} files: as in {table['clippy']}")
    return 1 if wrong else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
