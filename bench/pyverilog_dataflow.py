# SPDX-License-Identifier: Apache-2.0
"""Pyverilog baseline: parse + dataflow analysis + optimization.
Usage: pyverilog_dataflow.py <file.v> <top> [library.v ...]"""
import sys

from pyverilog.dataflow.dataflow_analyzer import VerilogDataflowAnalyzer
from pyverilog.dataflow.optimizer import VerilogDataflowOptimizer

path, top, libraries = sys.argv[1], sys.argv[2], sys.argv[3:]
analyzer = VerilogDataflowAnalyzer([path, *libraries], top, noreorder=False, nobind=False)
analyzer.generate()
opt = VerilogDataflowOptimizer(analyzer.getTerms(), analyzer.getBinddict())
opt.resolveConstant()
print(len(analyzer.getBinddict()), "bindings", file=sys.stderr)
