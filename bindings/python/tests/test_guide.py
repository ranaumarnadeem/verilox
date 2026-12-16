# SPDX-License-Identifier: Apache-2.0
"""Runs the Python examples of the guide's Pyverilog chapter and of the
READMEs, those of one file in order and in one namespace, on a state machine
fixture copied to top.sv."""

import contextlib
import io
import os
import re
import shutil
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
DESIGN = ROOT / "tests" / "fixtures" / "dataflow" / "fsm_two_process.sv"


def run_examples(path, at_least):
    text = (ROOT / path).read_text(encoding="utf-8")
    blocks = re.findall(r"```python\n(.*?)```", text, re.S)
    if len(blocks) < at_least:
        raise AssertionError(f"{path} has {len(blocks)} Python examples")
    cwd = os.getcwd()
    with tempfile.TemporaryDirectory() as tmp:
        shutil.copy(DESIGN, Path(tmp) / "top.sv")
        os.chdir(tmp)
        try:
            out = io.StringIO()
            scope = {}
            with contextlib.redirect_stdout(out):
                for block in blocks:
                    exec(compile(block, path, "exec"), scope)
        finally:
            os.chdir(cwd)
    return out.getvalue()


class Guide(unittest.TestCase):
    def test_pyverilog_chapter(self):
        text = run_examples("docs/src/pyverilog.md", 4)
        self.assertIn("top.next [2] comb:", text)
        self.assertNotIn("top.clk [1]", text)
        self.assertIn("top.state: IDLE -> RUN when top.start", text)
        self.assertIn("top.state: WAIT -> IDLE when always", text)
        self.assertIn("module top: 5 ports", text)
        self.assertIn("  top.next = ", text)
        self.assertIn("module top", text)
        self.assertIn("  output logic busy,\n  output logic idle\n);", text)
        self.assertIn("    state_next = state;", text)
        self.assertIn("    else state <= state_next;", text)
        self.assertIn("  assign idle = state == IDLE;\nendmodule", text)

    def test_readme(self):
        text = run_examples("README.md", 1)
        self.assertIn("top top {}", text)
        self.assertIn("top.busy = ", text)
        self.assertIn("top.state is clocked by top.clk", text)
        self.assertIn("top.state has the states IDLE, RUN, WAIT", text)

    def test_python_readme(self):
        text = run_examples("bindings/python/README.md", 6)
        self.assertIn("  state top.state_t 2", text)
        self.assertIn("top.sv:24:10 top.busy = ", text)
        self.assertIn("reads ['top.state']", text)
        self.assertIn("top.state RUN -> WAIT ['top.done']", text)
        self.assertIn("module top", text)


if __name__ == "__main__":
    unittest.main()
