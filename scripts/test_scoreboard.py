#!/usr/bin/env python3
"""Tests of scoreboard.py's own logic: no clippy, no build, no network. Run: python3 -I scripts/test_scoreboard.py"""
import argparse, contextlib, importlib.util, io, json, os, pathlib, subprocess, tempfile, unittest
from unittest import mock

HERE = pathlib.Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("scoreboard", HERE / "scoreboard.py")
sb = importlib.util.module_from_spec(spec)
spec.loader.exec_module(sb)


class ForeignSettings(unittest.TestCase):
    def test_a_checkout_inside_this_repository_is_refused(self):
        for folder in (sb.REPO, sb.REPO / "target/scoreboard/checkouts"):
            self.assertIn("inside", sb.foreign_settings(str(folder)))

    def test_a_clippy_toml_above_the_checkouts_is_refused(self):
        with tempfile.TemporaryDirectory() as d:
            folder = pathlib.Path(d).resolve() / "a/b"
            self.assertIsNone(sb.foreign_settings(str(folder)))
            for name in ("clippy.toml", ".clippy.toml"):
                file = folder.parents[1] / name
                file.write_text("")
                self.assertIn(str(file), sb.foreign_settings(str(folder)))
                file.unlink()

    def test_corpus_stops_before_any_run(self):
        args = argparse.Namespace(all=False, names=["simee"], checkouts=str(sb.REPO / "target/x"))
        with mock.patch.object(sb, "compare") as compare, self.assertRaises(SystemExit):
            sb.corpus(args)
        compare.assert_not_called()


class Suggestions(unittest.TestCase):
    @staticmethod
    def finding(line, *edits, lint="clippy::a"):
        span = {"file_name": "src/lib.rs", "line_start": line, "column_start": 1, "is_primary": True, "suggested_replacement": None}
        spans = [{"byte_start": a, "byte_end": b, "suggested_replacement": t, "suggestion_applicability": "MachineApplicable"} for a, b, t in edits]
        children = [{"message": "try", "spans": spans}, {"message": "a note", "spans": []}]
        return {"code": {"code": lint}, "spans": [span], "children": children}

    def test_edits_are_read_from_cargo_and_from_nagz_in_any_order(self):
        plain = sb.suggestions([self.finding(3, (4, 5, "b"), (1, 2, ""))])
        wrapped = sb.suggestions([{"reason": "compiler-message", "message": self.finding(3, (1, 2, ""), (4, 5, "b"))}, {"reason": "build-finished"}])
        self.assertEqual(plain, wrapped)
        self.assertEqual(plain, {("src/lib.rs", 3, 1, "clippy::a"): [("try", [(1, 2, "", "MachineApplicable"), (4, 5, "b", "MachineApplicable")])]})

    def test_another_edit_is_wrong_and_none_is_missing_only_for_a_lint_with_some(self):
        theirs = sb.suggestions([self.finding(n, (n, n, "x")) for n in (1, 2, 3)] + [self.finding(4, (4, 4, "x"), lint="clippy::b")])
        ours = sb.suggestions([self.finding(1, (1, 1, "x")), self.finding(2, (2, 2, "y")), self.finding(3), self.finding(4, lint="clippy::b")])
        wrong, missing = sb.compare_suggestions(theirs, ours)
        self.assertEqual(wrong, {("src/lib.rs", 2, 1, "clippy::a")})
        self.assertEqual(missing, {("src/lib.rs", 3, 1, "clippy::a")})

    def test_help_without_an_edit_is_compared_by_itself(self):
        def said(line, *helps):
            link = "for further information visit https://rust-lang.github.io/rust-clippy/x"
            finding = self.finding(line, (1, 2, "x"))
            finding["children"] = [{"level": "help", **finding["children"][0]}, {"level": "note", "message": "a note", "spans": []}]
            finding["children"] += [{"level": "help", "message": m, "spans": []} for m in (*helps, link)]
            return finding
        theirs, ours = sb.helps([said(1, "a", "b"), said(2, "a"), said(3, "a"), said(4)]), sb.helps([said(1, "a", "b"), said(2, "b"), said(3), said(4, "a")])
        self.assertEqual(theirs["src/lib.rs", 1, 1, "clippy::a"], ["a", "b"])
        wrong, missing = sb.compare_helps(theirs, ours)
        self.assertEqual({at[1] for at in wrong}, {2, 4})
        self.assertEqual({at[1] for at in missing}, {3})


class OfThePackages(unittest.TestCase):
    def test_a_message_has_the_place_that_nagz_gives(self):
        def said(file, line, message):
            span = {"file_name": file, "line_start": line, "is_primary": True}
            helps = ["rename it", "for further information visit https://rust-lang.github.io/rust-clippy/x"]
            children = [{"level": "help", "message": h, "spans": []} for h in helps]
            return {"code": {"code": "clippy::negative_feature_names"}, "message": message, "spans": [span], "children": children}
        theirs = [{"reason": "compiler-message", "message": said("/r/src/lib.rs", 0, "a")}, {"reason": "build-finished", "success": True}]
        text = "\n".join(map(json.dumps, theirs))
        key = ("clippy::negative_feature_names", "a", ("rename it",))
        self.assertEqual(sb.said_of_packages(text).keys(), {key})
        self.assertEqual(sb.said_of_packages(json.dumps(said("m/Cargo.toml", 7, "a"))), {key: ("m/Cargo.toml", 7)})
        self.assertEqual(sb.parse_clippy(text, pathlib.Path("/r")), {("Cargo.toml", 0, "clippy::negative_feature_names")})


class Compiled(unittest.TestCase):
    def test_what_clippy_read_is_the_files_of_the_dep_info_and_the_manifest(self):
        with tempfile.TemporaryDirectory() as d:
            root = pathlib.Path(d).resolve()
            (root / "libp.rmeta").touch()
            (root / "p.d").write_text(f"{root}/libp.rmeta: src/lib.rs {root}/src/a.rs /elsewhere/b.rs target/out.rs\n")
            message = {"reason": "compiler-artifact", "target": {"src_path": f"{root}/src/lib.rs", "kind": ["lib"]}, "filenames": [f"{root}/libp.rmeta"]}
            self.assertEqual(sb.compiled(root, json.dumps(message)), {"Cargo.toml", "src/lib.rs", "src/a.rs"})

    def test_a_run_that_compiled_nothing_read_no_manifest_either(self):
        with tempfile.TemporaryDirectory() as d, self.assertRaises(sb.Failed):
            sb.compiled(pathlib.Path(d), "")


class CorpusRuns(unittest.TestCase):
    """nagz is run once for each clippy run of a corpus, with the same flags, and compared with that run alone (#105)."""
    LINT = "clippy::unwrap_used"

    def compare(self, theirs, ours):
        """The entry of LINT at the corpus's own levels, and the arguments nagz got, for a corpus of two runs: the lines of `src/lib.rs`
        that each of the two reports in each run."""
        runs = [(".", ["--lib"]), ("desktop", ["--all-features"])]
        found = lambda lines: {("src/lib.rs", n, self.LINT) for n in lines}
        with tempfile.TemporaryDirectory() as d:
            args = argparse.Namespace(checkouts=d, jobs=1, out=d)
            with (mock.patch.object(sb, "read_pin", return_value=("a" * 40, "o/r", runs)), mock.patch.object(sb, "checkout"),
                  mock.patch.object(sb, "ported", return_value={self.LINT}), mock.patch.object(sb, "version", return_value="host: h"),
                  mock.patch.object(sb, "run_clippy_in", side_effect=[("", found(x)) for x in theirs * 2]),
                  mock.patch.object(sb, "nagz", side_effect=[found(x) for x in ours * 2]) as nagz, contextlib.redirect_stdout(io.StringIO())):
                result = sb.compare("r", args, "nagz")
        return result["levels"][self.LINT], [call.args[2] for call in nagz.call_args_list]

    def test_nagz_gets_the_flags_of_each_run(self):
        _, flags = self.compare([[1], [1]], [[1], [1]])
        force = ["--force-warn", self.LINT]
        self.assertEqual(flags, [["--lib"], ["--all-features"], ["--lib", *force], ["--all-features", *force]])

    def test_the_paths_of_a_run_are_from_the_repository_s_root(self):
        entry, _ = self.compare([[1], [1]], [[1], []])
        self.assertEqual((entry["both"], entry["clippy_only_at"]), (1, ["desktop/src/lib.rs:1"]))

    def test_a_miss_is_unchecked_only_where_each_run_that_has_it_names_it(self):
        site = ("src/lib.rs", 1, self.LINT)
        def unchecked(*named):
            runs, named = [(".", ["--lib"]), (".", ["--all-features"])], iter(named * 2)
            def nagz(*_, undecided):
                undecided |= {site} if next(named) else set()
                return set()
            with tempfile.TemporaryDirectory() as d:
                args = argparse.Namespace(checkouts=d, jobs=1, out=d)
                with (mock.patch.object(sb, "read_pin", return_value=("a" * 40, "o/r", runs)), mock.patch.object(sb, "checkout"),
                      mock.patch.object(sb, "ported", return_value={self.LINT}), mock.patch.object(sb, "version", return_value="host: h"),
                      mock.patch.object(sb, "run_clippy_in", return_value=("", {site})), mock.patch.object(sb, "nagz", side_effect=nagz),
                      contextlib.redirect_stdout(io.StringIO())):
                    record = sb.recorded(sb.compare("r", args, "nagz"))
            return record["unchecked"]["levels"].get(self.LINT, []), record["levels"][self.LINT]["clippy_only"]
        self.assertEqual(unchecked(True, True), (["src/lib.rs:1"], []))
        self.assertEqual(unchecked(True, False), ([], ["src/lib.rs:1"]))

    def test_a_finding_that_only_another_run_of_clippy_s_has_is_a_false_one(self):
        x, y = ("a.rs", 1, self.LINT), ("a.rs", 2, self.LINT)
        entry = lambda *pairs: sb.table(*sb.joined(pairs))[self.LINT]
        extra = entry(({x, y}, {x, y}), ({y}, {x, y}))
        self.assertEqual((extra["both"], extra["nagz_only_at"], extra["clippy_only"]), (1, ["a.rs:1"], 0))
        missed = entry(({x, y}, {x, y}), ({x, y}, {y}))
        self.assertEqual((missed["both"], missed["nagz_only"], missed["clippy_only_at"]), (1, 0, ["a.rs:1"]))


class CorpusRecord(unittest.TestCase):
    """`corpus --check` against a record: what nagz names as unchecked is neither a silent miss nor agreed."""
    LINT = "clippy::a"

    def got(self, both, clippy_only=(), unchecked=(), nagz_only=()):
        entry = {"both": both, "nagz_only_at": list(nagz_only), "clippy_only_at": [*clippy_only, *unchecked], "unchecked_at": list(unchecked)}
        with mock.patch.object(sb, "ported", return_value={self.LINT}):
            return sb.recorded({"levels": {}, "force-warn": {self.LINT: entry}})

    def test_the_same_result_is_not_worse(self):
        self.assertEqual(sb.worse(self.got(2, ["m:1"], ["u:1"], ["n:1"]), self.got(2, ["m:1"], ["u:1"], ["n:1"])), [])

    def test_a_finding_that_becomes_unchecked_is_worse(self):
        self.assertEqual(sb.worse(self.got(2), self.got(1, unchecked=["u:1"])),
                         ["force-warn clippy::a: 1 newly unchecked: u:1", "force-warn clippy::a: 2 findings agreed, now 1"])

    def test_a_record_from_before_nagz_took_flags_says_nothing_of_the_unchecked(self):
        old = self.got(2, ["m:1"])
        del old["unchecked"]
        self.assertEqual(sb.worse(old, self.got(1, ["m:1"], ["u:1"])), [])
        self.assertEqual(sb.worse(old, self.got(1, ["m:1"])), ["force-warn clippy::a: 2 findings agreed, now 1"])
        self.assertEqual(sb.worse(old, self.got(2, ["m:1", "m:2"])), ["force-warn clippy::a: 1 new clippy only: m:2"])


class TargetDirectory(unittest.TestCase):
    def test_follows_cargo_target_dir(self):
        # The directory needn't exist: cargo metadata only reports it.
        with mock.patch.dict(os.environ, {"CARGO_TARGET_DIR": "/nonexistent/elsewhere"}):
            self.assertEqual(sb.target_directory(), pathlib.Path("/nonexistent/elsewhere"))

    def test_nagz_binary_is_what_cargo_built(self):
        # A build.target puts it under target/<triple>/debug: only cargo knows.
        out = "\n".join(json.dumps(m) for m in [
            {"reason": "compiler-artifact", "target": {"name": "other", "kind": ["lib"]}, "executable": None},
            {"reason": "compiler-artifact", "target": {"name": "nagz", "kind": ["bin"]}, "executable": "/t/x86_64-unknown-linux-musl/debug/nagz"},
            {"reason": "build-finished", "success": True}])
        done = mock.Mock(returncode=0, stdout=out, stderr="")
        with mock.patch.dict(os.environ), mock.patch.object(sb.subprocess, "run", return_value=done) as run:
            os.environ.pop("NAGZ", None)
            self.assertEqual(sb.nagz_binary(), pathlib.Path("/t/x86_64-unknown-linux-musl/debug/nagz"))
            self.assertIn("--message-format=json", run.call_args.args[0])

    def test_nagz_binary_without_an_executable_is_an_error(self):
        done = mock.Mock(returncode=0, stdout='{"reason":"build-finished"}', stderr="")
        with mock.patch.dict(os.environ), mock.patch.object(sb.subprocess, "run", return_value=done):
            os.environ.pop("NAGZ", None)
            with self.assertRaises(SystemExit):
                sb.nagz_binary()

    def test_nagz_env_names_the_binary_and_builds_nothing(self):
        with mock.patch.dict(os.environ, {"NAGZ": "/some/nagz"}), mock.patch.object(sb.subprocess, "run") as run:
            self.assertEqual(sb.nagz_binary(), pathlib.Path("/some/nagz"))
            run.assert_not_called()


class ReplayReport(unittest.TestCase):
    LINTS = {
        "clippy::identity_op": {"fixed": 5, "at_base": 0, "caught": 0, "extra": 0, "recall": 0.0},
        "clippy::unwrap_used": {"fixed": 1, "at_base": 0, "caught": 1, "extra": 0, "recall": 1.0},
    }

    def missed(self, n):
        return [{"commit": "a" * 40, "file": f"src/m{i}.rs", "line": i + 1, "text": f"let x = y * 1; // {i}"} for i in range(n)]

    def test_lists_each_missed_lint_with_examples(self):
        text = sb.replay_markdown("simee", "meta", self.LINTS, {"clippy::identity_op": self.missed(5)}, {"clippy::unwrap_used"}, 1, [])
        self.assertIn("- `clippy::identity_op`: 5 missed, not ported", text)
        self.assertIn("  - `src/m0.rs:1` at aaaaaaaaaaaa: `let x = y * 1; // 0`", text)
        self.assertIn("  - `src/m2.rs:3`", text)
        self.assertNotIn("src/m3.rs", text)
        self.assertIn("and 2 more, in the JSON", text)
        self.assertNotIn("`clippy::unwrap_used`: ", text.split("### Missed")[1])

    NONE = {"clippy::identity_op": {"fixed": 0, "at_base": 2, "caught": 0, "extra": 0, "recall": None}}

    def report(self, missed, candidates, skipped, measured=True):
        return sb.replay_markdown("simee", "meta", self.LINTS if measured else self.NONE, missed, set(), candidates, skipped)

    def test_nothing_missed_only_when_all_linted(self):
        text = self.report({}, 4, [])
        self.assertIn("Nothing was missed.", text)
        self.assertNotIn("### Skipped", text)

    def test_everything_skipped_is_not_nothing_missed(self):
        skipped = [{"commit": "b" * 40, "why": "nagz failed"}, {"commit": "c" * 40, "why": "no base for P's change"}]
        text = self.report({}, 2, skipped, measured=False)
        self.assertNotIn("Nothing was missed", text)
        self.assertIn("Nothing was measured: 2 candidate commits, no finding that a fix removed was measured, 2 skipped.", text)
        self.assertIn("- bbbbbbbbbbbb: nagz failed", text)
        self.assertIn("- cccccccccccc: no base for P's change", text)

    def test_some_skipped_is_not_nothing_missed(self):
        text = self.report({}, 3, [{"commit": "b" * 40, "why": "nagz failed"}])
        self.assertNotIn("Nothing was missed", text)
        self.assertIn("1 of 3 candidate commits weren't checked", text)
        self.assertIn("- bbbbbbbbbbbb: nagz failed", text)

    def test_candidates_without_a_fix_is_not_nothing_missed(self):
        # No candidate removed a finding, so nagz never ran: 4 candidates, 0 skipped, 0 measured.
        text = self.report({}, 4, [], measured=False)
        self.assertNotIn("Nothing was missed", text)
        self.assertIn("Nothing was measured: 4 candidate commits", text)

    def test_everything_already_at_the_base_is_not_nothing_missed(self):
        text = self.report({}, 1, [], measured=False)
        self.assertNotIn("Nothing was missed", text)
        self.assertIn("Nothing was measured", text)

    def test_no_candidate_is_not_nothing_missed(self):
        text = self.report({}, 0, [], measured=False)
        self.assertNotIn("Nothing was missed", text)
        self.assertIn("Nothing was measured: 0 candidate commits", text)

    def test_a_backtick_in_a_line_keeps_the_span(self):
        m = [{"commit": "a" * 40, "file": "a.rs", "line": 1, "text": "x.push('`'); // `y`"}]
        self.assertIn("`` x.push('`'); // `y` ``", self.report({"clippy::a": m}, 1, []))
        self.assertEqual(sb.code_span("`a"), "`` `a ``")

    def test_most_missed_first(self):
        text = sb.replay_markdown("simee", "meta", self.LINTS, {"clippy::a": self.missed(1), "clippy::b": self.missed(2)}, set(), 1, [])
        self.assertLess(text.index("`clippy::b`: 2"), text.index("`clippy::a`: 1"))


class ReplayRuns(unittest.TestCase):
    """`replay` on a one-crate repository, with a nagz that always fails: whatever happens, it never reports success."""

    def repo(self, tmp, fix):
        r = tmp / "tiny"
        (r / "src").mkdir(parents=True)
        (r / "Cargo.toml").write_text('[package]\nname = "tiny"\nversion = "0.0.0"\nedition = "2021"\n')

        def commit(body, msg):
            (r / "src/lib.rs").write_text(body)
            for c in (["add", "-A"], ["commit", "-q", "-m", msg]):
                subprocess.run(["git", "-C", str(r), "-c", "user.name=t", "-c", "user.email=t@t", *c], check=True)

        subprocess.run(["git", "init", "-q", "-b", "main", str(r)], check=True)
        commit("pub fn f(y: u32) -> u32 {\n    y * 1\n}\n", "start")
        commit("pub fn f(y: u32) -> u32 {\n    y * 1\n}\n// a\n", "other")
        commit("pub fn f(y: u32) -> u32 {\n    y\n}\n" if fix else "pub fn f(y: u32) -> u32 {\n    y * 1\n}\n// a\n// x\n", "clippy: next")
        return r

    def run_replay(self, fix):
        with tempfile.TemporaryDirectory(dir=os.environ.get("CARGO_TARGET_TMPDIR")) as t:
            tmp = pathlib.Path(t)
            nagz = tmp / "nagz"
            nagz.write_text("#!/bin/sh\nexit 2\n")
            nagz.chmod(0o755)
            args = argparse.Namespace(repo=str(self.repo(tmp, fix)), prs=False, main="main", since=None, until="HEAD", grep="clippy",
                                      every=False, limit=0, jobs=1, check=False, update=False, out=str(tmp / "out"))
            out = io.StringIO()
            with mock.patch.dict(os.environ, {"NAGZ": str(nagz)}), contextlib.redirect_stdout(out), contextlib.redirect_stderr(io.StringIO()):
                try:
                    sb.replay(args)
                    code = None
                except SystemExit as e:
                    code = e.code
            return code, out.getvalue(), (tmp / "out/tiny-replay.md").read_text()

    def test_candidate_that_fixed_nothing_measures_nothing(self):
        code, out, md = self.run_replay(fix=False)
        self.assertIn("nothing was measured", str(code))
        self.assertNotIn("Nothing was missed", out + md)
        self.assertIn("Nothing was measured", md)

    def test_failing_nagz_measures_nothing(self):
        code, out, md = self.run_replay(fix=True)
        self.assertIn("nothing was measured", str(code))
        self.assertNotIn("Nothing was missed", out + md)
        self.assertIn("nagz failed", md)



class OnlyLints(unittest.TestCase):
    LINTS = "error: Cargo.toml wasn't checked: it has these lints at deny, and nagz didn't check them: `clippy::x` (not ported)\n"

    def test_a_lint_that_is_not_ported_leaves_the_answer_whole(self):
        self.assertTrue(sb.only_lints(4, "warning: a\n" + self.LINTS + "nagz: files=1\n"))

    def test_anything_else_unchecked_does_not(self):
        self.assertFalse(sb.only_lints(4, self.LINTS + "error: src/a.rs wasn't checked: it can't be read\n"))
        self.assertFalse(sb.only_lints(4, "nagz: files=1\n"))
        self.assertFalse(sb.only_lints(2, self.LINTS))

    def test_a_cfg_that_nagz_cannot_evaluate_is_kept_apart_where_it_is_asked_for(self):
        error = "error: src/a.rs wasn't checked: whether `clippy::x` is there depends, for line 3, 14, on a `cfg` that nagz can't evaluate: a name\n"
        self.assertFalse(sb.only_lints(4, error))
        undecided = set()
        self.assertTrue(sb.only_lints(4, self.LINTS + error, undecided))
        self.assertEqual(undecided, {("src/a.rs", 3, "clippy::x"), ("src/a.rs", 14, "clippy::x")})
        self.assertFalse(sb.only_lints(4, error + "error: src/b.rs wasn't checked: it can't be read\n", set()))

    def test_the_words_are_nagz_s(self):
        text = (sb.REPO / "src/preview.rs").read_text()
        self.assertIn("it has these lints at deny, and nagz didn't check them", text)
        text = (sb.REPO / "src/tree.rs").read_text()
        self.assertIn("whether `{lint}` is there depends, for line {lines}, {UNDECIDED}", text)
        self.assertIn("on a `cfg` that nagz can't evaluate", text)

    def test_nagz_checks_the_lints_in_preview(self):
        done = mock.Mock(returncode=4, stdout="", stderr=self.LINTS)
        with mock.patch.object(sb.subprocess, "run", return_value=done) as run:
            self.assertEqual(sb.nagz("d", "n"), set())
        self.assertEqual(run.call_args.args[0][2:4], ["--preview", "all"])


if __name__ == "__main__":
    unittest.main()
