# SPDX-License-Identifier: Apache-2.0
"""The checks of Pyverilog_toolbox's unreferenced_finder and combloop_finder
(Apache-2.0), on verilox: unread signals, undriven signals and combinational
loops, one line each.
Usage: lint.py <top> <file.v>..."""
import json
import re
import sys

import verilox

design = verilox.compile(sys.argv[2:], top=[sys.argv[1]], blackbox_unknown=True)
flow = design.dataflow()
data = json.loads(flow.to_json())

read = {name for d in data["drivers"] for name in d["reads"]}
read |= {r["clock"] for r in data["registers"]}
driven = {}
for d in data["drivers"]:
    driven.setdefault(d["signal"], set()).update(range(d["lsb"], d["lsb"] + d["width"]))


def index(signal, bit):
    bounds = re.search(r"\[(-?\d+):(-?\d+)\]", design.signal(signal).type)
    msb, lsb = int(bounds[1]), int(bounds[2])
    return lsb + bit if msb >= lsb else lsb - bit


unread, undriven = [], []
for s in data["signals"]:
    name = s["name"]
    if name not in read and s.get("port") != "output":
        unread.append(name)
    if s.get("port") is None:
        bits = set(range(s["width"])) - driven.get(name, set())
        if len(bits) == s["width"]:
            undriven.append(name)
        else:
            undriven += [f"{name}[{index(name, b)}]" for b in sorted(bits)]
print("unreferenced:", sorted(unread))
print("floating:", sorted(undriven))
print("loops:", sorted(d.message for d in flow.diagnostics if d.code == "W-COMB-LOOP"))
