# SPDX-License-Identifier: Apache-2.0
"""Renames a signal, port or parameter of a module with everything that refers
to it, and saves the files when the result has no errors and the same instances.

Usage: python rename.py FILE_LIST MODULE OLD NEW
"""

import os
import sys

import verilox

if len(sys.argv) != 5:
    print(__doc__, file=sys.stderr)
    sys.exit(2)


def outline(design):
    return [
        (instance.path, instance.definition, list(instance.parameters.values()))
        for instance in design.instances()
    ]


file_list, module, old, new = sys.argv[1:]
design = verilox.compile(file_lists=[file_list])
rewriter = verilox.Rewriter(design)
try:
    rewriter.rename(module, old, new)
except ValueError as error:
    sys.exit(f"not renamed: {error}")
texts = dict(rewriter.finish())

result = verilox.compile(file_lists=[file_list], texts=texts)
if result.has_errors:
    sys.exit("\n".join(["not saved:", *(str(d) for d in result.diagnostics)]))
if outline(result) != outline(design):
    sys.exit("not saved: the design has other instances")
for path, text in texts.items():
    with open(path, "w", encoding="utf-8", newline="") as file:
        file.write(text)
    print("changed", os.path.basename(path))
