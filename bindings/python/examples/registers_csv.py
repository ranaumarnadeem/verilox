# SPDX-License-Identifier: Apache-2.0
"""Prints a table of all registers with their clocks, resets and enables.

Usage: python registers_csv.py FILE...
"""

import csv
import sys

import verilox

if len(sys.argv) < 2:
    print(__doc__, file=sys.stderr)
    sys.exit(2)

design = verilox.compile(sys.argv[1:])
if design.has_errors:
    sys.exit("\n".join(str(d) for d in design.diagnostics))
table = csv.writer(sys.stdout, lineterminator="\n")
table.writerow(["register", "bits", "clock", "edge", "reset", "reset value", "enables"])
for register in design.dataflow().registers():
    resets = [register.async_reset, *register.other_resets, register.sync_reset]
    conditions = "; ".join(reset[0] for reset in resets if reset)
    values = "; ".join(reset[1] for reset in resets if reset)
    enables = " && ".join(register.enables)
    clock = [register.clock, register.edge]
    table.writerow([register.signal, register.width, *clock, conditions, values, enables])
