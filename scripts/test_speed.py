#!/usr/bin/env python3
"""Tests of scripts/speed.py's checks of the record and of the targets, and of how it asks perf-report (test_speed_verdicts.py asks the real one)."""
import importlib.util, json, pathlib, stat, tempfile, tomllib, unittest, unittest.mock

SPEC = importlib.util.spec_from_file_location("speed", pathlib.Path(__file__).with_name("speed.py"))
speed = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(speed)


class Raised(unittest.TestCase):
    def check(self, old, new, names):
        self.assertEqual([line.split(":")[0] for line in speed.raised({"a": old}, new, 100)], names)

    def test_a_rise_needs_a_new_reason(self):
        old = {"allocations": 50, "calls": 5, "lints": 1, "why": "it parses"}
        self.check(old, {"a": {"allocations": 51, "calls": 5, "lints": 1}}, ["a"])
        self.check(old, {"a": {"allocations": 51, "calls": 5, "lints": 1, "why": "it parses"}}, ["a"])
        self.check(old, {"a": {"allocations": 51, "calls": 5, "lints": 1, "why": "it parses twice"}}, [])

    def test_more_calls_need_a_reason(self):
        self.check({"allocations": 50, "calls": 100, "lints": 1}, {"a": {"allocations": 50, "calls": 103, "lints": 1}}, ["a"])

    def test_a_fall_and_the_same_need_none(self):
        self.check({"allocations": 50, "calls": 5, "lints": 1}, {"a": {"allocations": 50, "calls": 5, "lints": 1}}, [])
        self.check({"allocations": 50, "calls": 5, "lints": 1}, {"a": {"allocations": 9, "calls": 5, "lints": 1}}, [])

    def test_a_meter_s_new_lints_have_a_budget(self):
        self.check({"allocations": 50, "calls": 5, "lints": 1}, {"a": {"allocations": 250, "calls": 5, "lints": 3}}, [])
        self.check({"allocations": 50, "calls": 5, "lints": 1}, {"a": {"allocations": 251, "calls": 5, "lints": 3}}, ["a"])

    def test_the_lints_are_names_or_were_a_number(self):
        for old in (1, ["a"]):
            old = {"allocations": 50, "calls": 5, "lints": old}
            self.check(old, {"a": {"allocations": 250, "calls": 5, "lints": ["a", "b", "c"]}}, [])
            self.check(old, {"a": {"allocations": 251, "calls": 5, "lints": ["a", "b", "c"]}}, ["a"])

    def test_a_new_meter_is_the_rust_test_s_to_judge(self):
        self.check({"allocations": 50, "calls": 5, "lints": 1}, {"a": {"allocations": 50, "calls": 5, "lints": 1}, "b": {"allocations": 900, "calls": 5, "lints": 1}}, [])


class Targets(unittest.TestCase):
    WORKSPACE = {"peak_mb": 100, "targets": [{"run": "no cache", "seconds": 2, "measured_seconds": 0.5, "instructions": 10**9}]}

    def test_a_target_allows_what_was_measured_times_how_much_slower_it_may_be(self):
        self.assertEqual(speed.limit(self.WORKSPACE["targets"][0]), 4 * 10**9)

    def test_time_that_was_not_nagz_s_makes_no_room(self):
        # 0.5 s are left, at 10 G a second; at the speed of the whole run, most of which was git, it would be 1.5 G.
        self.assertEqual(speed.limit({"seconds": 1, "measured_seconds": 0.5, "instructions": 10**9, "per_second": 10**10}), 6 * 10**9)

    def test_at_the_target_is_met_and_over_it_is_not(self):
        for instructions, peak, over in [(4 * 10**9, 100, 0), (4 * 10**9 + 1, 100, 1), (4 * 10**9, 100.1, 1), (5 * 10**9, 101, 2)]:
            lines, found = speed.judge({"w": self.WORKSPACE}, {"w": ({"no cache": instructions}, peak)})
            self.assertEqual((len(found), len(lines)), (over, 4), found)

    def test_a_run_without_a_cache_is_its_parts_less_what_each_repeats(self):
        # Four files of 10, 20, 30 and 40, and 7 for finding all of them in the cache.
        self.assertEqual(speed.cold([10 + 7, 20 + 7, 30 + 7, 40 + 7], 7), 100 + 7)
        self.assertEqual(speed.cold([100], 0), 100)

    def test_each_file_is_in_one_part_and_the_parts_are_alike(self):
        sizes = {f"{i}.rs": i * i for i in range(101)}
        parts = speed.split(sizes, 4)
        self.assertEqual(sorted(f for part in parts for f in part), sorted(sizes))
        weights = [sum(sizes[f] for f in part) for part in parts]
        self.assertLess(max(weights) / min(weights), 1.05)

    def test_a_run_that_was_not_counted_is_no_number(self):
        good = "files=3 lints=2 cache_hits=1 findings=0\n==1== I refs:        1,234,567\n"
        for code, err, number in [(0, good, 1234567), (1, good, 1234567), (0, good.replace("files=3", "changed=3 base_files=9"), 1234567), (2, good, None), (4, good, None), (0, "files=3 cache_hits=1", None),
                                  (0, "==1== I refs: 12", None), (0, good.replace("files=3", "files=0"), None)]:
            with tempfile.TemporaryDirectory() as tmp, unittest.mock.patch.dict("os.environ", PATH=f"{tmp}:/usr/bin:/bin"):
                fake = pathlib.Path(tmp, "valgrind")
                fake.write_text(f"#!/bin/sh\ncat >&2 <<'END'\n{err}\nEND\nexit {code}\n")
                fake.chmod(fake.stat().st_mode | stat.S_IXUSR)
                if number:
                    self.assertEqual(speed.counted(["nagz"], lambda hits, files: (hits, files) == (1, 3)), number)
                    # The cache had something else than the run is for.
                    self.assertRaises(speed.Unmeasured, speed.counted, ["nagz"], lambda hits, files: hits == files)
                else:
                    self.assertRaises(speed.Unmeasured, speed.counted, ["nagz"], lambda *_: True)

    def test_the_owner_s_targets_are_the_ones_checked(self):
        """The targets of #68: a change to them is the owner's to make."""
        workspaces = tomllib.loads(speed.TARGETS.read_text())
        self.assertEqual({(name, t["run"]): t["seconds"] for name, w in workspaces.items() for t in w["targets"]},
                         {("large", "no cache"): 2, ("large", "cached"): 0.25, ("large", "one file changed"): 1, ("lock-rules", "no cache"): 0.1})
        self.assertEqual({name: w["peak_mb"] for name, w in workspaces.items()}, {"large": 256, "lock-rules": 32})


class Compared(unittest.TestCase):
    ROWS = [("small, cached", {"before": [{"wall": 10.5, "cpu": 3, "peak": 7}, {"wall": 11.5, "cpu": 5, "peak": 8}],
                               "after": [{"wall": 9.5, "cpu": 2, "peak": 6}, {"wall": 8.5, "cpu": 2, "peak": 5}]})]

    def fake(self, tmp, out, code):
        program = pathlib.Path(tmp, "perf-report")
        program.write_text(f"#!/bin/sh\ncat <<'END'\n{out}\nEND\nexit {code}\n")
        program.chmod(0o755)
        return str(program)

    def test_each_run_is_a_report(self):
        with tempfile.TemporaryDirectory() as tmp:
            files = speed.reports(self.ROWS, speed.machine(), pathlib.Path(tmp))
            self.assertEqual({name: len(of) for name, of in files.items()}, {"before": 2, "after": 2})
            second = json.loads(pathlib.Path(files["after"][1]).read_text())
        self.assertEqual(second["version"], 1)
        self.assertEqual([(m["name"], m["value"], m["unit"], m["better"]) for m in second["metrics"]],
                         [("small, cached: time", 8.5, "ms", "lower"), ("small, cached: peak memory", 5, "MB", "lower")])

    def test_the_peak_is_the_program_s_own_and_not_this_script_s(self):
        held = bytearray(64 << 20)  # Written, so it counts.
        held[::4096] = b"x" * len(held[::4096])
        text, numbers = speed.run(["/bin/sh", "-c", "echo out; exit 1"])
        self.assertEqual(text, b"out\n")
        self.assertLess(numbers["peak"], 16)
        self.assertRaises(SystemExit, speed.run, ["/bin/sh", "-c", "exit 2"])

    def test_no_answer_is_no_verdict(self):
        files = {"before": ["a"], "after": ["b"]}
        summary = "1 faster, 0 slower, 2 no real difference, {} can't tell, {} not compared"
        for out, code, unsure in [(summary.format(0, 0), 0, 0), (summary.format(3, 0), 0, 3), (summary.format(0, 1), 0, 1), (summary.format(0, 0), 2, None), ("", 0, None)]:
            with tempfile.TemporaryDirectory() as tmp:
                program = self.fake(tmp, out, code)
                if unsure is None:
                    self.assertRaises(speed.NoComparison, speed.compared, program, files)
                else:
                    self.assertEqual(speed.compared(program, files), (out, unsure))

    def test_a_perf_report_that_is_not_built_is_an_error(self):
        with tempfile.TemporaryDirectory() as tmp, unittest.mock.patch.dict("os.environ", PATH=f"{tmp}:/usr/bin:/bin"):
            cargo = pathlib.Path(tmp, "cargo")
            cargo.write_text("#!/bin/sh\nexit 101\n")
            cargo.chmod(0o755)
            self.assertRaises(speed.NoComparison, speed.perf_report, pathlib.Path(tmp))

    def test_more_runs_than_it_compares_are_refused_before_they_are_taken(self):
        for text in ("0", "21"):
            self.assertRaises(speed.argparse.ArgumentTypeError, speed.runs_of_each, text)
        self.assertEqual(speed.runs_of_each("20"), 20)


if __name__ == "__main__":
    unittest.main()
