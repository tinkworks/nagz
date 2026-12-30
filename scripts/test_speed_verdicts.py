#!/usr/bin/env python3
"""Tests of `scripts/speed.py table` with the perf-report that it pins, which this builds: from the runs of two programs to its verdicts."""
import contextlib, importlib.util, io, pathlib, subprocess, tempfile, unittest, unittest.mock

SPEC = importlib.util.spec_from_file_location("speed", pathlib.Path(__file__).with_name("speed.py"))
speed = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(speed)
RUNS = [f"{size} (1 files), {what}: {metric}" for size in ("large", "small")
        for what in ("no cache, 2 threads", "no cache, 1 thread", "cached, 2 threads", "one file changed, 2 threads") for metric in ("time", "peak memory")]


class Verdicts(unittest.TestCase):
    def table(self, reps, after=0.5, finding="same"):
        """The table of two programs whose runs take 100 ms and `after` of it: exit code, its verdict by metric, standard error."""
        def run(command):
            nagz = command[0]
            self.taken += 1
            time = 100 * (after if nagz == "after" else 1) + self.taken % 7 / 10
            return finding if nagz == "after" else "same", {"wall": time, "cpu": time, "peak": 20 + self.taken % 3 / 100, "instructions": 1}

        self.taken = 0
        out, err = io.StringIO(), io.StringIO()
        with tempfile.TemporaryDirectory() as tmp:
            source = pathlib.Path(tmp, "source")
            source.mkdir()
            (source / "a.rs").write_text("// A file.\n" * 100)
            for command in (["init", "-q"], ["add", "."], ["-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-q", "-m", "a"]):
                subprocess.run(["git", "-C", str(source), *command], check=True)
            args = speed.argparse.Namespace(before="before", after="after", large=str(source), small=str(source), reps=reps, threads=2, default=True, out=str(pathlib.Path(tmp, "reports")))
            with unittest.mock.patch.object(speed, "run", run), contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
                code = speed.table(args)
            self.assertEqual(len(list(pathlib.Path(args.out).glob("*.json"))), 2 * reps)
        said = {name: next((line.split(": ")[2].split(" (")[0] for line in out.getvalue().splitlines() if line.startswith(f"{name}: ")), None) for name in RUNS}
        return code, said, err.getvalue()

    def test_each_run_and_metric_has_a_verdict(self):
        for after, verdict in [(0.5, "FASTER"), (1, "NO REAL DIFFERENCE"), (1.5, "SLOWER")]:
            code, said, _ = self.table(10, after)
            self.assertEqual(said, {name: verdict if name.endswith("time") else "NO REAL DIFFERENCE" for name in RUNS})
            self.assertEqual(code, 0)

    def test_too_few_runs_are_no_pass_however_large_the_difference(self):
        code, said, err = self.table(3, 0.1)
        self.assertEqual(said, dict.fromkeys(RUNS, "CAN'T TELL"))
        self.assertEqual(code, 3)
        self.assertIn("no pass", err)

    def test_different_findings_are_an_error_whatever_the_times(self):
        self.assertEqual(self.table(10, 0.5, "other")[0], 1)


if __name__ == "__main__":
    unittest.main()
