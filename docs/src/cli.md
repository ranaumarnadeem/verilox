# Command line

The `verilox` binary is not published to crates.io. Build it from a
checkout with `cargo build --release -p verilox-cli`, or install it with
`cargo install --path crates/verilox-cli`.

All commands take source files, `-I` include directories, `-D` macros,
`-f` file lists, and Verilog-style `+incdir+` and `+define+` arguments.
Commands that elaborate also take `--top` (repeatable; by default every
module that is never instantiated becomes a top), `-v` library files whose
modules are never tops, and `--blackbox-unknown` for gate-level netlists
whose cells are not defined.

Diagnostics go to standard error. The exit code is 0 without errors, 1 with
errors and 2 when the command itself is wrong (a missing file, an unknown
option).

| Command | Output |
|---|---|
| `verilox parse` | diagnostics only |
| `verilox preprocess` | expanded source |
| `verilox dump-cst` | syntax tree |
| `verilox elab [--dump\|--dump-json]` | instances, parameters, ports, generate scopes, signals |
| `verilox hier` | instance tree |
| `verilox dataflow [--json\|--dot]` | drivers and readers, registers, latches, memories, cones |
| `verilox cone --signal top.y [--fanout]` | fan-in (or fan-out) of one signal |
| `verilox fsm [--dot]` | state machines: states, reset state, transitions |
| `verilox emit [--elaborated \| --rtlil]` | normalized or elaborated Verilog, or RTLIL for Yosys |

## Examples

```sh
verilox elab --top picorv32 --dump picorv32.v
verilox hier --top ibex_top -f ibex.f -v prim_flop.sv
verilox dataflow --top top --json design.sv > dataflow.json
verilox cone --signal top.u_core.pc_q design.sv
verilox emit --elaborated --top top design.sv > flat.sv
verilox emit --rtlil --top top design.sv > top.il
```

`--dump-json` and `dataflow --json` write versioned JSON, described in
[JSON output](json.md).
