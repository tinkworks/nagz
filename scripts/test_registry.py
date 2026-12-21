#!/usr/bin/env python3
"""Tests of registry.py's own logic: no clippy, no build, no network. Run: python3 -I scripts/test_registry.py"""
import importlib.util, pathlib, tempfile, unittest

HERE = pathlib.Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("registry", HERE / "registry.py")
reg = importlib.util.module_from_spec(spec)
spec.loader.exec_module(reg)


def causes(text, line, name="src/lib.rs", others=()):
    """What `guards` says of line `line` (1-based) of a crate whose `name` file is `text`."""
    with tempfile.TemporaryDirectory() as d:
        root = pathlib.Path(d)
        for path, body in [(name, text), *others]:
            (root / path).parent.mkdir(parents=True, exist_ok=True)
            (root / path).write_text(body)
        return reg.guards(root, name, line)


class Guards(unittest.TestCase):
    def test_code_nothing_gates_has_no_cause(self):
        self.assertEqual(causes("fn f() {\n    g();\n}\n", 2), set())

    def test_a_cfg_on_the_function_or_an_impl_around_it(self):
        self.assertEqual(causes('#[cfg(windows)]\nfn f() {\n    g();\n}\n', 3), {"cfg"})
        self.assertEqual(causes('#[cfg(feature = "a")]\nimpl S {\n    fn f(\n        a: u8,\n    ) {\n        g();\n    }\n}\n', 6), {"cfg"})

    def test_a_cfg_over_several_lines_with_nested_parentheses(self):
        text = '#[cfg(all(\n    feature = "all",\n    not(any(target_os = "a", target_os = "b"))\n))]\npub fn f() {\n    g();\n}\n'
        self.assertEqual(causes(text, 6), {"cfg"})

    def test_a_cfg_on_a_block_and_cfg_test_modules(self):
        self.assertEqual(causes('fn f() {\n    #[cfg(unix)]\n    {\n        g();\n    }\n}\n', 4), {"cfg"})
        self.assertEqual(causes("#[cfg(test)]\nmod t {\n    fn f() {\n        g();\n    }\n}\n", 4), {"test"})

    def test_a_cfg_on_the_mod_that_loads_the_file_or_on_a_field_of_the_struct(self):
        self.assertEqual(causes("fn f() {\n    g();\n}\n", 2, "src/a.rs", [("src/lib.rs", "#[cfg(windows)]\nmod a;\n")]), {"cfg"})
        self.assertEqual(causes('struct S {\n    #[cfg(feature = "a")]\n    x: bool,\n}\n', 1), {"cfg"})

    def test_an_impl_for_a_type_on_the_next_line(self):
        text = '#[cfg(feature = "a")]\nimpl<const N: usize> T\n    for S\n{\n    fn f() {\n        g();\n    }\n}\n'
        self.assertEqual(causes(text, 6), {"cfg"})

    def test_the_cfg_of_a_sibling_gates_nothing(self):
        self.assertEqual(causes("#[cfg(windows)]\nfn a() {}\nfn f() {\n    g();\n}\n", 4), set())


if __name__ == "__main__":
    unittest.main()
