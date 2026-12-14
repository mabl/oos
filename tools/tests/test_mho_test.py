# SPDX-License-Identifier: GPL-2.0-or-later

"""Offline tests of tools/mho-test.py. No scope."""
import ast
from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parents[2]


class Names(unittest.TestCase):
    # Break it catches: a local of a function named like a function of the module (a local `steps` in main made the
    # default run's `steps(...)` fail with UnboundLocalError before its first step, mho-dev-98, issue #4).
    def test_no_function_assigns_a_name_of_a_module_function(self):
        tree = ast.parse((ROOT / "tools/mho-test.py").read_text())
        module = {n.name for n in tree.body if isinstance(n, (ast.FunctionDef, ast.ClassDef))}
        for fn in (n for n in ast.walk(tree) if isinstance(n, ast.FunctionDef)):
            stored = {x.id for x in ast.walk(fn) if isinstance(x, ast.Name) and isinstance(x.ctx, ast.Store)}
            self.assertFalse(stored & module, f"{fn.name} assigns {stored & module}")


if __name__ == "__main__":
    unittest.main()
