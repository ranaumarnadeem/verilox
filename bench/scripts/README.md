# Open-source scripts on Pyverilog and verilox

Six public projects that use Pyverilog, each with a verilox version of its
script in `ports/`. `compare.py` runs both on the same input, compares the
output and measures the cost.

```sh
python3 -m venv venv && venv/bin/pip install pyverilog==1.3.0 pyyaml click
venv/bin/pip install <verilox wheel>
scripts/fetch_corpus.sh
bench/normalize_for_pyverilog.sh corpus/picorv32/picorv32.v corpus/normalized/picorv32_pyverilog.v
bench/make_netlist.sh
bench/scripts/fetch.sh
venv/bin/python bench/scripts/compare.py
```

| Case | Script | Input |
|---|---|---|
| bus-groups | OpenFPGA `bus_group_gen.py` | its counter and VTR benchmarks, PicoRV32 |
| wrapper | fpga-tool-perf `wrapper.py` | PicoRV32 |
| clock-tree | gandalf `fix_clkbuf.py` | its sky130 netlist, 5.7k lines |
| lint | Pyverilog_toolbox unreferenced and combloop finders | its `metrics_test.v` |
| netlist-diff | efabless nldiff | PicoRV32 netlist, 17.8k cells, against a copy with four edits |
| flip-flop-chain | efabless clear `get_chain_ff.py` | its FPGA fabric, 174,751 instances |

The scripts run unmodified except for two hardcoded paths.

## Results

Minimum of five alternating runs (one for bus-groups-picorv32 and
netlist-diff), 2026-12-15, on the machine of `bench/BASELINE.md` with other
jobs running (load 12 to 16 on 10 CPUs). CPU time is the fairer column.

| Case | Pyverilog CPU | verilox CPU | Ratio | Pyverilog peak | verilox peak | Output |
|---|---|---|---|---|---|---|
| bus-groups-counter8 | 0.28 s | 0.11 s | 3x | 24 MiB | 14 MiB | same |
| bus-groups-or1200 | 6.78 s | 0.19 s | 36x | 39 MiB | 18 MiB | differs (1) |
| bus-groups-stereovision1 | 14.32 s | 0.16 s | 87x | 109 MiB | 19 MiB | same |
| bus-groups-picorv32 | 46.85 s | 0.15 s | 305x | 360 MiB | 17 MiB | same |
| wrapper-picorv32 | 0.39 s | 0.08 s | 5x | 18 MiB | 14 MiB | same |
| clock-tree-puzzle | 0.43 s | 0.17 s | 3x | 18 MiB | 19 MiB | same |
| lint-metrics | 0.31 s | 0.06 s | 5x | 19 MiB | 13 MiB | differs (2) |
| netlist-diff-picorv32 | 36.40 s | 4.02 s | 9x | 122 MiB | 166 MiB | same |
| flip-flop-chain-clear | 9.11 s | 3.74 s | 2.4x | 44 MiB | 513 MiB | same |

1. The original leaves out ports whose width is an expression, such as
   `` [`OR1200_OPERAND_WIDTH-1:0] ``. The verilox output matches Yosys.
2. The original reports `ccc.IN` as unread although an `else if` reads it, and
   misses `reg2` and `ccc.reg1`, which nothing reads.

How to read the numbers:

- The bus-group script runs a full Pyverilog dataflow analysis to learn port
  widths. The verilox version only elaborates, which is most of its advantage.
- The flip-flop chain is the closest, and verilox needs 12 times the memory:
  the original follows names through 68 parsed files, while verilox holds all
  174,751 instances and the dataflow of the whole fabric.
- Pyverilog 1.3.0 builds its parser tables again on every `parse()` call,
  because it writes them to the working directory and loads them from its
  package. `compare.py` puts them in the package, so these are its best
  times. As installed, each call takes over a second more: 1.6 s for the
  counter, 90 s for the flip-flop chain.

## OpenFPGA's script on its own benchmarks

`bus_group_gen.py` on the 25 VTR designs that OpenFPGA ships and PicoRV32:

| | Pyverilog | verilox |
|---|---|---|
| Finished | 10 | 26 |
| Failed | 12 | 0 |
| Over 300 s | 4 | 0 |
| Port lists that match Yosys | 9 | 26 |

The failures are missing vendor modules (5), undeclared names in the source
(4), a sensitivity list Pyverilog rejects (2) and a parse error (1). verilox
reports errors in the five designs with undeclared names or the parse error
and still returns their ports.
