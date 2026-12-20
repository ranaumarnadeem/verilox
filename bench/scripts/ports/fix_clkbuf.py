# SPDX-License-Identifier: Apache-2.0
"""Output of gandalf's netlist/fix_clkbuf.py (MIT), from verilox: the clock
tree of a gate-level netlist as a DOT graph, undriven clock nets on stdout.
Usage: fix_clkbuf.py <netlist.v> <cell library directory> <out.dot>"""
import sys
from pathlib import Path

import verilox

netlist, cells, target = sys.argv[1:]
design = verilox.compile([netlist], libraries=sorted(Path(cells).glob("*.v")))
(top,) = design.tops
flow = design.dataflow()
prefix = f"{top}."

net_of = {
    d.value: d.signal.removeprefix(prefix)
    for s in design.instance(top).signals
    for d in flow.drivers(s.path)
    if d.origin == "connection"
}
loads, buffers = {}, {}
for inst in design.instances():
    if inst.parent != top:
        continue
    buffer = "clkbuf" in inst.definition
    pin = "A" if buffer else "CLK"
    if any(p.name == pin for p in inst.ports):
        for d in flow.drivers(f"{inst.path}.{pin}"):
            loads.setdefault(d.value.removeprefix(prefix), []).append(inst.name)
    if buffer and f"{inst.path}.X" in net_of:
        buffers[inst.name] = net_of[f"{inst.path}.X"]

driven = set()
with open(target, "w") as f:
    print("digraph clkbuf {", file=f)
    for name in loads.get("clk", []):
        print(f"clk -> {name}", file=f)
    for name, net in buffers.items():
        for load in loads.get(net, [net]):
            print(f"{name} -> {load}", file=f)
            driven.add(load)
    print("}", file=f)
for net, names in loads.items():
    for name in names:
        if name not in driven:
            print(f"{net} -> {name}")
