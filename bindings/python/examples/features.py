# SPDX-License-Identifier: Apache-2.0
"""Prints a table of numbers for each register: its bits, the operators and
the levels of logic in front of it, and how many signals it depends on and
reaches.

Usage: python features.py FILE...
"""

import csv
import sys

import verilox

if len(sys.argv) < 2:
    print(__doc__, file=sys.stderr)
    sys.exit(2)

LOGIC = {"operator", "call", "conditional", "select", "element"}


def measure(dataflow, value):
    """The number of operators in the logic of a value, and how many of them a
    signal passes one after the other. Values share parts and can nest deeper
    than Python calls, so this keeps a table and a list instead of calling
    itself."""
    level = {}
    waiting = [value]
    while waiting:
        part = waiting[-1]
        level.setdefault(part, 0)
        inside = part.operands
        if part.signal:
            drivers = dataflow.drivers(part.signal)
            inside += [d.expr for d in drivers if d.kind == "comb" and d.origin != "input"]
        missing = [i for i in inside if i not in level]
        if missing:
            waiting += missing
        else:
            waiting.pop()
            level[part] = max((level[i] for i in inside), default=0) + (part.kind in LOGIC)
    return sum(part.kind in LOGIC for part in level), level[value]


design = verilox.compile(sys.argv[1:])
if design.has_errors:
    sys.exit("\n".join(str(d) for d in design.diagnostics))
dataflow = design.dataflow()
table = csv.writer(sys.stdout, lineterminator="\n")
table.writerow(["register", "bits", "operators", "levels", "fan-in", "fan-out"])
for register in dataflow.registers():
    name = register.signal
    fan_in = dataflow.fan_in(name)
    fan_out = dataflow.fan_out(name)
    operators, levels = measure(dataflow, register.next_expr)
    table.writerow([name, register.width, operators, levels, len(fan_in), len(fan_out)])
