# SPDX-License-Identifier: Apache-2.0
"""Prints which instances inside a module feed each other through their inputs
and outputs, for Graphviz. Names the other ports, which it does not follow.

Usage: python block_diagram.py FILE_LIST PATH_OF_THE_MODULE
"""

import sys
from collections import defaultdict

import verilox

if len(sys.argv) != 3:
    print(__doc__, file=sys.stderr)
    sys.exit(2)

file_list, path = sys.argv[1:]
design = verilox.compile(file_lists=[file_list])
if design.has_errors:
    sys.exit("\n".join(str(d) for d in design.diagnostics))
dataflow = design.dataflow()

blocks = [design.instance(child) for child in design.instance(path).children]
outputs = {
    f"{block.path}.{port.name}": (block.name, port.name)
    for block in blocks
    for port in block.ports
    if port.direction == "output"
}
edges = defaultdict(set)
for block in blocks:
    for port in block.ports:
        if port.direction == "input":
            for source in dataflow.fan_in(f"{block.path}.{port.name}", stop=list(outputs)):
                if source in outputs:
                    name, output = outputs[source]
                    edges[name, block.name].add(output)
        elif port.direction != "output":
            print(f"not followed: {port.direction} {block.path}.{port.name}", file=sys.stderr)

print("digraph {\n  rankdir=LR;\n  node [shape=box];")
for (source, target), ports in sorted(edges.items()):
    print(f'  "{source}" -> "{target}" [label="{", ".join(sorted(ports))}"];')
print("}")
