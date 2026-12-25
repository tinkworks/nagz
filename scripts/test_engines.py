#!/usr/bin/env python3
"""Tests of engines.py on a small clippy of its own: no download. Run: python3 -I scripts/test_engines.py"""
import contextlib, importlib.util, io, pathlib, tempfile, unittest

SPEC = importlib.util.spec_from_file_location("engines", pathlib.Path(__file__).with_name("engines.py"))
engines = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(engines)

DECLARED = "declare_clippy_lint! {\n    /// ### What it does\n    #[clippy::version = \"1.0.0\"]\n    pub STEP_ZERO,\n    correctness,\n    \"what\"\n}\n"
LINT = {"group": "correctness", "files": ["methods/step_zero.rs"], "asks": ["const"], "engine": ["const"]}


class Engines(unittest.TestCase):
    def differences(self, lints, files):
        with tempfile.TemporaryDirectory() as tmp:
            for name, text in files.items():
                path = pathlib.Path(tmp, name)
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(text)
            return list(engines.differences(lints, *engines.read(pathlib.Path(tmp))))

    def test_a_table_that_is_clippys_has_no_difference(self):
        files = {"methods/mod.rs": DECLARED, "methods/step_zero.rs": "ConstEvalCtxt::new(cx).eval(arg)"}
        self.assertEqual(self.differences({"step_zero": LINT}, files), [])

    def test_a_file_that_asks_needs_a_lint(self):
        files = {"methods/mod.rs": DECLARED, "methods/step_zero.rs": "ConstEvalCtxt::new(cx); cx.layout_of(ty)"}
        self.assertEqual(self.differences({"step_zero": LINT}, files), ["methods/step_zero.rs: asks for layout, and no lint of the table says so"])
        self.assertEqual(len(self.differences({}, files)), 2)

    def test_a_lint_needs_its_name_its_group_and_a_file_that_asks(self):
        files = {"methods/mod.rs": DECLARED.replace("correctness", "style"), "methods/step_zero.rs": "literal(arg)"}
        self.assertEqual(self.differences({"step_zero": LINT, "gone": LINT}, files), [
            "step_zero: the group is style, not correctness",
            "step_zero: nothing in methods/step_zero.rs asks for const",
            "gone: clippy has no such lint",
            "gone: nothing in methods/step_zero.rs asks for const",
        ])

    def test_a_helper_that_nobody_has_read_is_a_difference(self):
        asks = "pub fn {}(cx: &LateContext<'_>) -> bool {{\n    let body = cx.tcx.instance_mir(def);\n    body.is_some()\n}}\n"
        with tempfile.TemporaryDirectory() as tmp:
            text = asks.format("is_default_equivalent_call") + "fn next() {\n    0\n}\n" + asks.format("a_new_one")
            pathlib.Path(tmp, "lib.rs").write_text(text)
            wrong = list(engines.unknown_helpers(pathlib.Path(tmp)))
        self.assertEqual(wrong, ["lib.rs: `a_new_one` asks rustc (instance_mir(), and scripts/engines.py doesn't know it"])

    def test_what_is_no_checkout_of_the_tag_is_an_error(self):
        with tempfile.TemporaryDirectory() as tmp, contextlib.redirect_stderr(io.StringIO()) as err:
            self.assertEqual(engines.main([tmp]), 2)
            self.assertEqual(engines.main([]), 2)
        self.assertIn("not a checkout of rust-", err.getvalue())


if __name__ == "__main__":
    unittest.main()
