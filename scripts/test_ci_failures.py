#!/usr/bin/env python3
"""Tests of ci_failures.py's own logic: no network. Run: python3 -I scripts/test_ci_failures.py"""
import importlib.util, json, pathlib, tempfile, unittest

HERE = pathlib.Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("ci_failures", HERE / "ci_failures.py")
ci = importlib.util.module_from_spec(spec)
spec.loader.exec_module(ci)

COMMIT = "0123456789abcdef0123456789abcdef01234567"
STAMP = "2026-12-01T10:00:30.1234567Z "


def log(*lines):
    return "".join(f"{STAMP}{line}\n" for line in lines)


def compile_error(path="crates/a/src/lib.rs", line=7, code="E0308", message="mismatched types"):
    return f"\x1b[1m\x1b[91merror[{code}]\x1b[0m: {message}", f"  \x1b[94m--> \x1b[0m{path}:{line}:3"


def run(number, event="pull_request", branch="work", jobs=((1, "linux", "failure"),)):
    return {
        "id": number, "event": event, "head_branch": branch, "head_sha": "", "created_at": "2026-12-01T10:00:00Z",
        "jobs": [{"id": i, "name": n, "conclusion": c, "started_at": "2026-12-01T10:00:00Z", "completed_at": "2026-12-01T10:02:00Z"} for i, n, c in jobs],
    }  # fmt: skip


class Errors(unittest.TestCase):
    def test_an_error_its_place_and_the_commit_through_stamps_and_colors(self):
        found, commit = ci.errors(log(f"[command]git fetch origin +{COMMIT}:refs/remotes/pull/3/merge", *compile_error()))
        self.assertEqual(commit, COMMIT)
        self.assertEqual([(e["code"], e["path"], e["line"], e["at"]) for e in found], [("E0308", "crates/a/src/lib.rs", 7, STAMP.strip())])

    def test_only_the_first_place_of_an_error_counts(self):
        text = log(*compile_error(), "note: defined here", "  --> crates/a/src/other.rs:1:1")
        self.assertEqual(len(ci.errors(text)[0]), 1)

    def test_a_step_in_another_workspace_prints_paths_from_there(self):
        cd = "##[group]Run cd desktop && cargo clippy"
        here, above = compile_error("src/main.rs"), compile_error("../crates/a/src/lib.rs")
        found, _ = ci.errors(log(cd, *here, *above, "##[group]Run cargo clippy", *compile_error("src/x.rs")))
        self.assertEqual([(e["path"], e["workspace"]) for e in found], [("desktop/src/main.rs", "desktop"), ("crates/a/src/lib.rs", "desktop"), ("src/x.rs", ".")])

    def test_a_runner_s_absolute_path_is_the_repository_s(self):
        self.assertEqual(ci.relative("/Users/me/runner-1/_work/simee/simee/crates/a/src/lib.rs", "desktop"), "crates/a/src/lib.rs")
        self.assertEqual(ci.relative("D:\\a\\simee\\simee\\crates\\a\\src\\lib.rs", "desktop"), "crates/a/src/lib.rs")
        self.assertEqual(ci.relative("..\\crates\\a\\src\\lib.rs", "desktop"), "crates/a/src/lib.rs")
        self.assertEqual(ci.relative("/home/runner/work/simee/simee/src/lib.rs", "."), "src/lib.rs")

    def test_the_spike_s_output_has_its_code_in_a_note(self):
        found, _ = ci.errors("error: missing fields\n  --> src/a.rs:4:2\n   = note: `E0063`\n\n")
        self.assertEqual([(e["code"], e["path"], e["line"]) for e in found], [("E0063", "src/a.rs", 4)])


class Kinds(unittest.TestCase):
    def test_a_doc_link_is_no_compile_error_and_other_errors_are_neither(self):
        messages = ["unresolved link to `x`", "public documentation for `a` links to private item `b`", "`write` is both a function and a macro", "unclosed HTML tag `id`"]
        found, _ = ci.errors(log(*(line for m in messages for line in (f"error: {m}", "  --> src/a.rs:1:1")), *compile_error()))
        self.assertEqual([e["message"] for e in ci.of_kind("doc", found)], messages[:3])
        self.assertEqual([e["code"] for e in ci.of_kind("compile", found)], ["E0308"])


class Causes(unittest.TestCase):
    def test_runs_with_the_same_first_error_are_one_cause_and_main_s_is_told_apart(self):
        same, other = ci.errors(log(*compile_error())), ci.errors(log(*compile_error(line=9)))
        runs = [run(1), run(2, "push", "main", ((2, "linux", "failure"),)), run(3, jobs=((3, "linux", "failure"),))]
        found = ci.causes(runs, {1: same, 2: same, 3: other}, "compile")
        self.assertEqual([[r["run"] for r in rs] for rs in found.values()], [[1, 2], [3]])
        rows = ci.table(runs, {1: same, 2: same, 3: other})
        self.assertEqual(rows[2], "| a compile error, on `main` too | 1 | 2 | 1 | 4 | 4 | 2.0 |")
        self.assertEqual(rows[3], "| a compile error, in pull requests only | 1 | 1 | 1 | 2 | 2 | 2.0 |")
        self.assertEqual(rows[4], "| a doc link, on `main` too | 0 | 0 | 0 | 0 | 0 | - |")

    def test_the_minutes_of_a_run_leave_out_what_was_skipped(self):
        jobs = ((1, "linux", "failure"), (2, "mac", "success"), (3, "windows", "skipped"))
        ((only,),) = ci.causes([run(1, jobs=jobs)], {1: ci.errors(log(*compile_error()))}, "compile").values()
        self.assertEqual((only["failed"], only["whole"], only["red"]), (2, 4, 2))

    def test_an_error_that_both_workspaces_print_is_the_root_s(self):
        text = log("##[group]Run cd desktop && cargo clippy", *compile_error("../crates/a/src/lib.rs"), "##[group]Run cargo clippy", *compile_error())
        ((only,),) = ci.causes([run(1)], {1: ci.errors(text)}, "compile").values()
        self.assertEqual(only["workspace"], ".")

    def test_a_job_whose_log_hides_its_directory_adds_no_line(self):
        shown = ci.errors(log("##[group]Run cd desktop && cargo clippy", *compile_error("src/a.rs")))
        hidden = ci.errors(log("##[group]Run cargo clippy", *compile_error("src/a.rs"), *compile_error("src/b.rs")))
        jobs = ((1, "desktop-linux", "failure"), (2, "desktop-windows", "failure"))
        ((only,),) = ci.causes([run(1, jobs=jobs)], {1: shown, 2: hidden}, "compile").values()
        self.assertEqual(only["lines"], {("desktop/src/a.rs", 7), ("src/b.rs", 7)})

class Files(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = pathlib.Path(self.temporary.name)

    def test_a_log_that_is_gone_or_was_not_fetched_is_named(self):
        (self.root / "logs").mkdir()
        (self.root / "logs/1.txt").write_text(log(*compile_error()))
        (self.root / "runs.json").write_text(json.dumps({"runs": [run(1)], "wanted": [1, 2, 3], "gone": [2]}))
        _, logs, missing = ci.load(self.root)
        self.assertEqual((list(logs), sorted(missing)), ([1], [2, 3]))

    def test_what_the_tool_has_of_ci_s_lines_and_what_more(self):
        text = log("##[group]Run cd desktop && cargo clippy", *compile_error("src/a.rs", 1), *compile_error("src/a.rs", 5))
        found = ci.causes([run(1)], {1: ci.errors(text)}, "compile")
        ((_, _, have, _),) = ci.compare(found, self.root)
        self.assertIsNone(have)
        (self.root / "1.txt").write_text("error: x\n  --> src/a.rs:5:1\n   = note: `E0308`\n\nerror: y\n  --> src/b.rs:2:1\n")
        ((_, _, have, more),) = ci.compare(found, self.root)
        self.assertEqual((have, more), ({("desktop/src/a.rs", 5)}, {("desktop/src/b.rs", 2)}))
        (self.root / "1.txt").write_text("")
        ((_, _, have, more),) = ci.compare(found, self.root)
        self.assertEqual((have, more), (set(), set()))


if __name__ == "__main__":
    unittest.main()
