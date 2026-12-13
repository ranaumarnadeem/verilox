# SPDX-License-Identifier: Apache-2.0
"""Pyverilog baseline: parse only. Usage: pyverilog_parse.py <file.v>"""
import sys

from pyverilog.vparser.parser import parse

ast, _ = parse([sys.argv[1]], debug=False)
print(len(ast.description.definitions), "definitions", file=sys.stderr)
