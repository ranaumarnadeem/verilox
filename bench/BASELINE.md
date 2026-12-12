# Pyverilog baseline

Pyverilog reference numbers for the inputs below. Re-run only when the corpus
commit or the machine changes.

## Machine

Recorded 2026-12-12.

| Item | Value |
|---|---|
| CPU | Intel Core Ultra 5 125U, 10 logical CPUs visible to WSL |
| RAM | 23 GiB visible to WSL |
| OS | Ubuntu 24.04.4 LTS on WSL2, kernel 6.6.87.2 |
| Python | 3.12.3 |
| Pyverilog | 1.3.0 |
| Icarus Verilog | 13.0 (devel), s20251012-94-g7786fb67c |
| Yosys | 0.61+129, 6dbe03f0f |
| hyperfine | 1.20.0 |

## Inputs

| Input | Lines | Cells | How produced |
|---|---|---|---|
| `corpus/picorv32/picorv32.v` | 3049 | n/a | upstream RTL at `ef203c2b0a` (`scripts/fetch_corpus.sh`) |
| `corpus/normalized/picorv32_pyverilog.v` | 3049 | n/a | `bench/normalize_for_pyverilog.sh` |
| `corpus/netlist/picorv32_netlist.v` | 104158 | 17816 (1597 DFF) | `bench/make_netlist.sh` |

The netlist is PicoRV32 mapped to the five cells in `bench/cells.lib`.

## Upstream PicoRV32 does not parse

Pyverilog 1.3.0 rejects the unmodified `picorv32.v`, so neither parse nor
dataflow can be timed on it. All three causes are legal Verilog:

1. White space between a base and its digits (`32'h 0000_0000`).
2. Attributes (`(* parallel_case *)`).
3. A user task call (`empty_statement;`, from the `` `assert `` macro).

`bench/normalize_for_pyverilog.sh` rewrites these three, and Pyverilog is timed
on the result. Compare verilox against Pyverilog on that same file.

## Results

| Input | Task | Mean +/- sd | Median | Min | Peak RSS |
|---|---|---|---|---|---|
| picorv32.v | parse | fails (see above) | | | n/a |
| picorv32.v | dataflow (top `picorv32`) | fails (see above) | | | n/a |
| picorv32_pyverilog.v | parse | 0.858 s +/- 0.035 s | 0.858 s | 0.814 s | 28 MiB |
| picorv32_pyverilog.v | dataflow (top `picorv32`) | 200.0 s +/- 36.1 s | 215.2 s | 159.8 s | 2335 MiB |
| picorv32_netlist.v | parse | 15.6 s +/- 3.8 s | 17.1 s | 9.4 s | 49 MiB |
| picorv32_netlist.v | dataflow (top `picorv32`) | 91.2 s +/- 7.2 s | 91.9 s | 79.4 s | 1027 MiB |

Measured 2026-12-13 while other simulations ran on the same machine (WSL load
average about 15 on 10 logical CPUs), which explains the spread. The minimum is
the closest estimate of an uncontended run.

Pyverilog output, for comparing result sizes: PicoRV32 gives 8 module
definitions and 420 dataflow bindings; the netlist gives 1 definition and
68,438 bindings.

## Method

- Wall time: `hyperfine`, one warmup and five measured runs; mean, median and
  minimum of those five. A task slower than 300 s is reported from a single run.
- Peak RSS: GNU time, one run.
- Inputs are copied to a temporary directory on the WSL filesystem.
- Times include Python startup and parser table loading: on a one-line module a
  whole run takes about 0.6 s.
- Dataflow includes parsing. For the netlist it also reads `bench/cells.v`.

Commands, with `pyverilog` installed for `$PYTHON`:

```sh
scripts/fetch_corpus.sh
bench/normalize_for_pyverilog.sh corpus/picorv32/picorv32.v corpus/normalized/picorv32_pyverilog.v
bench/make_netlist.sh
bench/compare_pyverilog.sh corpus/normalized/picorv32_pyverilog.v picorv32
bench/compare_pyverilog.sh corpus/netlist/picorv32_netlist.v picorv32 bench/cells.v
```
