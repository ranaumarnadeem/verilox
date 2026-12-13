# SPDX-License-Identifier: Apache-2.0
"""Compare dataflow with Pyverilog (TESTING.md, L7 for dataflow).

Usage:
  python3 scripts/compare_pyverilog_dataflow.py FILE.v TOP [VERILOX]

Runs Pyverilog's dataflow analyzer on FILE.v from TOP and
`verilox dataflow --json`, then compares, for every signal both tools
drive, the set of signals its value reads (data and conditions, all bit
ranges together). Pyverilog does not parse upstream PicoRV32; use the
normalized copy from bench/normalize_for_pyverilog.sh.

Differences are reported by category. Known causes, which are reported
and not hidden:
  - blocking substitution: verilox reads through a blocking temporary
    assigned earlier in the same block, Pyverilog names the temporary
  - parameters folded: verilox drops branches on constant conditions
  - memories: Pyverilog names the array, verilox also the address
"""

import json
import subprocess
import sys

from pyverilog.dataflow.dataflow_analyzer import VerilogDataflowAnalyzer

SIGNAL_TYPES = {"Wire", "Reg", "Input", "Output", "Inout", "Integer", "Tri"}


def pyverilog_sources(path: str, top: str) -> dict:
    analyzer = VerilogDataflowAnalyzer([path], top, noreorder=False, nobind=False)
    analyzer.generate()
    terms = analyzer.getTerms()
    signals = {
        str(name)
        for name, term in terms.items()
        if any(t in SIGNAL_TYPES for t in term.termtype)
    }
    out = {}
    for dest, binds in analyzer.getBinddict().items():
        dest = str(dest)
        if dest not in signals:
            continue
        found = set()
        stack = [b.tree for b in binds if b.tree is not None]
        while stack:
            node = stack.pop()
            name = getattr(node, "name", None)
            if name is not None and type(node).__name__ == "DFTerminal":
                if str(name) in signals:
                    found.add(str(name))
                continue
            stack.extend(c for c in node.children() if c is not None)
        out.setdefault(dest, set()).update(found)
    return out


def verilox_sources(verilox: str, path: str, top: str) -> dict:
    run = subprocess.run(
        [verilox, "dataflow", "--json", "--top", top, path],
        capture_output=True,
        text=True,
        check=False,
    )
    doc = json.loads(run.stdout)
    out = {}
    for d in doc["drivers"]:
        if d["origin"] == "input":
            continue
        out.setdefault(d["signal"], set()).update(d["reads"])
    return out


def main(argv: list) -> int:
    if len(argv) < 2:
        print(__doc__)
        return 2
    path, top = argv[0], argv[1]
    verilox = argv[2] if len(argv) > 2 else "target/release/verilox"
    py = pyverilog_sources(path, top)
    vx = verilox_sources(verilox, path, top)
    common = sorted(set(py) & set(vx))
    same, more, fewer, other = [], [], [], []
    for s in common:
        a, b = vx[s], py[s]
        if a == b:
            same.append(s)
        elif a > b:
            more.append(s)
        elif a < b:
            fewer.append(s)
        else:
            other.append(s)
    print(f"signals driven: verilox {len(vx)}, pyverilog {len(py)}, both {len(common)}")
    print(f"same sources: {len(same)}")
    print(f"verilox reads more: {len(more)}")
    print(f"verilox reads fewer: {len(fewer)}")
    print(f"different: {len(other)}")
    only_vx = sorted(set(vx) - set(py))
    only_py = sorted(set(py) - set(vx))
    print(f"driven only in verilox: {len(only_vx)} {only_vx[:20]}")
    print(f"driven only in pyverilog: {len(only_py)} {only_py[:20]}")
    for title, group in (("more", more), ("fewer", fewer), ("different", other)):
        for s in group:
            print(f"  [{title}] {s}: +{sorted(vx[s] - py[s])} -{sorted(py[s] - vx[s])}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
