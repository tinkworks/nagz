#!/usr/bin/env python3
"""nagz against real clippy on code that a macro of the same crate writes (docs: README, "What a file's macros write").

    scripts/in_macros.py [LINT..] [--jobs N]
    scripts/in_macros.py [LINT..] --parts SEED [--jobs N]

NAGZ=path uses that nagz binary and builds nothing.

It puts all the code of a fixture (fixtures/**/*.rs.txt) into a macro of the file, in three ways:
- body: the definition has it, `macro_rules! wrapped { () => { .. } } wrapped! {}`;
- tts: the call gives it as `$($t:tt)*`;
- items: the call gives it as `$($i:item)*`.
It does so three times: with the macro in the file of the call, with it in another one (`shared.rs`, by a `#[macro_use] mod shared;`), whose ways
are `body, shared` and so on, and with it in a library (`lib/`, a package that the crate depends on by a path), called by its path.
With `--parts` a definition and a call write a fixture's items together instead: parts of it, picked at random by SEED, are what the call gives (`parts`: one macro has
the rest, and takes them as `$e:expr`, `$t:ty`, `$x:tt` and so on; `parts, library`: the same with the macro in a library; `alone`: each part is a call of its own, which is
given it or has it in its definition, and the rest of the file is as it was, so its names and locals are outside of the calls). Parts that rustc refuses are left out, round by round.
Of a fixture that has a `$`, a `macro_rules!`, a module in another file or a `//!` further down, the items with those are left out, with those that call such a
macro and those that don't compile without them. A fixture that doesn't compile even so is left out. A `clippy::msrv` is taken out of it, as nagz expands nothing in a file with one. Each is a crate of its own for the pinned clippy, with and without `--test`, and for nagz, every ported lint at warn.

It prints, for each lint (or each LINT, by its name with or without `clippy::`) and each way, the findings both give, those only nagz
gives and those only clippy gives, by line and column. It exits 1 when nagz gives one that clippy doesn't, and names those. What a lint
has here says what it is in `Lint::within`: with clippy's findings in `body` it is `Written`, with those in `tts` alone `Given`.
"""
import argparse, collections, concurrent.futures, importlib.util, json, os, pathlib, random, re, subprocess, sys, tempfile

HERE = pathlib.Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("scoreboard", HERE / "scoreboard.py")
sb = importlib.util.module_from_spec(spec)
spec.loader.exec_module(sb)

WAYS = {
    "body": ("macro_rules! wrapped { () => { ", " } } ", "wrapped! {}\n"),
    "tts": ("macro_rules! wrapped { ($($t:tt)*) => { $($t)* } } ", "wrapped! { ", " }\n"),
    "items": ("macro_rules! wrapped { ($($i:item)*) => { $($i)* } } ", "wrapped! { ", " }\n"),
}
SHARED = ", shared"
LIBRARY = ", library"


def source(fixture):
    """The text of `fixture` without its `clippy::msrv`s, each line where it was: nagz expands nothing in a file that has the word. Nor has it its items with a
    macro of its own, or that call one (`without_macros`)."""
    text = re.sub(r"^([ \t]*)#\[clippy::msrv *= *\"[^\"\n]*\"\]", r"\1", fixture.read_text(), flags=re.M).replace("msrv", "m_rv")
    text = re.sub(r"^#!\[[^\]]*\]", lambda m: m[0].replace("\n", " ") + "\n" * m[0].count("\n"), text, flags=re.M)
    return without_macros(text)


def chunks(text, most=1500):
    """`text` in parts of whole items, each of `most` tokens or fewer where its items are."""
    out, count, start = [], 0, 0
    for first, end in items(text) or []:
        size = sum(1 for m in TOKEN.finditer(text, first, end) if not m["space"])
        if count and count + size > most:
            out.append(text[start:first])
            start, count = first, 0
        count += size
    return [*out, text[start:]]


def wrapped(text, way):
    """The files of a crate with all of `text` after its first comments and attributes in a macro, each line where it was; None when it can't be."""
    if "$" in text or "macro_rules" in text or text.startswith("// bin") or re.search(r"^\s*(pub )?mod \w+;", text, re.M):
        return None
    lines = text.split("\n")
    head = 0
    while head < len(lines) and re.match(r"\s*$|//(?!/)|#!", lines[head]):
        head += 1
    rest = "\n".join(lines[head:])
    if re.search(r"^\s*#!\[|^//!", rest, re.M):
        return None
    top = "".join(line + "\n" for line in lines[:head])
    first, second, third = WAYS[way.removesuffix(SHARED).removesuffix(LIBRARY)]
    of_body = way.startswith("body")
    if not of_body:
        # nagz leaves a call alone that is given more than some thousand tokens, so a long text is in several.
        between = f"{third.rstrip()} {'outside::' if way.endswith(LIBRARY) else ''}wrapped! {{ "
        rest = between.join(chunks(rest))
    if way.endswith(LIBRARY):
        definition, call = (first + rest + second, third) if of_body else (first, second + rest + third)
        return {"src/lib.rs": top + "outside::" + call, "lib/src/lib.rs": "#[macro_export] " + definition + "\n"}
    if not way.endswith(SHARED):
        return {"src/lib.rs": top + (first + rest + second if of_body else first + second + rest) + third}
    shared = "#[macro_use] mod shared; "
    if of_body:
        # The comments stay, so that each line is where it was.
        above = "".join(("" if line.startswith("#!") else line) + "\n" for line in lines[:head])
        return {"src/lib.rs": top + shared + third, "src/shared.rs": above + first + rest + second + "\n"}
    return {"src/lib.rs": top + shared + second + rest + third, "src/shared.rs": first + "\n"}


TOKEN = re.compile(
    r"""(?P<space>\s+|//[^\n]*|/\*.*?\*/)|(?P<literal>b?r(?P<h>\#*)".*?"(?P=h)|[bc]?"(?:\\.|[^"\\])*"|b?'(?:\\[^\n]+?|[^'\\\n])'
    |\d(?:[\w]|\.(?=\d))*)|(?P<lifetime>'\w+)|(?P<word>(?:r\#)?\w+)|(?P<sign>::|->|=>|==|!=|<=|>=|&&|\|\||[-+*/%^&|]=|<<=?|>>=?|\.\.[=.]?|.)""",
    re.S | re.X,
)
# What a crate starts with, which stays outside of a macro: comments and its own attributes.
HEAD = r"(?:[ \t]*(?://(?!/)[^\n]*|#!\[[^\n]*)?\n)*"
CLOSES = {"(": ")", "[": "]", "{": "}"}
# No `$a:ident`, though `$a:tt` may be one: a path or a keyword of its own.
NO_NAMES = {"as", "break", "const", "continue", "else", "enum", "extern", "false", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub",
            "ref", "return", "static", "struct", "trait", "true", "type", "unsafe", "use", "where", "while", "async", "await", "crate", "self", "super", "Self", "dyn", "_"}


def items(text):
    """The items at the top of `text`, as (start, end), each with its attributes and the comments before it; None when its brackets don't match."""
    out, depth, first, head = [], [], re.match(HEAD, text).end(), []
    for m in TOKEN.finditer(text, first):
        if m["space"]:
            continue
        word = m[0] if m["sign"] or m["word"] else ""
        if m["sign"] and word in CLOSES:
            depth.append(CLOSES[word])
        elif m["sign"] and word in CLOSES.values():
            if not depth or depth.pop() != word:
                return None
        elif not depth:
            head.append(word)
        if depth or word not in (";", "}"):
            continue
        # A value or a `use` goes on after its braces.
        words = [w for w in head if re.match(r"\w", w) and w not in ("pub", "unsafe", "r#")]
        if word == ";" or not words or words[0] not in ("use", "const", "static", "type") or "fn" in words[:4]:
            out.append((first, m.end()))
            first, head = m.end(), []
    return None if depth else out


def without_macros(text):
    """`text` without the items that have a `macro_rules!`, a `$` or a line with an attribute or docs of what is around it (`#![..]`, `//!`), load a file or call one
    of those macros, each line where it was. A `$` would be of the macro that the text is put into. The comments before such an item go with it."""
    if (found := items(text)) is None:
        return text
    names = set(re.findall(r"macro_rules!\s*(\w+)", text))
    of_macros = re.compile(r"\$|macro_rules|^\s*(?:pub )?mod \w+;|^\s*#!\[|^\s*//!" + "".join(rf"|\b{n}\s*!|\buse\b[^;]*\b{n}\b" for n in sorted(names)), re.M)
    for start, end in found:
        if of_macros.search(text, start, end):
            text = text[:start] + re.sub(r"[^\n]", " ", text[start:end]) + text[end:]
    return text


def compiled(crate, text):
    """`text` without the items that rustc refuses, as what they name is in another file or went with [`without_macros`]."""
    for _ in range(8):
        write(crate, {"src/lib.rs": text})
        refused = []
        if clippy(crate, [], refused) is not None or (found := items(text)) is None:
            break
        bad = [(s, e) for s, e in found if any(len(text[:s].encode()) <= a and b <= len(text[:e].encode()) for a, b, _ in refused)]
        if not bad:
            break
        for start, end in bad:
            text = text[:start] + re.sub(r"[^\n]", " ", text[start:end]) + text[end:]
    return text


def parts(text):
    """The parts of `text` that a call may give, as (start, end, fragment): whatever looks like one, as rustc says which of them are."""
    tokens = [(m.start(), m.end(), m.lastgroup if m.lastgroup != "h" else "literal", m[0]) for m in TOKEN.finditer(text) if not m["space"]]
    closed, open_ = {}, []
    for i, (_, _, kind, word) in enumerate(tokens):
        if kind == "sign" and word in CLOSES:
            open_.append(i)
        elif kind == "sign" and word in CLOSES.values():
            if not open_ or CLOSES[tokens[open_[-1]][3]] != word:
                return []
            closed[open_.pop()] = i
    found = []

    def until(i, ends):
        """The first token from `i` on, at the same depth, that is one of `ends` or closes what is around it."""
        angles = 0
        while i < len(tokens):
            word = tokens[i][3]
            if i in closed and not (word == "{" and "{" in ends):
                i = closed[i] + 1
                continue
            angles += (word == "<") - (word == ">")
            if word in ends and (angles <= 0 or "," not in ends) or word in CLOSES.values():
                return i
            i += 1
        return i

    def add(first, end, fragment):
        if first < end <= len(tokens):
            found.append((tokens[first][0], tokens[end - 1][1], fragment))

    for i, (_, _, kind, word) in enumerate(tokens):
        before = tokens[i - 1][3] if i else ";"
        if kind == "literal":
            add(i, i + 1, "literal")
            add(i, i + 1, "expr")
        if kind == "word" and word not in NO_NAMES:
            add(i, i + 1, "ident")
        if kind == "lifetime":
            add(i, i + 1, "lifetime")
        if word == "pub":
            add(i, closed[i + 1] + 1 if i + 1 in closed else i + 1, "vis")
        if word not in CLOSES.values():
            add(i, closed.get(i, i) + 1, "tt")
        if i in closed:
            if word == "{":
                add(i, closed[i] + 1, "block")
            elif word in "([":
                at = i + 1
                while at < closed[i]:
                    end = until(at, {",", ";"})
                    add(at, end, "expr")
                    at = end + 1
                add(i, closed[i] + 1, "expr")
            add(i + 1, closed[i], "tts")
        if word in ("=", "return", "=>", "&&", "||", "==", "+", "in", "if", "match"):
            add(i + 1, until(i + 1, {",", ";", "{", "&&", "||", "==", "+", "=>"}), "expr")
            add(i + 1, until(i + 1, {",", ";"}), "expr")
        if word in (":", "->", "as"):
            add(i + 1, until(i + 1, {",", ";", "=", "{", "where"}), "ty")
        if word == "let":
            add(i + 1, until(i + 1, {",", ";", "=", ":"}), "pat")
        if before in (";", "{", "}") and word not in CLOSES.values():
            end = until(i, {";"})
            if end < len(tokens) and tokens[end][3] == ";":
                add(i, end + 1, "tts")
                add(i, end, "stmt")
            add(i, end, "expr")
            # An item or a statement that ends in a block.
            block = until(i, {"{", ";"})
            if block in closed:
                add(i, closed[block] + 1, "tts")
                add(i, closed[block] + 1, "item")
    return sorted(set(found))


def parted(text, chosen, library=False):
    """The files of a crate where a call gives the parts `chosen` of `text` to a macro that has the rest, and in which bytes of `src/lib.rs` (with `library`,
    of the library's too) each part is."""
    head = re.match(HEAD, text).end()
    body, at, given, takes, places = "", head, "", [], []
    for i, (start, end, fragment) in enumerate(chosen):
        body += text[at:start]
        name, name_as = (f"$($a{i})*", f"[$($a{i}:tt)*]") if fragment == "tts" else (f"$a{i}", f"$a{i}:{fragment}")
        places.append([(len(body), len(body) + len(name))])
        body += name
        at = end
        takes.append(name_as)
        given += "["
        # With the `]` after it, where rustc points when it ends too soon.
        places[-1].append((len(given), len(given) + end - start + 2))
        given += text[start:end] + "\n]\n"
    body += text[at:]
    first = "macro_rules! parted { (" + " ".join(t if t.startswith("[") else f"[{t}]" for t in takes) + ") => { "
    second = body + "\n} }\n"
    if library:
        call = "outside::parted! {\n"
        files = {"src/lib.rs": text[:head] + call + given + "}\n", "lib/src/lib.rs": "#[macro_export] " + first + second}
        of_call = len((text[:head] + call).encode())
        return files, [[None, (of_call + len(given[:b].encode()), of_call + len(given[:c].encode()))] for _, (b, c) in places]
    top = text[:head] + first
    call = "parted! {\n"
    to_body, to_call = len(top.encode()), len((top + second + call).encode())
    in_bytes = lambda base, of, at: (base + len(of[: at[0]].encode()), base + len(of[: at[1]].encode()))
    return {"src/lib.rs": top + second + call + given + "}\n"}, [[in_bytes(to_body, body, a), in_bytes(to_call, given, b)] for a, b in places]


def choose(text, rng, most=40, kinds=None):
    """Parts of `text` that aren't in each other, picked at random: each kind as often as another, whatever the text has most of."""
    if "$" in text or "macro_rules" in text or text.startswith("// bin") or re.search(r"^\s*(pub )?mod \w+;|^//!|^\s*/\*!", text, re.M):
        return []
    head = re.match(HEAD, text).end()
    of_kind = collections.defaultdict(list)
    for part in parts(text):
        if part[0] >= head and (kinds is None or part[2] in kinds):
            of_kind[part[2]].append(part)
    out = []
    for _ in range(most * 4):
        if len(out) == most or not of_kind:
            break
        part = rng.choice(of_kind[rng.choice(sorted(of_kind))])
        if all(part[1] <= start or end <= part[0] for start, end, _ in out):
            out.append(part)
    return sorted(out)


def alone(text, chosen, library=False):
    """[`parted`]'s for `chosen` where each part is a call of its own: all of it is given, or all is in the definition. The rest of the file stays as it is."""
    head = re.match(HEAD, text).end()
    definitions, out, at, ends = "", "", head, []
    for i, (start, end, fragment) in enumerate(chosen):
        out += text[at:start]
        # A comment may end the part.
        given = fragment not in ("tts", "stmt", "item", "expr") or (start + end) % 3 != 0
        of = "expr" if fragment == "expr" else "tts"
        by = {"expr": "($e:expr) => { $e }", "tts": "($($t:tt)*) => { $($t)* }"}[of] if given else "() => { " + text[start:end] + "\n}"
        place = [len(definitions)]
        definitions += f"macro_rules! alone{i} {{ {by} }}\n"
        place.append(len(definitions))
        # In braces it is a statement or an item, and in parentheses a value.
        opens, closes = ("(", "\n)") if of == "expr" else ("{", "\n}")
        call = [len(out)]
        out += f"alone{i}! {opens} {text[start:end] if given else ''}{closes}"
        call.append(len(out))
        ends.append((place, call))
        at = end
    out += text[at:]
    to = len(text[:head].encode())
    all_of = len(definitions.encode())
    in_bytes = lambda base, of, at: (base + len(of[: at[0]].encode()), base + len(of[: at[1]].encode()))
    return {"src/lib.rs": text[:head] + definitions + out}, [[in_bytes(to, definitions, a), in_bytes(to + all_of, out, b)] for a, b in ends]


def write(crate, files):
    for path, text in files.items():
        (crate / path).parent.mkdir(parents=True, exist_ok=True)
        (crate / path).write_text(text)


def settle(crate, text, chosen, lints, way=parted, library=False):
    """Write the crate of `parted`, without the parts that rustc refuses. clippy's findings and the files, or None when nothing is left."""
    for _ in range(60):
        if not chosen:
            return None
        files, places = way(text, chosen, library)
        write(crate, files)
        refused = []
        if (found := clippy(crate, lints, refused)) is not None:
            return found, files, chosen
        # Each error is of the parts that it names, or of all on its lines. One that names none says nothing of which it is.
        # What is about more than a few is the whole call.
        about = [{i for i, of in enumerate(places) for at in of if at and a < at[1] and at[0] <= b} for a, b, _ in refused]
        bad = {i for some in about if len(some) <= 3 for i in some}
        # A name of the call's isn't the definition's: a local that one has and the other asks for.
        names = {name for _, _, name in refused if name}
        bad |= {i for i, (start, end, _) in enumerate(chosen) if names & set(re.findall(r"\w+", text[start:end]))}
        if not bad:
            bad = {min(range(len(chosen)), key=lambda i: min((abs(at[0] - a) for at in places[i] if at for a, _, _ in refused), default=0))}
        chosen = [part for i, part in enumerate(chosen) if i not in bad]
    return None


def clippy(crate, lints, refused=None):
    """clippy's (lint, file, line, column) set, with and without `--test`; None when the code doesn't compile."""
    found, extern = set(), []
    if (crate / "lib").is_dir():
        made = crate / "liboutside.rmeta"
        r = subprocess.run(["rustc", "--edition=2024", "--crate-type=lib", "--crate-name=outside", "--emit=metadata", "-o", str(made), "--cap-lints=allow",
                            "lib/src/lib.rs"], cwd=crate, env=sb.env(), capture_output=True)
        if r.returncode:
            return None
        extern = ["--extern", f"outside={made}"]
    for test in ([], ["--test"]):
        r = subprocess.run(["clippy-driver", "--edition=2024", "--crate-type=lib", "--emit=metadata", "-o", str(crate / "out"), "--error-format=json",
                            "--cap-lints=warn", *test, *extern, *(x for l in lints for x in ("-W", l)), "src/lib.rs"], cwd=crate, env=sb.env(), capture_output=True, text=True)
        failed = False
        for line in r.stderr.splitlines():
            m = json.loads(line) if line.startswith("{") else {}
            if m.get("level") == "error":
                if refused is None:
                    return None
                failed = True
                refused += spans_of(m)
                continue
            code = (m.get("code") or {}).get("code")
            if code in lints:
                found |= {(code, s["file_name"], s["line_start"], s["column_start"]) for s in m["spans"] if s["is_primary"]}
        if failed:
            return None
    return found


def spans_of(message):
    """The bytes of `src/lib.rs` that an error of rustc's is about, those of a macro's definition and call too, and the name that it doesn't find."""
    unknown = re.match(r"cannot find .*?`(\w+)`", message["message"])
    out, asked = [], list(message["spans"]) + [s for c in message["children"] for s in c["spans"]]
    while asked:
        s = asked.pop()
        if s["file_name"] == "src/lib.rs":
            out.append((s["byte_start"], s["byte_end"], unknown and unknown[1]))
        if s.get("expansion"):
            asked.append(s["expansion"]["span"])
    return out


def nagz(crate, lints, binary):
    of = lambda prefix: "".join(f'{l.removeprefix("clippy::")} = "warn"\n' for l in lints if l.startswith("clippy::") == prefix)
    package = lambda name: f'[package]\nname = "{name}"\nversion = "0.0.0"\nedition = "2024"\n'
    depends = ""
    if (crate / "lib").is_dir():
        (crate / "lib/Cargo.toml").write_text(package("outside"))
        depends = '[dependencies]\noutside = { path = "lib" }\n'
    (crate / "Cargo.toml").write_text(f'{package("x")}{depends}[workspace]\nmembers = ["."]\n[lints.rust]\n{of(False)}[lints.clippy]\n{of(True)}')
    r = subprocess.run([str(binary), str(crate), "--preview", "all"], capture_output=True, text=True)
    if r.returncode not in (0, 1) and not sb.only_lints(r.returncode, r.stderr):
        sys.exit(f"nagz failed ({r.returncode}):\n{r.stderr[-2000:]}")
    found, at = set(), None
    for line in r.stdout.splitlines():
        if m := re.match(r"\s+--> (.*/)?(src/[^/]+):(\d+):(\d+)$", line):
            # Clippy isn't asked for the library itself.
            at = None if (m[1] or "").endswith("lib/") else (m[2], int(m[3]), int(m[4]))
        elif (m := re.match(r"\s+= note: `([^`]+)`", line)) and at:
            found.add((m[1], *at))
    return found


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("lints", nargs="*")
    p.add_argument("--jobs", type=int, default=os.cpu_count() or 1)
    p.add_argument("--parts", metavar="SEED", help="give parts of the fixtures at random, by this seed")
    args = p.parse_args()
    # Which names a `cfg` may have is cargo's to say, and clippy isn't run by it here.
    ported = sorted(sb.ported() - {"unexpected_cfgs"})
    asked = {n if n in ported else f"clippy::{n}" for n in args.lints} or set(ported)
    if unknown := asked - set(ported):
        sys.exit(f"not ported: {', '.join(sorted(unknown))}")
    binary = sb.nagz_binary()
    ways = [way + at for at in ("", SHARED, LIBRARY) for way in WAYS]
    if args.parts is not None:
        ways = ["parts", "parts" + LIBRARY, "alone"]
    with tempfile.TemporaryDirectory() as d, concurrent.futures.ThreadPoolExecutor(args.jobs) as pool:
        crates, fixtures = [], sorted((sb.REPO / "fixtures").rglob("*.rs.txt"))
        names = [str(f.relative_to(sb.REPO / "fixtures")).removesuffix(".rs.txt") for f in fixtures]
        folders = [pathlib.Path(d) / name.replace("/", "-") for name in names]
        for name, folder, text in zip(names, folders, pool.map(lambda f, folder: compiled(folder, source(f)), fixtures, folders)):
            for way in ways:
                files = None if args.parts is not None else wrapped(text, way)
                if args.parts is not None or files is not None:
                    crates.append((name, way, pathlib.Path(d) / f"{name.replace('/', '-')}-{way.replace(', ', '-')}", files, text))

        def asked_clippy(crate):
            """The crate's files and what clippy says of it."""
            name, way, folder, files, text = crate
            if args.parts is None:
                write(folder, files)
                return files, clippy(folder, ported)
            rng = random.Random(f"{args.parts} {name} {way.startswith('alone')}")
            chosen = choose(text, rng, kinds=("block", "expr", "item", "stmt", "tts") if way == "alone" else None)
            settled = settle(folder, text, chosen, ported, alone if way == "alone" else parted)
            if settled and way.endswith(LIBRARY):
                settled = settle(folder, text, settled[2], ported, parted, True)
            return (settled[1], settled[0]) if settled else ({}, None)

        # nagz is asked last: clippy-driver reads the levels of no `Cargo.toml`, and shouldn't find one that differs.
        answers = list(pool.map(asked_clippy, crates))
        theirs = [clip for _, clip in answers]
        ours = list(pool.map(lambda c: nagz(c[0][2], ported, binary) if c[1][1] is not None else set(), zip(crates, answers)))
    crates = [(name, way, folder, {path: text.split("\n") for path, text in files.items()}) for (name, way, folder, *_), (files, _) in zip(crates, answers)]
    counts, wrong, compared = collections.defaultdict(lambda: collections.defaultdict(lambda: [0, 0, 0])), [], set()
    for (name, way, _, files), clip, ngz in zip(crates, theirs, ours):
        if clip is None:
            continue
        compared.add((name, way))
        for site in {s for s in clip | ngz if s[0] in asked}:
            kind = 0 if site in clip and site in ngz else 1 if site in ngz else 2
            counts[site[0]][way][kind] += 1
            if kind == 1:
                wrong.append(f"{site[0]} {name} ({way}) {site[1]}:{site[2]}:{site[3]}: {files[site[1]][site[2] - 1].strip()[:120]}")
    if not compared:
        sys.exit("no fixture was compared")
    print("| lint | " + " | ".join(f"{way}: both, nagz only, clippy only" for way in ways) + " |\n|---|" + "---|" * len(ways))
    for lint in sorted(counts):
        print(f"| `{lint}` | " + " | ".join(", ".join(map(str, counts[lint][way])) for way in ways) + " |")
    print(f"\n{len({n for n, _ in compared})} fixtures compared, {len(compared)} crates; {len(crates) - len(compared)} that can't be made so or don't compile")
    for line in wrong:
        print("only nagz:", line)
    sys.exit(1 if wrong else 0)


if __name__ == "__main__":
    main()
