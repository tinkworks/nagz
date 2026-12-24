#!/usr/bin/env python3
"""Tests of proofs.sh, with stand-ins for Aeneas and Lean: no download, no build. Run: python3 -I scripts/test_proofs.py"""
import os, pathlib, shutil, subprocess, tempfile, unittest

REPO = pathlib.Path(__file__).resolve().parent.parent
PROOFS = ("Levels.lean", "Proofs.lean", "levels.rs.sha256", "lean.sha256")
TAG = "Signature: 8a477f597d28d172789f06886806bc55"  # https://bford.info/cachedir/


def tool(path, body):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(f"#!/bin/sh\n{body}\n")
    path.chmod(0o755)


def run(root, mode="check", lean="exit 0", edit=None):
    """Runs `proofs.sh` in a copy of what it reads, where the translation is what is committed. `lean` is what Lean does with the
    proofs, and `edit` a file to change first."""
    for name in ("scripts/proofs.sh", "src/levels.rs", *(f"proofs/levels/{n}" for n in PROOFS)):
        (root / name).parent.mkdir(parents=True, exist_ok=True)
        shutil.copy(REPO / name, root / name)
    shutil.copy(REPO / "proofs/levels/Levels.lean", root / "translated.lean")
    if edit:
        with open(root / edit, "a") as f:
            f.write("-- edited\n")
    tools = root / "aeneas"
    tool(tools / "charon", "exit 0")
    tool(tools / "aeneas", "cp translated.lean target/proofs/Levels.lean")
    for name in ("Aeneas", "AeneasMeta"):
        (tools / "backends/lean" / name).mkdir(parents=True)
    (tools / "backends/lean/Aeneas/Std.lean").write_text("public import Mathlib.Data.BitVec\n")
    tool(root / "bin/lake", 'echo "$@" >>"$(dirname "$0")/../lake.txt"')
    tool(root / "bin/lean", lean)
    env = {**os.environ, "AENEAS_DIR": str(tools), "PATH": f"{root / 'bin'}:{os.environ['PATH']}"}
    return subprocess.run(["bash", root / "scripts/proofs.sh", mode], env=env, capture_output=True, text=True, timeout=60)


class Target(unittest.TestCase):
    def test_a_target_that_the_script_makes_is_tagged_as_a_cache(self):
        with tempfile.TemporaryDirectory() as d:
            done = run(pathlib.Path(d))
            self.assertEqual(done.returncode, 0, done.stderr)
            self.assertTrue((pathlib.Path(d) / "target/CACHEDIR.TAG").read_text().startswith(TAG))

    def test_the_tag_that_cargo_wrote_stays(self):
        with tempfile.TemporaryDirectory() as d:
            tag = pathlib.Path(d) / "target/CACHEDIR.TAG"
            tag.parent.mkdir()
            tag.write_text(TAG + "\n# cargo's\n")
            self.assertEqual(run(pathlib.Path(d)).returncode, 0)
            self.assertEqual(tag.read_text(), TAG + "\n# cargo's\n")


class Proofs(unittest.TestCase):
    def setUp(self):
        d = tempfile.TemporaryDirectory()
        self.addCleanup(d.cleanup)
        self.root = pathlib.Path(d.name)

    def sums(self):
        return (self.root / "proofs/levels/lean.sha256").read_text()

    def test_only_what_aeneas_imports_of_mathlib_is_fetched(self):
        self.assertEqual(run(self.root).returncode, 0)
        self.assertIn("exe cache get Mathlib.Data.BitVec\n", (self.root / "lake.txt").read_text())

    def test_a_proof_that_lean_refuses_fails_and_an_update_writes_nothing(self):
        for mode in ("check", "update"):
            with self.subTest(mode), tempfile.TemporaryDirectory() as d:
                self.root = pathlib.Path(d)
                done = run(self.root, mode, lean="exit 1", edit="proofs/levels/Proofs.lean")
                self.assertEqual(done.returncode, 1)
                self.assertIn("Lean refuses", done.stderr)
                self.assertEqual(self.sums(), (REPO / "proofs/levels/lean.sha256").read_text())

    def test_an_edited_proof_is_stale_until_an_update(self):
        done = run(self.root, edit="proofs/levels/Proofs.lean")
        self.assertEqual(done.returncode, 1)
        self.assertIn("lean.sha256", done.stderr)
        shutil.rmtree(self.root / "aeneas")
        self.assertEqual(run(self.root, "update", edit="proofs/levels/Proofs.lean").returncode, 0)
        self.assertNotEqual(self.sums(), (REPO / "proofs/levels/lean.sha256").read_text())

    def test_an_edited_translation_is_stale(self):
        done = run(self.root, edit="proofs/levels/Levels.lean")
        self.assertEqual(done.returncode, 1)
        self.assertIn("is stale", done.stderr)


if __name__ == "__main__":
    unittest.main()
