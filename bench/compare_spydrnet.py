# SPDX-License-Identifier: Apache-2.0
"""The same edits of a netlist with SpyDrNet and with verilox.

Usage: python bench/compare_spydrnet.py NETLIST [RUNS]

The netlist uses the cells of bench/cells.v without defining them. Each run is a
process of its own; the table has the fastest one. Both results have to
have the same number of cells of each kind.
"""

import collections
import json
import os
import re
import resource
import subprocess
import sys
import tempfile
import time

INPUTS, OUTPUTS = "ABCD", "YQ"
EVERY = 10


class Steps:
    def __init__(self):
        self.times = {}
        self.start = time.process_time()

    def done(self, name):
        now = time.process_time()
        self.times[name] = now - self.start
        self.start = time.process_time()


def with_verilox(path, out):
    import verilox

    steps = Steps()
    netlist = verilox.compile([path], blackbox_unknown=True).netlist()
    (top,) = netlist.tops
    steps.done("read")
    top.uniquify()
    steps.done("uniquify")
    top.flatten()
    netlist.keep_only([top])
    steps.done("flatten")
    for gate in top.instances("NAND"):
        gate.cell = "NAND_X2"
    steps.done("swap cells")
    for cell in {i.cell for i in top.instances()}:
        for pin in INPUTS:
            netlist.set_direction(cell, pin, "input")
        for pin in OUTPUTS:
            netlist.set_direction(cell, pin, "output")
    for k, gate in enumerate(top.instances("NAND_X2")[::EVERY]):
        (bit,) = gate.pin("Y").bits
        loads = [t for t in bit.loads if t.kind == "pin"]
        if loads:
            bit.insert_buffer(top.add_instance("BUF", f"fix_{k}"), "A", "Y", loads=loads)
    steps.done("insert buffers")
    with open(out, "w") as f:
        f.write(netlist.verilog())
    steps.done("write")
    return steps.times


def with_spydrnet(path, out):
    import spydrnet as sdn
    from spydrnet.flatten import flatten
    from spydrnet.uniquify import uniquify

    steps = Steps()
    netlist = sdn.parse(path)
    top = netlist.top_instance.reference
    steps.done("read")
    uniquify(netlist)
    steps.done("uniquify")
    flatten(netlist)
    steps.done("flatten")
    old = next(netlist.get_definitions("NAND"))
    new = old.clone()
    new.name = "NAND_X2"
    old.library.add_definition(new)
    for gate in [i for i in top.children if i.reference is old]:
        gate.reference = new
    steps.done("swap cells")
    buffer = next(netlist.get_definitions("BUF"))
    ports = {p.name: p.pins[0] for p in buffer.ports}
    output = next(p.pins[0] for p in new.ports if p.name == "Y")
    for k, gate in enumerate([i for i in top.children if i.reference is new][::EVERY]):
        wire = gate.pins[output].wire
        loads = [
            pin
            for pin in wire.pins
            if isinstance(pin, sdn.OuterPin) and pin.inner_pin.port.name in INPUTS
        ]
        if loads:
            fix = top.create_child(name=f"fix_{k}", reference=buffer)
            moved = top.create_cable(name=f"fix_{k}_Y").create_wire()
            wire.disconnect_pins_from(loads)
            for pin in loads:
                moved.connect_pin(pin)
            wire.connect_pin(fix.pins[ports["A"]])
            moved.connect_pin(fix.pins[ports["Y"]])
    steps.done("insert buffers")
    sdn.compose(netlist, out)
    steps.done("write")
    return steps.times


def cells(path):
    with open(path) as f:
        text = f.read()
    found = re.findall(r"^\s*(NAND_X2|NAND|NOR|NOT|DFF|BUF)\s", text, re.M)
    return dict(sorted(collections.Counter(found).items()))


def run(tool, path):
    with tempfile.TemporaryDirectory() as folder:
        out = os.path.join(folder, "out.v")
        command = [sys.executable, __file__, "--one", tool, path, out]
        shown = subprocess.run(command, check=True, capture_output=True, text=True).stdout
        times, peak = json.loads(shown.splitlines()[-1])
        return times, peak, cells(out)


def main():
    if sys.argv[1:2] == ["--one"]:
        tool, path, out = sys.argv[2:]
        times = {"spydrnet": with_spydrnet, "verilox": with_verilox}[tool](path, out)
        peak = resource.getrusage(resource.RUSAGE_SELF).ru_maxrss // 1024
        print(json.dumps([times, peak]))
        return
    if len(sys.argv) not in (2, 3):
        sys.exit(__doc__.splitlines()[2])
    path, runs = sys.argv[1], int(sys.argv[2]) if len(sys.argv) == 3 else 3
    results = {}
    for tool in ("spydrnet", "verilox"):
        all_runs = [run(tool, path) for _ in range(runs)]
        results[tool] = min(all_runs, key=lambda r: sum(r[0].values()))
    (old, old_peak, old_cells), (new, new_peak, new_cells) = results.values()
    print("| Step | SpyDrNet | verilox | Ratio |\n|---|---|---|---|")
    old["all"], new["all"] = sum(old.values()), sum(new.values())
    for step, seconds in old.items():
        print(f"| {step} | {seconds:.3f} s | {new[step]:.3f} s | {seconds / new[step]:.0f}x |")
    print(f"| peak memory | {old_peak} MiB | {new_peak} MiB | {old_peak / new_peak:.1f}x |")
    print("same cells" if old_cells == new_cells else f"differ: {old_cells} {new_cells}")


if __name__ == "__main__":
    main()
