# SPDX-License-Identifier: Apache-2.0
"""Output of efabless/nldiff (Apache-2.0), from verilox: the differences
between two gate-level netlists, one per line.
Usage: nldiff.py <first.v> <second.v> <cell library.v>"""
import re
import sys

import verilox


class Netlist:
    def __init__(self, path, library):
        design = verilox.compile([path], libraries=[library])
        (self.name,) = design.tops
        flow = design.dataflow()
        top = design.instance(self.name)
        prefix = f"{self.name}."
        self.ports = {p.name: p.direction for p in top.ports}
        self.nets = {}
        pins = {}
        for s in top.signals:
            bounds = re.search(r"\[(-?\d+):(-?\d+)\]", s.type)
            self.nets[s.name] = bounds[0] if bounds else "[0:0]"
            for d in flow.drivers(s.path):
                if d.origin == "connection":
                    pins[d.value] = d.signal.removeprefix(prefix)
        self.instances = {}
        for i in design.instances():
            if i.parent != self.name:
                continue
            hooks = {}
            for p in i.ports:
                pin = f"{i.path}.{p.name}"
                if p.direction == "input":
                    hooks[p.name] = "".join(
                        d.value.removeprefix(prefix) for d in flow.drivers(pin)
                    )
                else:
                    hooks[p.name] = pins.get(pin, "")
            self.instances[i.name] = (i.definition, hooks)


def missing(kind, first, second):
    for name in first.keys() - second.keys():
        print(f"{kind} {name} does not exist in the second netlist")
    for name in second.keys() - first.keys():
        print(f"{kind} {name} does not exist in the first netlist")
    return [name for name in first if name in second]


a, b = (Netlist(p, sys.argv[3]) for p in sys.argv[1:3])
if a.name != b.name:
    print(f"Name mismatch: {a.name} vs. {b.name}")
for name in missing("Port", a.ports, b.ports):
    if a.ports[name] != b.ports[name]:
        print(
            f"Port {name} is an {a.ports[name]} in the first netlist"
            f" but an {b.ports[name]} in the second netlist"
        )
for name in missing("Net", a.nets, b.nets):
    if a.nets[name] != b.nets[name]:
        print(
            f"Net {name} is {a.nets[name]} in the first netlist"
            f" but an {b.nets[name]} in the second netlist"
        )
for name in missing("Instance", a.instances, b.instances):
    (cell_a, hooks_a), (cell_b, hooks_b) = a.instances[name], b.instances[name]
    if cell_a != cell_b:
        print(
            f"Instance {name} is of type {cell_a} in the first netlist"
            f" but an {cell_b} in the second netlist"
        )
    for pin in hooks_a:
        if pin not in hooks_b:
            print(f"Instance {name}'s {pin} port exists in the first netlist but not the second")
        elif hooks_a[pin] != hooks_b[pin]:
            print(
                f"Instance {name}'s {pin} port is hooked to {hooks_a[pin]}"
                f" in the first netlist but {hooks_b[pin]} in the second"
            )
    for pin in hooks_b.keys() - hooks_a.keys():
        print(f"Instance {name}'s port {pin} is not present in the first netlist")
