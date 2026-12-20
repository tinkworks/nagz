#!/usr/bin/env python3
"""Tests of scoreboard.py's own logic: no clippy, no build, no network. Run: python3 -I scripts/test_scoreboard.py"""
import importlib.util, os, pathlib, unittest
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

    def test_nagz_binary_is_in_it(self):
        with mock.patch.dict(os.environ), mock.patch.object(sb, "target_directory", return_value=pathlib.Path("/elsewhere")), \
                mock.patch.object(sb.subprocess, "run") as run:
            os.environ.pop("NAGZ", None)
            self.assertEqual(sb.nagz_binary(), pathlib.Path("/elsewhere/debug/nagz"))
            self.assertEqual(run.call_args.args[0][:2], ["cargo", "build"])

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
        text = sb.replay_markdown("simee", "meta", self.LINTS, {"clippy::identity_op": self.missed(5)}, {"clippy::unwrap_used"})
        self.assertIn("- `clippy::identity_op`: 5 missed, not ported", text)
        self.assertIn("  - `src/m0.rs:1` at aaaaaaaaaaaa: `let x = y * 1; // 0`", text)
        self.assertIn("  - `src/m2.rs:3`", text)
        self.assertNotIn("src/m3.rs", text)
        self.assertIn("and 2 more, in the JSON", text)
        self.assertNotIn("`clippy::unwrap_used`: ", text.split("### Missed")[1])

    def test_says_when_nothing_was_missed(self):
        text = sb.replay_markdown("simee", "meta", self.LINTS, {}, set())
        self.assertIn("Nothing was missed.", text)

    def test_most_missed_first(self):
        text = sb.replay_markdown("simee", "meta", self.LINTS, {"clippy::a": self.missed(1), "clippy::b": self.missed(2)}, set())
        self.assertLess(text.index("`clippy::b`: 2"), text.index("`clippy::a`: 1"))


if __name__ == "__main__":
    unittest.main()
