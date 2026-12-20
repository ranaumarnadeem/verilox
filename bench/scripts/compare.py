# SPDX-License-Identifier: Apache-2.0
"""Runs open-source scripts built on Pyverilog and the verilox version of
each (ports/) on the same input, compares their output and their cost.
Usage: compare.py [case ...]
Env: SCRIPTS (the checkout made by fetch.sh, default corpus/scripts), RUNS (5)
The Python that runs this needs verilox, pyverilog, pyyaml and click."""
import os
import re
import shutil
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
PORTS = ROOT / "bench/scripts/ports"
UP = Path(os.environ.get("SCRIPTS", ROOT / "corpus/scripts")).resolve()
RUNS = int(os.environ.get("RUNS", 5))
# A script slower than this is timed from one run.
SLOW = 30.0
PICORV32 = ROOT / "corpus/normalized/picorv32_pyverilog.v"
NETLIST = ROOT / "corpus/netlist/picorv32_netlist.v"
VTR = UP / "openfpga/openfpga_flow/benchmarks/vtr_benchmark"
COUNTER = UP / "ubm/simple_registers/counters/counter8_async_reset/counter8_async_reset.v"
TESTCODE = UP / "toolbox/pyverilog_toolbox/testcode"

LINT = """\
from pyverilog_toolbox.verify_tool.combloop_finder import CombLoopFinder
from pyverilog_toolbox.verify_tool.unreferenced_finder import UnreferencedFinder
u = UnreferencedFinder('')
u.search_unreferenced()
u.search_floating()
CombLoopFinder('').search_combloop()
"""


def bus_group(design, top):
    def case(_):
        for side in ("old", "new"):
            Path(f"{side}.yaml").write_text(
                f"{top}:\n  source:\n    - name: {design}\n"
                f"  top_module: {top}\n  bus_group_file: {side}.out\n"
            )
        original = UP / "openfpga/openfpga_flow/scripts/bus_group_gen.py"
        return (
            [original, "--task_list", "old.yaml"],
            [PORTS / "bus_group_gen.py", "--task_list", "new.yaml"],
        )

    return case


def wrapper(_):
    args = ["--module", "picorv32", PICORV32]
    return (
        [UP / "fpga-tool-perf/utils/wrapper.py", *args, "old.out"],
        [PORTS / "wrapper.py", *args, "new.out"],
    )


def chain(_):
    source = UP / "clear/FPGA88_SC_HD_Verilog"
    text = (source / "chain_ff.py").read_text()
    text = re.sub(r"(?m)^SRC_PATH = .*", f'SRC_PATH = "{source}/SRC"', text)
    Path("chain_ff.py").write_text(text)
    shutil.copy(source / "get_chain_ff.py", ".")
    return ["get_chain_ff.py"], [PORTS / "chain_ff.py", source / "SRC"]


def clock_tree(_):
    Path("netlist").mkdir()
    shutil.copy(UP / "gandalf/netlist/puzzle_fixed.v", "netlist")
    text = (UP / "gandalf/netlist/fix_clkbuf.py").read_text()
    Path("fix_clkbuf.py").write_text(text.replace("/tmp/monk.dot", "old.out"))
    cells = UP / "gandalf/cells/verilog"
    return (
        ["fix_clkbuf.py"],
        [PORTS / "fix_clkbuf.py", "netlist/puzzle_fixed.v", cells, "new.out"],
    )


def netlist_diff(_):
    """Four edits in the second netlist: a cell type, a missing cell and two
    moved connections."""
    text = NETLIST.read_text()
    Path("a.v").write_text(text)

    def cell(kind, n):
        found = re.finditer(rf"  {kind} \w+ \(.*?\);\n", text, re.S)
        return next(m for i, m in enumerate(found) if i == n)

    edits = [(cell("NOT", 40), lambda t: t.replace("NOT", "BUF", 1))]
    edits.append((cell("NOR", 900), lambda t: ""))
    for n in (300, 2500):
        edits.append((cell("NAND", n), lambda t: re.sub(r"\.A\(.*?\)", ".A(resetn)", t)))
    for m, edit in sorted(edits, key=lambda e: -e[0].start()):
        text = text[: m.start()] + edit(m[0]) + text[m.end() :]
    Path("b.v").write_text(text)
    return (
        ["-m", "nldiff", "a.v", "b.v"],
        [PORTS / "nldiff.py", "a.v", "b.v", ROOT / "bench/cells.v"],
    )


def lint(_):
    Path("lint.py").write_text(LINT)
    design = TESTCODE / "metrics_test.v"
    return ["lint.py", "-t", "TOP", design], [PORTS / "lint.py", "TOP", design]


CASES = {
    "bus-groups-counter8": bus_group(COUNTER, "counter8_async_reset"),
    "bus-groups-or1200": bus_group(VTR / "or1200.v", "or1200_flat"),
    "bus-groups-stereovision1": bus_group(
        VTR / "stereovision1.v", "sv_chip1_hierarchy_no_mem"
    ),
    "bus-groups-picorv32": bus_group(PICORV32, "picorv32"),
    "wrapper-picorv32": wrapper,
    "clock-tree-puzzle": clock_tree,
    "lint-metrics": lint,
    "netlist-diff-picorv32": netlist_diff,
    "flip-flop-chain-clear": chain,
}


def run(args, out):
    """Wall seconds, CPU seconds, peak MiB and exit status of one run."""
    env = dict(os.environ, PYTHONPATH=f"{os.getcwd()}:{UP}/nldiff:{UP}/toolbox")
    argv = [sys.executable, *map(str, args)]
    start = time.perf_counter()
    pid = os.fork()
    if pid == 0:
        with open(out, "w") as f, open(os.devnull, "w") as null:
            os.dup2(f.fileno(), 1)
            os.dup2(null.fileno(), 2)
        os.execve(sys.executable, argv, env)
    _, status, usage = os.wait4(pid, 0)
    wall = time.perf_counter() - start
    return wall, usage.ru_utime + usage.ru_stime, usage.ru_maxrss / 1024, status


def output(side):
    """Standard output and the written file, without Pyverilog's messages."""
    skip = ("Generating LALR", "WARNING: ", "{'name'")
    lines = Path(f"{side}.txt").read_text().splitlines()
    text = sorted(x for x in lines if not x.startswith(skip))
    written = Path(f"{side}.out")
    return text, written.read_text() if written.exists() else ""


def cache_tables():
    """Pyverilog writes its parser tables to the working directory but loads
    them from its package, so by default every run builds them again (about a
    second). Put them where it looks, so it is timed at its best."""
    from pyverilog.vparser import parser

    package = Path(parser.__file__).parent
    if not (package / "parsetab.py").exists():
        parser.VerilogParser(outputdir=str(package), debug=False)


def measure(name):
    old, new = CASES[name](name)
    first = run(old, "old.txt")
    run(new, "new.txt")
    olds, news = [], []
    for _ in range(1 if first[0] > SLOW else RUNS):
        olds.append(run(old, "old.txt"))
        news.append(run(new, "new.txt"))
    same = "same" if output("old") == output("new") else "differs"
    best = [[min(r[i] for r in runs) for i in range(3)] for runs in (olds, news)]
    (ow, oc, om), (nw, nc, nm) = best
    print(
        f"| {name} | {ow:.2f} s | {nw:.2f} s | {oc:.2f} s | {nc:.2f} s"
        f" | {oc / nc:.1f}x | {om:.0f} MiB | {nm:.0f} MiB | {len(olds)} | {same} |",
        flush=True,
    )
    if same == "differs":
        keep = ROOT / "bench/results" / name
        shutil.rmtree(keep, ignore_errors=True)
        shutil.copytree(".", keep)


cache_tables()
print("| Case | Pyverilog wall | verilox wall | Pyverilog CPU | verilox CPU"
      " | CPU ratio | Pyverilog peak | verilox peak | Runs | Output |")
print("|---|---|---|---|---|---|---|---|---|---|")
for name in sys.argv[1:] or CASES:
    with tempfile.TemporaryDirectory() as work:
        home = os.getcwd()
        os.chdir(work)
        try:
            measure(name)
        finally:
            os.chdir(home)
