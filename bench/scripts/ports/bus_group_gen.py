# SPDX-License-Identifier: Apache-2.0
"""Output of OpenFPGA's openfpga_flow/scripts/bus_group_gen.py (MIT), from verilox.
Usage: bus_group_gen.py --task_list <tasks.yaml>"""
import re
import sys
from xml.dom import minidom

import verilox
import yaml


def bus_group(files, top):
    design = verilox.compile(files, top=[top], blackbox_unknown=True)
    inst = design.instance(top)
    if inst is None:
        sys.exit(f"module '{top}' not found")
    direction = {p.name: p.direction for p in inst.ports}
    xml = minidom.Document()
    root = xml.appendChild(xml.createElement("bus_group"))
    for s in sorted(inst.signals, key=lambda s: s.path):
        bounds = re.search(r"\[(-?\d+):(-?\d+)\]", s.type)
        if direction.get(s.name) not in ("input", "output") or not bounds:
            continue
        msb, lsb = int(bounds[1]), int(bounds[2])
        if msb == lsb:
            continue
        bus = root.appendChild(xml.createElement("bus"))
        bus.setAttribute("name", f"{s.name}[{msb}:{lsb}]")
        bus.setAttribute("big_endian", "true" if lsb > msb else "false")
        for i in range(min(msb, lsb), max(msb, lsb) + 1):
            pin = bus.appendChild(xml.createElement("pin"))
            pin.setAttribute("id", str(i))
            pin.setAttribute("name", f"{s.name}_{i}_")
    return xml


with open(sys.argv[sys.argv.index("--task_list") + 1]) as f:
    tasks = yaml.safe_load(f)
for task in tasks.values():
    xml = bus_group([s["name"] for s in task["source"]], task["top_module"])
    with open(task["bus_group_file"], "w") as f:
        f.write(xml.toprettyxml(indent="\t"))
