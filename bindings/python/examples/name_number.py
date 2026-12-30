# SPDX-License-Identifier: Apache-2.0
"""Gives a number in a module a name: declares a constant before the first
signal of the module and puts its name wherever the number is. Saves the files
when the logic stays the same.

Usage: python name_number.py FILE_LIST MODULE NUMBER NAME
"""

import os
import sys

import verilox

if len(sys.argv) != 5:
    print(__doc__, file=sys.stderr)
    sys.exit(2)

file_list, name, number, constant = sys.argv[1:]
design = verilox.compile(file_lists=[file_list])
modules = [m for root in design.syntax() for m in root.walk("ModuleDecl") if m.name == name]
if not modules or not modules[0].child("DataDecl"):
    sys.exit(f"no module '{name}' that declares signals")
first = modules[0].child("DataDecl")
rewriter = verilox.Rewriter(design)
try:
    rewriter.replace(first, f"localparam {constant} = {number};\n{first.text}")
    for literal in modules[0].walk("LiteralExpr"):
        if literal.text == number:
            rewriter.replace(literal, constant)
    texts = dict(rewriter.finish())
except ValueError as error:
    sys.exit(f"not changed: {error}")

result = verilox.compile(file_lists=[file_list], texts=texts)
if result.has_errors:
    sys.exit("\n".join(["not saved:", *(str(d) for d in result.diagnostics)]))
if result.emit_rtlil().text != design.emit_rtlil().text:
    sys.exit("not saved: the logic is not the same")
for path, text in texts.items():
    with open(path, "w", encoding="utf-8", newline="") as file:
        file.write(text)
    print("changed", os.path.basename(path))
