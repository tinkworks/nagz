#!/usr/bin/env python3
"""Tests of cold.py without either tool: no download, no build. Run: python3 -I scripts/test_cold.py"""
import importlib.util, os, pathlib, subprocess, sys, unittest

SPEC = importlib.util.spec_from_file_location("cold", pathlib.Path(__file__).with_name("cold.py"))
cold = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(cold)

HOLDS = "import sys, time; held = bytearray(b'x') * (64 << 20); "


class Cold(unittest.TestCase):
    def test_both_tools_lines_are_the_same_findings(self):
        nagz = "./src/a.rs:3:5: warning: used `unwrap()` on an `Option` value\nCargo.toml:1:1: warning: something else\n"
        clippy = "    Checking a v0.1.0\ntests/../src/a.rs:3:5: warning: used `unwrap()` on an `Option` value\nsrc/a.rs:9:1: warning: unused import\n"
        self.assertEqual(cold.findings(nagz), cold.findings(clippy))
        self.assertEqual(cold.findings(nagz), {("src/a.rs:3:5", "used `unwrap()` on an `Option` value")})

    @unittest.skipUnless(os.path.isdir("/proc/self"), "Linux's /proc")
    def test_what_a_child_holds_counts(self):
        child = HOLDS + "time.sleep(0.6)"
        _, peak, code, _, _ = cold.run([sys.executable, "-c", f"import subprocess, sys; subprocess.run([sys.executable, '-c', {child!r}])"], None, None)
        self.assertEqual(code, 0)
        self.assertGreater(peak, 64 << 20)

    @unittest.skipUnless(os.path.isdir("/proc/self"), "Linux's /proc")
    def test_what_ends_has_nothing(self):
        done = subprocess.Popen([sys.executable, "-c", ""])
        done.wait()
        self.assertEqual(cold.resident(done.pid), 0)


if __name__ == "__main__":
    unittest.main()
