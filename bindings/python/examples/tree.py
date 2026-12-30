# SPDX-License-Identifier: Apache-2.0
"""Prints the instances of a design as a tree, with their parameters.

Usage: python tree.py FILE_LIST...
"""

import sys

import verilox

if len(sys.argv) < 2:
    print(__doc__, file=sys.stderr)
    sys.exit(2)


def show(design, path, depth=0):
    instance = design.instance(path)
    parameters = "".join(f" {name}={value}" for name, value in instance.parameters.items())
    print("  " * depth + f"{instance.name}: {instance.definition}{parameters}")
    for child in instance.children:
        show(design, child, depth + 1)


design = verilox.compile(file_lists=sys.argv[1:])
if design.has_errors:
    sys.exit("\n".join(str(d) for d in design.diagnostics))
for top in design.tops:
    show(design, top)
