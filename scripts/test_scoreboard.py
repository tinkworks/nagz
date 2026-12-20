#!/usr/bin/env python3
"""Tests of scoreboard.py's own logic: no clippy, no build, no network. Run: python3 -I scripts/test_scoreboard.py"""
import importlib.util, json, os, pathlib, unittest
from unittest import mock

HERE = pathlib.Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("scoreboard", HERE / "scoreboard.py")
sb = importlib.util.module_from_spec(spec)
spec.loader.exec_module(sb)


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

    def report(self, missed, candidates, skipped):
        return sb.replay_markdown("simee", "meta", self.LINTS, missed, set(), candidates, skipped)

    def test_nothing_missed_only_when_all_linted(self):
        text = self.report({}, 4, [])
        self.assertIn("Nothing was missed.", text)
        self.assertNotIn("### Skipped", text)

    def test_everything_skipped_is_not_nothing_missed(self):
        skipped = [{"commit": "b" * 40, "why": "nagz failed"}, {"commit": "c" * 40, "why": "no base for P's change"}]
        text = self.report({}, 2, skipped)
        self.assertNotIn("Nothing was missed", text)
        self.assertIn("Nothing was measured: 2 candidate commits, 2 skipped.", text)
        self.assertIn("- bbbbbbbbbbbb: nagz failed", text)
        self.assertIn("- cccccccccccc: no base for P's change", text)

    def test_some_skipped_is_not_nothing_missed(self):
        text = self.report({}, 3, [{"commit": "b" * 40, "why": "nagz failed"}])
        self.assertNotIn("Nothing was missed", text)
        self.assertIn("1 of 3 candidate commits weren't checked", text)
        self.assertIn("- bbbbbbbbbbbb: nagz failed", text)

    def test_no_candidate_is_not_nothing_missed(self):
        text = self.report({}, 0, [])
        self.assertNotIn("Nothing was missed", text)
        self.assertIn("Nothing was measured: 0 candidate commits", text)

    def test_a_backtick_in_a_line_keeps_the_span(self):
        m = [{"commit": "a" * 40, "file": "a.rs", "line": 1, "text": "x.push('`'); // `y`"}]
        self.assertIn("`` x.push('`'); // `y` ``", self.report({"clippy::a": m}, 1, []))
        self.assertEqual(sb.code_span("`a"), "`` `a ``")

    def test_most_missed_first(self):
        text = sb.replay_markdown("simee", "meta", self.LINTS, {"clippy::a": self.missed(1), "clippy::b": self.missed(2)}, set(), 1, [])
        self.assertLess(text.index("`clippy::b`: 2"), text.index("`clippy::a`: 1"))


if __name__ == "__main__":
    unittest.main()
