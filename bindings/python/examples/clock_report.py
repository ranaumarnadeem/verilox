# SPDX-License-Identifier: Apache-2.0
"""Prints the clock domains of a design, the registers without a reset and the
crossings between the domains, the unprotected ones first.

Usage: python clock_report.py FILE...
"""

import sys

import verilox

if len(sys.argv) < 2:
    print(__doc__, file=sys.stderr)
    sys.exit(2)

FIRST = {"none": 0, "skewed": 1, "enable": 2}

design = verilox.compile(sys.argv[1:])
if design.has_errors:
    sys.exit("\n".join(str(d) for d in design.diagnostics))
dataflow = design.dataflow()

print("Clock domains")
for domain in dataflow.clock_domains():
    print(f"  {', '.join(domain.clocks)}: {len(domain.registers)} registers")

print("Registers without a reset")
for register in dataflow.registers():
    if not (register.async_reset or register.sync_reset):
        print(f"  {register.signal}")

print("Crossings")
crossings = dataflow.clock_crossings()
for crossing in sorted(crossings, key=lambda c: FIRST.get(c.protection, 3)):
    source, target = ", ".join(crossing.source), ", ".join(crossing.target)
    print(f"  {crossing.protection}: {source} -> {target} ({crossing.kind})")
