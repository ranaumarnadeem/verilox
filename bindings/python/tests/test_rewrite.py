# SPDX-License-Identifier: Apache-2.0
"""Source rewriting from Python: edits come back as text, and a refused edit
raises ValueError and records nothing."""

import tempfile
import unittest
from pathlib import Path

import verilox

CHILD = """\
module child (
  input  logic a, // data
  output logic y
);
  assign y = a;
endmodule
"""

TOP = """\
module top (input logic p, output logic q);
  child u (.a(p), .y(q));
endmodule
"""


class Rewrite(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        root = Path(self.dir.name)
        (root / "child.sv").write_text(CHILD, newline="\n")
        (root / "top.sv").write_text(TOP, newline="\n")
        self.design = verilox.compile([str(root / "child.sv"), str(root / "top.sv")])

    def tearDown(self):
        self.dir.cleanup()

    def test_rename_port_edits_both_files(self):
        r = verilox.Rewriter(self.design)
        r.rename("child", "a", "din")
        files = {Path(p).name: text for p, text in r.finish()}
        self.assertEqual(
            files["child.sv"], CHILD.replace("logic a,", "logic din,").replace("y = a", "y = din")
        )
        self.assertEqual(files["top.sv"], TOP.replace(".a(p)", ".din(p)"))
        self.assertEqual(r.finish(), [])

    def test_add_remove_and_insert(self):
        r = verilox.Rewriter(self.design)
        r.add_port("child", "input", "logic [3:0]", "b")
        r.remove_port("child", "y")
        r.insert("child", "logic t;")
        files = dict(r.finish())
        (child,) = [t for p, t in files.items() if p.endswith("child.sv")]
        self.assertEqual(
            child,
            "module child (\n  input  logic a, // data\n  input logic [3:0] b\n);\n"
            "  assign y = a;\n  logic t;\nendmodule\n",
        )

    def test_crlf_file_keeps_its_line_endings(self):
        path = Path(self.dir.name) / "child.sv"
        path.write_text(CHILD, newline="\r\n")
        r = verilox.Rewriter(verilox.compile([str(path)]))
        r.insert("child", "logic t;")
        for p, text in r.finish():
            Path(p).write_text(text, newline="")
        expected = CHILD.replace("endmodule", "  logic t;\nendmodule")
        self.assertEqual(path.read_bytes(), expected.replace("\n", "\r\n").encode())

    def test_refused_edits_raise_value_error(self):
        r = verilox.Rewriter(self.design)
        with self.assertRaisesRegex(ValueError, "module 'nope' is not defined"):
            r.rename("nope", "a", "b")
        with self.assertRaisesRegex(ValueError, "not a valid identifier"):
            r.rename("child", "a", "2x")
        with self.assertRaisesRegex(ValueError, "unknown port direction"):
            r.add_port("child", "sideways", "", "b")
        self.assertEqual(r.finish(), [])


if __name__ == "__main__":
    unittest.main()
