# SPDX-License-Identifier: Apache-2.0
"""Output of efabless/clear's get_chain_ff.py (Apache-2.0), from verilox: the
configuration flip-flops of an FPGA fabric in shift order.
Usage: chain_ff.py <fabric source directory>"""
import sys
from pathlib import Path

import verilox

src = Path(sys.argv[1])
files = [src / "fpga_core.v"]
for group in ("submodules", "tile", "std_cells"):
    files += sorted((src / group).glob("*.v"))
design = verilox.compile(files, top=["fpga_core"], blackbox_unknown=True)
flow = design.dataflow()


def source(net):
    """The flip-flop output or chain input that drives `net`."""
    while not net.endswith(".Q") and net != "fpga_core.ccff_head":
        signal = net.rsplit("[", 1)[0] if net.endswith("]") else net
        net = next(d.value for d in flow.drivers(signal) if d.signal == net)
    return net


after = {
    source(f"{i.path}.D"): f"{i.path}.Q"
    for i in design.instances()
    if i.definition == "sky130_fd_sc_hd__dfrtp_1"
}
net = after.get("fpga_core.ccff_head")
while net:
    print(net.replace("fpga_core", "top", 1))
    net = after.get(net)
