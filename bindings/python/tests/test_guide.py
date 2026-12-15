# SPDX-License-Identifier: Apache-2.0
"""Runs the Python examples of the Pyverilog chapter of the guide, in order
and in one namespace, on a state machine fixture copied to top.sv."""

import contextlib
import io
import os
import re
import shutil
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
GUIDE = ROOT / "docs" / "src" / "pyverilog.md"
DESIGN = ROOT / "tests" / "fixtures" / "dataflow" / "fsm_two_process.sv"


class Guide(unittest.TestCase):
    def test_python_examples_run(self):
        guide = GUIDE.read_text(encoding="utf-8")
        blocks = re.findall(r"```python\n(.*?)```", guide, re.S)
        self.assertGreaterEqual(len(blocks), 4)
        cwd = os.getcwd()
        with tempfile.TemporaryDirectory() as tmp:
            shutil.copy(DESIGN, Path(tmp) / "top.sv")
            os.chdir(tmp)
            try:
                out = io.StringIO()
                scope = {}
                with contextlib.redirect_stdout(out):
                    for block in blocks:
                        exec(compile(block, str(GUIDE), "exec"), scope)
            finally:
                os.chdir(cwd)
        text = out.getvalue()
        self.assertIn("top.next [2] comb:", text)
        self.assertNotIn("top.clk [1]", text)
        self.assertIn("top.state: IDLE -> RUN when top.start", text)
        self.assertIn("top.state: WAIT -> IDLE when always", text)
        self.assertIn("module top", text)
        self.assertIn("  output logic busy,\n  output logic idle\n);", text)
        self.assertIn("    state_next = state;", text)
        self.assertIn("    else state <= state_next;", text)
        self.assertIn("  assign idle = state == IDLE;\nendmodule", text)


if __name__ == "__main__":
    unittest.main()
