#!/usr/bin/env python3
"""Tests of scripts/speed.py's check of the record."""
import importlib.util, pathlib, unittest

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


if __name__ == "__main__":
    unittest.main()
