# SPDX-License-Identifier: Apache-2.0
"""Prints the logic in front of a signal as a graph for Graphviz, bit by bit,
back to the inputs and registers (boxes) where it starts.

Usage: python cone_dot.py SIGNAL FILE...
"""

import sys

import verilox

if len(sys.argv) < 3:
    print(__doc__, file=sys.stderr)
    sys.exit(2)

target, *files = sys.argv[1:]
design = verilox.compile(files)
if design.has_errors:
    sys.exit("\n".join(str(d) for d in design.diagnostics))
dataflow = design.dataflow()

starts = set(dataflow.fan_in(target))
# A signal can be a register in some bits and logic in others, so the logic of
# a signal with a start in it is not a step of its own.
steps = [s.path for i in design.instances() for s in i.signals if s.path not in starts]
boxes, seen, waiting, edges = set(), {target}, [target], []
while waiting:
    bits = waiting.pop()
    for read in sorted(dataflow.fan_in(bits, bits=True, stop=steps)):
        edges.append((read, bits))
        if all(driver.path in starts for driver in dataflow.drivers(read)):
            boxes.add(read)
        elif read not in seen:
            seen.add(read)
            waiting.append(read)

print("digraph {\n  rankdir=LR;")
for start in sorted(boxes):
    print(f'  "{start}" [shape=box];')
for read, bits in edges:
    print(f'  "{read}" -> "{bits}";')
print("}")
