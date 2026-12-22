# Benchmark results

Measured 2026-12-18 on the machine of `BASELINE.md` (Intel Core Ultra 5 125U,
10 logical CPUs and 23 GiB visible to WSL2, kernel 6.6.87.2), with the
machine otherwise idle (load average 1.0 to 2.0). verilox is a release build
of the working tree on top of 2bf85b4; Pyverilog 1.3.0 on Python 3.12.3;
Yosys 0.61+129 with yosys-slang; hyperfine 1.20.0.

## verilox against Pyverilog

`bench/compare_pyverilog.sh`: one warmup and five measured runs, peak memory
from GNU time. PicoRV32 is the normalized source Pyverilog can parse.

| Input | Task | Pyverilog | verilox | Pyverilog peak | verilox peak |
|---|---|---|---|---|---|
| PicoRV32, 3049 lines | parse | 0.126 s | 0.009 s | 18 MiB | 6 MiB |
| PicoRV32 | dataflow | 189.4 s | 0.027 s | 2341 MiB | 8 MiB |
| PicoRV32 netlist, 17,816 cells | parse | 6.36 s | 0.17 s | 47 MiB | 87 MiB |
| PicoRV32 netlist | dataflow | 50.0 s | 1.08 s | 1025 MiB | 104 MiB |

Times are means. Pyverilog's parser tables are cached in its package, so
these are its best times.

## Scripts that use Pyverilog

`bench/scripts/compare.py`: each script and its verilox version on the same
input, best of five runs.

| Case | Pyverilog CPU | verilox CPU | Ratio | Pyverilog peak | verilox peak | Output |
|---|---|---|---|---|---|---|
| bus-groups-counter8 | 0.08 s | 0.04 s | 2.1x | 24 MiB | 15 MiB | same |
| bus-groups-or1200 | 2.78 s | 0.07 s | 40x | 39 MiB | 19 MiB | differs (1) |
| bus-groups-stereovision1 | 5.97 s | 0.07 s | 81x | 110 MiB | 19 MiB | same |
| bus-groups-picorv32 | 28.33 s | 0.07 s | 420x | 360 MiB | 17 MiB | same |
| wrapper-picorv32 | 0.14 s | 0.03 s | 4.7x | 19 MiB | 14 MiB | same |
| clock-tree-puzzle | 0.14 s | 0.05 s | 2.7x | 18 MiB | 19 MiB | same |
| lint-metrics | 0.10 s | 0.02 s | 4.4x | 19 MiB | 13 MiB | differs (2) |
| netlist-diff-picorv32 | 13.58 s | 1.54 s | 8.8x | 122 MiB | 166 MiB | same |
| flip-flop-chain-clear | 3.07 s | 1.51 s | 2.0x | 45 MiB | 516 MiB | same |

1. The original leaves out ports whose width is an expression; the verilox
   output matches Yosys.
2. The original reports `ccc.IN` as unread although an `else if` reads it,
   and misses `reg2` and `ccc.reg1`, which nothing reads.

## Larger designs

Mean of ten runs after two warmups (hyperfine, no shell). yosys-slang is
`read_slang` alone: parsing, elaboration and conversion to a netlist, the
closest match to `emit --rtlil`.

| Design | parse | elaborate | dataflow | RTLIL | yosys-slang | verilox peak |
|---|---|---|---|---|---|---|
| PicoRV32 | 0.006 s | 0.016 s | 0.027 s | 0.023 s | 0.158 s | 9 MiB |
| PicoRV32 netlist | 0.209 s | 0.541 s | 1.057 s | 0.558 s | 3.55 s | 104 MiB |
| Ibex (`ibex_top`) | 0.111 s | 0.251 s | 0.302 s | 0.261 s | rejects (3) | 54 MiB |
| SweRV EH1 (`veer`) | 0.082 s | 0.531 s | 0.978 s | 0.630 s | 5.67 s | 81 MiB |
| CVA6 (`cva6`) | 0.066 s | 0.962 s | 3.063 s | 2.624 s (4) | 12.37 s (5) | 334 MiB |

3. yosys-slang does not read a variable initializer that reads nets, which
   `ibex_top` has.
4. Measured before verilox skipped `translate_off` text: CVA6's instruction
   tracer, inside such text, was reported as having no RTLIL form.
5. Without the instruction tracer, which yosys-slang does not read, and with
   `-Wno-error=range-width-oob`: otherwise slang stops on two range checks
   in `wt_dcache_wbuffer.sv`. Peak 431 MiB. On the same source list verilox
   takes 2.46 s for RTLIL and 2.77 s for dataflow, peak 183 MiB.

## Equivalence with yosys-slang

`scripts/equiv_hier.py`: verilox's RTLIL against yosys-slang's reading of the
same sources, proven one instance at a time with Yosys's `equiv_simple` and
`equiv_induct`, x modelled. Four proofs at a time, 5 GB and 40 minutes each.
Every pair also has the same clock, reset and enable nets, with the same
polarities, on each flip-flop, latch and memory port (in PicoRV32, 68 latch
enables without a net name are not compared).

| Design | Instances | Proven | Wall time |
|---|---|---|---|
| PicoRV32 | 1 | 1 | 67 s |
| Ibex (`ibex_top`) (6) | 37 | 37 | 1 min |
| SweRV EH1 (`veer`) | 3,670 | 3,670 | 15 min |
| CVA6 (`cva6`) (7) | 393 | 393 | 27 min |

6. With the unused `unused_scramble_inputs` initializer of `ibex_top.sv`
   removed, which yosys-slang does not read.
7. With `-D VERILATOR`, which leaves out the instruction tracer. In `tlb`
   (two instances), `bht`, `btb` and `lsu_bypass` the induction does not
   close, and `wt_dcache_wbuffer` and `scoreboard` time out. These seven are
   proven from reset (`--engine both --reset rst_ni:0`, 22 min more):
   yosys-abc `dprove` or `pdr` proves the 2-state miter for every reachable
   state, and the x-aware run from reset agrees for 4 cycles, 2 for
   `wt_dcache_wbuffer`. For `scoreboard` that run needs more than 18 GB;
   simulated alone in Icarus with 5,000 random cycles after a reset, it gives
   the same outputs as yosys-slang's netlist. The SRAM models are inside
   `translate_off` text, which both tools skip.

Random simulation of whole cores with the same tool: PicoRV32, 20,000 cycles,
no difference; `ibex_top`, three seeds of 20,000 cycles, no output where the
two give opposite values, and up to 17 output bits where verilox's netlist
keeps an x that yosys-slang's resolves.

## More cores

Cores fetched at their current heads (SERV f200eb2, Hazard3 8af9929,
CV32E40P b353438, CVE2 48e6c27, VeeR EL2 8066af6, default configurations),
read with `-D SYNTHESIS`. Mean of ten runs after two warmups; the machine had
another job on it (load average 3 to 4 of 10 CPUs).

| Core | parse | elaborate | dataflow | RTLIL | yosys-slang | verilox peak | yosys-slang peak |
|---|---|---|---|---|---|---|---|
| SERV (`serv_rf_top`) | 0.016 s | 0.042 s | 0.049 s | 0.044 s | 0.161 s | 8 MiB | 37 MiB |
| Hazard3 (`hazard3_cpu_1port`) | 0.054 s | 0.154 s | 0.242 s | 0.184 s | 8.81 s | 23 MiB | 61 MiB |
| CV32E40P (`cv32e40p_top`) | 0.049 s | 0.330 s | 0.411 s | 0.376 s | 1.63 s | 20 MiB | 62 MiB |
| CVE2 (`cve2_top`) | 0.056 s | 0.218 s | 0.293 s | 0.232 s | 1.18 s | 21 MiB | 55 MiB |
| VeeR EL2 (`el2_veer`) | 0.204 s | 4.40 s | 6.55 s | 4.54 s | 15.9 s | 157 MiB | 343 MiB |

Pyverilog parses SERV in 1.82 s and Hazard3 in 2.06 s (verilox 0.018 s and
0.049 s); its dataflow fails on both with its own errors.

| Core | Instances | Proven | Wall time |
|---|---|---|---|
| SERV | 14 | 14 | 20 s |
| Hazard3 | 15 | 15 (8) | 38 s |
| CV32E40P | 25 | 25 | 32 s |
| CVE2 | 46 | 46 | 20 s |
| VeeR EL2 with its wrapper (9) | 6,499 | 6,499 | 31 min |

8. In `hazard3_csr` the induction does not close. It is proven from reset
   (`--engine both --reset rst_n:0`) as in note 7, with the x-aware run
   agreeing for 8 cycles.
9. A top made for the purpose instantiates the two `el2_mem_if` interfaces
   and `el2_veer_wrapper`, whose interface ports cannot be the ports of a
   top. yosys-slang reads the files as one unit (`--single-unit`), as
   verilox does, for the macros of `common_defines.vh`.

## Since the last commit

The same release build against 2bf85b4, mean of six runs: dataflow takes 1 to
4% longer, RTLIL output 2 to 12% (CVA6 2.17 s to 2.39 s, SweRV 0.52 s to
0.58 s).
