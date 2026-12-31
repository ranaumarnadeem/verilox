# Benchmark results

verilox measured 2026-12-26 on the machine of `BASELINE.md` (Intel Core Ultra
5 125U, 10 logical CPUs and 23 GiB visible to WSL2, kernel 6.6.87.2), with no
other job running. It is a release build of the working tree on top of
d7e01ef. The times of Pyverilog 1.3.0 on Python 3.12.3 and of Yosys 0.61+129
with yosys-slang (now called sv-elab) are from 2026-12-18 on the same machine, except in the table
of scripts, where both sides ran together. hyperfine 1.20.0.

## verilox against Pyverilog

Pyverilog from `bench/compare_pyverilog.sh`, one warmup and five measured
runs; verilox two warmups and ten runs. Peak memory from GNU time. PicoRV32 is
the normalized source Pyverilog can parse.

| Input | Task | Pyverilog | verilox | Pyverilog peak | verilox peak |
|---|---|---|---|---|---|
| PicoRV32, 3049 lines | parse | 0.126 s | 0.009 s | 18 MiB | 6 MiB |
| PicoRV32 | dataflow | 189.4 s | 0.033 s | 2341 MiB | 8 MiB |
| PicoRV32 netlist, 17,816 cells | parse | 6.36 s | 0.144 s | 47 MiB | 71 MiB |
| PicoRV32 netlist | dataflow | 50.0 s | 0.438 s | 1025 MiB | 103 MiB |

Times are means. Pyverilog's parser tables are cached in its package, so
these are its best times.

## Scripts that use Pyverilog

`bench/scripts/compare.py`: each script and its verilox version on the same
input, best of five runs.

| Case | Pyverilog CPU | verilox CPU | Ratio | Pyverilog peak | verilox peak | Output |
|---|---|---|---|---|---|---|
| bus-groups-counter8 | 0.08 s | 0.03 s | 2.4x | 24 MiB | 15 MiB | same |
| bus-groups-or1200 | 3.05 s | 0.06 s | 55x | 38 MiB | 20 MiB | differs (1) |
| bus-groups-stereovision1 | 6.52 s | 0.05 s | 121x | 110 MiB | 20 MiB | same |
| bus-groups-picorv32 | 25.04 s | 0.05 s | 477x | 360 MiB | 18 MiB | same |
| wrapper-picorv32 | 0.13 s | 0.02 s | 5.9x | 19 MiB | 15 MiB | same |
| clock-tree-puzzle | 0.13 s | 0.04 s | 3.2x | 18 MiB | 21 MiB | same |
| lint-metrics | 0.10 s | 0.02 s | 4.8x | 19 MiB | 14 MiB | differs (2) |
| netlist-diff-picorv32 | 13.29 s | 1.24 s | 10.7x | 122 MiB | 139 MiB | same |
| flip-flop-chain-clear | 3.25 s | 1.39 s | 2.3x | 45 MiB | 433 MiB | same |

1. The original leaves out ports whose width is an expression; the verilox
   output matches Yosys.
2. The original reports `ccc.IN` as unread although an `else if` reads it,
   and misses `reg2` and `ccc.reg1`, which nothing reads.

## Netlist edits against SpyDrNet

`bench/compare_spydrnet.py`: the same edits with the Python API of both, on two
instances of the PicoRV32 netlist (35,632 cells when flat). Best of three runs
in CPU time, 2026-12-29, with other jobs running (load 24 to 30 on 10 CPUs).
SpyDrNet is commit d5b9bd8 of its repository on Python 3.12.3.

| Step | SpyDrNet | verilox | Ratio |
|---|---|---|---|
| read | 9.10 s | 1.14 s | 8x |
| uniquify | 1.95 s | 0.03 s | 67x |
| flatten | 1.42 s | 0.11 s | 13x |
| swap 18,630 cells | 0.46 s | 0.04 s | 12x |
| insert 1,863 buffers | 0.26 s | 0.15 s | 2x |
| write | 2.31 s | 0.09 s | 25x |
| all | 15.50 s | 1.56 s | 10x |
| peak memory | 98 MiB | 131 MiB | 0.7x |

The peak memory of verilox is from 2026-12-31. Both results have the same number
of cells of each kind. SpyDrNet does not read the netlist as Yosys writes it:
its assignments were split into single bits, and those of unknown values left
out.

## Larger designs

Mean of ten runs after two warmups (hyperfine, no shell). yosys-slang is
`read_slang` alone: parsing, elaboration and conversion to a netlist, the
closest match to `emit --rtlil`.

| Design | parse | elaborate | dataflow | RTLIL | yosys-slang | verilox peak |
|---|---|---|---|---|---|---|
| PicoRV32 | 0.006 s | 0.013 s | 0.019 s | 0.017 s | 0.158 s | 8 MiB |
| PicoRV32 netlist | 0.144 s | 0.356 s | 0.438 s | 0.394 s | 3.55 s | 103 MiB |
| Ibex (`ibex_top`) | 0.086 s | 0.145 s | 0.175 s | 0.160 s | rejects (3) | 53 MiB |
| SweRV EH1 (`veer`) | 0.063 s | 0.295 s | 0.408 s | 0.378 s | 5.67 s | 63 MiB |
| CVA6 (`cva6`) | 0.052 s | 0.328 s | 1.023 s | 0.432 s | 12.37 s (4) | 202 MiB |

3. yosys-slang does not read a variable initializer that reads nets, which
   `ibex_top` has.
4. Without the instruction tracer, which yosys-slang does not read, and with
   `-Wno-error=range-width-oob`: otherwise slang stops on two range checks
   in `wt_dcache_wbuffer.sv`. Peak 431 MiB.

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
| Ibex (`ibex_top`) (5) | 37 | 37 | 1 min |
| SweRV EH1 (`veer`) | 3,670 | 3,670 | 15 min |
| CVA6 (`cva6`) (6) | 393 | 393 | 27 min |

5. With the unused `unused_scramble_inputs` initializer of `ibex_top.sv`
   removed, which yosys-slang does not read.
6. With `-D VERILATOR`, which leaves out the instruction tracer. In `tlb`
   (two instances), `bht`, `btb` and `lsu_bypass` the induction does not
   close, and `wt_dcache_wbuffer` and `scoreboard` time out. These seven are
   proven from reset (`--engine both --reset rst_ni:0`, 22 min more):
   yosys-abc `dprove` or `pdr` proves the 2-state miter for every reachable
   state, and the x-aware run from reset agrees for 4 cycles, 2 for
   `wt_dcache_wbuffer`. For `scoreboard` that run needs more than 18 GB;
   simulated alone in Icarus with 5,000 random cycles after a reset, it gives
   the same outputs as yosys-slang's netlist. The SRAM models are inside
   `translate_off` text, which both tools skip.
   Proven again on 2026-12-28, except that the x-aware runs of
   `wt_dcache_wbuffer` and `scoreboard` were cut off at 6 GB. For
   `fpnew_cast_multi` the base of `2 ** n` is made unsigned in yosys-slang's
   netlist: Yosys reads a signed one as a negative number, so that `2 ** 3`
   gives -8.

Random simulation of whole cores with the same tool: PicoRV32, 20,000 cycles,
no difference; `ibex_top`, three seeds of 20,000 cycles, no output where the
two give opposite values, and up to 17 output bits where verilox's netlist
keeps an x that yosys-slang's resolves.

## More cores

Cores fetched at their current heads (SERV f200eb2, Hazard3 8af9929,
CV32E40P b353438, CVE2 48e6c27, VeeR EL2 8066af6, default configurations),
read with `-D SYNTHESIS`. Mean of ten runs after two warmups; yosys-slang and
Pyverilog ran with another job on the machine (load average 3 to 4 of 10
CPUs).

| Core | parse | elaborate | dataflow | RTLIL | yosys-slang | verilox peak | yosys-slang peak |
|---|---|---|---|---|---|---|---|
| SERV (`serv_rf_top`) | 0.006 s | 0.013 s | 0.015 s | 0.015 s | 0.161 s | 8 MiB | 37 MiB |
| Hazard3 (`hazard3_cpu_1port`) | 0.019 s | 0.052 s | 0.074 s | 0.061 s | 8.81 s | 20 MiB | 61 MiB |
| CV32E40P (`cv32e40p_top`) | 0.021 s | 0.072 s | 0.091 s | 0.086 s | 1.63 s | 20 MiB | 62 MiB |
| CVE2 (`cve2_top`) | 0.021 s | 0.055 s | 0.072 s | 0.063 s | 1.18 s | 18 MiB | 55 MiB |
| VeeR EL2 (`el2_veer`) | 0.080 s | 0.433 s | 0.808 s | 0.546 s | 15.9 s | 120 MiB | 343 MiB |

Pyverilog parses SERV in 1.82 s and Hazard3 in 2.06 s (verilox 0.006 s and
0.019 s); its dataflow fails on both with its own errors.

| Core | Instances | Proven | Wall time |
|---|---|---|---|
| SERV | 14 | 14 | 20 s |
| Hazard3 | 15 | 15 (7) | 38 s |
| CV32E40P | 25 | 25 | 32 s |
| CVE2 | 46 | 46 | 20 s |
| VeeR EL2 with its wrapper (8) | 6,499 | 6,499 | 31 min |

7. In `hazard3_csr` the induction does not close. It is proven from reset
   (`--engine both --reset rst_n:0`) as in note 6, with the x-aware run
   agreeing for 8 cycles.
8. A top made for the purpose instantiates the two `el2_mem_if` interfaces
   and `el2_veer_wrapper`, whose interface ports cannot be the ports of a
   top. yosys-slang reads the files as one unit (`--single-unit`), as
   verilox does, for the macros of `common_defines.vh`.
