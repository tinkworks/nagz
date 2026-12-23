#!/usr/bin/env python3
"""Tests of what proofs.sh leaves in target/, with stand-ins for Aeneas: no download, no build. Run: python3 -I scripts/test_proofs.py"""
import os, pathlib, shutil, subprocess, tempfile, unittest

REPO = pathlib.Path(__file__).resolve().parent.parent
TAG = "Signature: 8a477f597d28d172789f06886806bc55"  # https://bford.info/cachedir/


def check(root):
    """Runs `proofs.sh check` in a copy of what it reads, where the translation is what is committed."""
    for name in ("scripts/proofs.sh", "src/levels.rs", "proofs/levels/Levels.lean", "proofs/levels/levels.rs.sha256"):
        (root / name).parent.mkdir(parents=True, exist_ok=True)
        shutil.copy(REPO / name, root / name)
    tools = root / "aeneas"
    tools.mkdir()
    for name, body in (("charon", "exit 0"), ("aeneas", "cp proofs/levels/Levels.lean target/proofs/")):
        (tools / name).write_text(f"#!/bin/sh\n{body}\n")
        (tools / name).chmod(0o755)
    env = {**os.environ, "AENEAS_DIR": str(tools)}
    return subprocess.run(["bash", root / "scripts/proofs.sh", "check"], env=env, capture_output=True, text=True, timeout=60)


class Target(unittest.TestCase):
    def test_a_target_that_the_script_makes_is_tagged_as_a_cache(self):
        with tempfile.TemporaryDirectory() as d:
            done = check(pathlib.Path(d))
            self.assertEqual(done.returncode, 0, done.stderr)
            self.assertTrue((pathlib.Path(d) / "target/CACHEDIR.TAG").read_text().startswith(TAG))

    def test_the_tag_that_cargo_wrote_stays(self):
        with tempfile.TemporaryDirectory() as d:
            tag = pathlib.Path(d) / "target/CACHEDIR.TAG"
            tag.parent.mkdir()
            tag.write_text(TAG + "\n# cargo's\n")
            self.assertEqual(check(pathlib.Path(d)).returncode, 0)
            self.assertEqual(tag.read_text(), TAG + "\n# cargo's\n")


if __name__ == "__main__":
    unittest.main()
