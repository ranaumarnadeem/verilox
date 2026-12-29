# verilox: Verilog and SystemVerilog parser for Python and Rust

[![CI](https://github.com/ranaumarnadeem/verilox/actions/workflows/ci.yml/badge.svg)](https://github.com/ranaumarnadeem/verilox/actions/workflows/ci.yml)
[![PyPI](https://img.shields.io/pypi/v/verilox)](https://pypi.org/project/verilox/)
[![crates.io](https://img.shields.io/crates/v/verilox)](https://crates.io/crates/verilox)
[![docs.rs](https://img.shields.io/docsrs/verilox)](https://docs.rs/verilox)
[![License](https://img.shields.io/badge/license-Apache--2.0-blue)](LICENSE)

verilox is an open-source library that parses, elaborates and analyzes
synthesizable Verilog and SystemVerilog. It turns RTL or a gate-level
netlist into a design you can query from Python or Rust: module hierarchy,
resolved parameters, signal widths, drivers, registers, latches, memories
and state machines. It also edits source files without touching their
formatting, and writes designs back out as Verilog or as RTLIL for Yosys.

It is written in Rust, needs no external tools, and is a modern alternative
to Pyverilog that reads SystemVerilog.

## Install

```sh
pip install verilox     # Python 3.10 or newer
cargo add verilox       # Rust 1.88 or newer
```

Python wheels cover Linux (x86-64, arm64), macOS (Intel, Apple silicon) and
Windows (x86-64).

## Quick start

Save this as `blink.sv`:

```systemverilog
// blink.sv
module blink (input logic clk, rst_n, start, output logic led);
  typedef enum logic {IDLE, RUN} state_t;
  state_t     state;
  logic [2:0] count;

  always_ff @(posedge clk or negedge rst_n)
    if (!rst_n) begin
      state <= IDLE;
      count <= '0;
    end else if (state == IDLE) begin
      if (start) state <= RUN;
    end else begin
      count <= count + 1'b1;
      if (count == 7) state <= IDLE;
    end

  assign led = (state == RUN);
endmodule
```

In Python:

```python
import verilox

design = verilox.compile(["blink.sv"], top=["blink"])
for d in design.diagnostics:
    print(d)
for inst in design.instances():
    print(inst.path, "is a", inst.definition)

dataflow = design.dataflow()
for reg in dataflow.registers():
    print(f"{reg.signal}: {reg.width} bit, clock {reg.clock}")
for fsm in dataflow.state_machines():
    for t in fsm.transitions:
        print(t.source, "->", t.target, "when", " and ".join(t.when))
print(dataflow.fan_in("blink.led"))
```

```text
blink is a blink
blink.state: 1 bit, clock blink.clk
blink.count: 3 bit, clock blink.clk
IDLE -> RUN when blink.start
RUN -> IDLE when (blink.count == 7)
['blink.state']
```

The [tutorial](docs/src/tutorial.md) goes on from here. In Rust:

```rust
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut sources = verilox::Sources::default();
    sources.files = vec!["blink.sv".into()];
    let compiled = verilox::compile(&sources)?;
    for d in &compiled.diagnostics {
        eprintln!("{}", d.render(&compiled.db));
    }
    for id in compiled.design.preorder() {
        let inst = &compiled.design[id];
        println!("{} is a {}", inst.path, inst.definition);
    }
    let dataflow = compiled.dataflow();
    for fsm in verilox::analysis::state_machines(&compiled.design, &dataflow) {
        println!("a state machine with {} states", fsm.states.len());
    }
    println!("{} registers", dataflow.registers.len());
    Ok(())
}
```

```text
blink is a blink
a state machine with 2 states
2 registers
```

## What you can do with it

| Task | Python | Rust |
|---|---|---|
| Check files for errors | `design.diagnostics` | `compiled.diagnostics` |
| Walk the hierarchy with resolved parameters | `design.instances()` | `design.preorder()` |
| Find what drives a signal and what reads it | `dataflow.drivers(path)`, `readers(path)` | `dataflow.drivers_of(signal)`, `readers_of` |
| Trace fan-in and fan-out cones, also of single bits | `dataflow.fan_in(path)`, `fan_out(path)` | `dataflow.fan_in(signal)`, `fan_in_bits` |
| Find a path between two signals | `dataflow.path(source, target)` | `dataflow.path` |
| See the design with some inputs fixed | `dataflow.with_constants(values)` | `dataflow.with_constants` |
| Check clock domain and reset crossings | `dataflow.clock_crossings()` | `dataflow.clock_crossings` |
| Check clocks and resets for test, follow scan chains | `dataflow.test_issues()`, `scan_chain(output)` | `dataflow.test_issues`, `scan_chain` |
| List registers with clocks, resets and enables | `dataflow.registers()` | `dataflow.registers` |
| List latches and memories with their ports | `dataflow.latches()`, `memories()` | `dataflow.latches`, `memories` |
| Extract state machines | `dataflow.state_machines()` | `analysis::state_machines` |
| Find multiple drivers, latches, loops, races and undriven bits | `dataflow.diagnostics` | `dataflow.diagnostics` |
| Read a large netlist module by module | `verilox.compile(files, expand=False)` | `Sources::expand` |
| Rename signals, change ports, insert and replace code | `verilox.Rewriter` | `rewrite::Rewriter` |
| Write Verilog, as written or elaborated | `design.emit()`, `design.emit_elaborated()` | `codegen::emit`, `codegen::emit_elaborated` |
| Export to Yosys | `design.emit_rtlil()` | `codegen::emit_rtlil` |
| Export JSON | `to_json()` | `elab::to_json`, `analysis::to_json` |
| Walk the lossless syntax tree | `design.syntax()` | `compiled.library()` |

## Supported language

- **Verilog-2005:** modules, parameters and `defparam`, generate blocks,
  functions and tasks, gates and user-defined primitives.
- **SystemVerilog (IEEE 1800):** packages, interfaces and modports, structs,
  unions, enums and typedefs, `always_ff`, `always_comb` and
  `always_latch`, type parameters, casts, `inside` and assignment patterns.
- **Gate-level netlists:** with a cell library, or with undefined cells as
  black boxes.
- **Skipped with a warning:** classes, assertions, covergroups and other
  verification constructs.

PicoRV32 and Ibex parse and elaborate without errors, which a nightly job
checks.

## verilox and Pyverilog

| | verilox | Pyverilog 1.3.0 |
|---|---|---|
| Language | Verilog-2005 and SystemVerilog | Verilog |
| Unmodified PicoRV32 | parses | syntax errors |
| Preprocessing | built in | runs Icarus Verilog |
| Implementation | Rust, with Python bindings | Python |
| Editing a design | edits the source, formatting and comments kept | regenerates the source from its tree |
| PicoRV32 dataflow | well under a second | tens of seconds to minutes |

The last row uses a copy of PicoRV32 adapted so that Pyverilog can read it.
[Coming from Pyverilog](docs/src/pyverilog.md) maps each Pyverilog call to
verilox.

## Questions

**Does verilox support SystemVerilog?**
Yes, the synthesizable part of it. Verification code in the same files is
skipped with a warning.

**Does it need Icarus Verilog, Yosys or another tool?**
No. The preprocessor, parser and elaborator are part of the library.

**Can it read gate-level netlists?**
Yes. Pass the cell library with `libraries`, or set `blackbox_unknown=True`
when the cells are not defined. Registers, clocks and scan chains need the
library. `expand=False` keeps netlists with many instances small. See
[Work with a gate-level netlist](docs/src/recipes/netlist.md).

**Can Yosys synthesize SystemVerilog through verilox?**
Yes. `design.emit_rtlil()` in Python and `codegen::emit_rtlil` in Rust write
the elaborated design as RTLIL, which Yosys reads with `read_rtlil`. Yosys can
also read SystemVerilog itself since version 0.67, with
[sv-elab](https://github.com/povik/sv-elab). RTLIL needs neither that version
nor a plugin. [Writing Verilog](docs/src/codegen.md) lists what has no RTLIL
form.

**Is verilox a simulator or a synthesis tool?**
No. It reads, analyzes, edits and writes designs.
[Is verilox the right tool?](docs/src/choosing.md) says which other tool fits
which job.

**Is the API stable?**
The 0.0 releases are previews, and each may change the API. From 0.1.0 on,
`0.1.z` releases stay compatible with each other, and `0.2.0` may break it.
See [Stability](docs/src/stability.md).

## Documentation

Start here:

- [Your first design in ten minutes](docs/src/tutorial.md)
- [Is verilox the right tool?](docs/src/choosing.md), and what to do when
  something does not work
- [Coming from Pyverilog](docs/src/pyverilog.md)

Recipes, with scripts to copy:

- [List modules, ports and connections](docs/src/recipes/hierarchy.md)
- [Find out where a bit gets its value](docs/src/recipes/trace.md)
- [Check code in continuous integration](docs/src/recipes/lint-ci.md)
- [Change code with a script](docs/src/recipes/edit.md)
- [Review clocks, resets and crossings](docs/src/recipes/clocks.md)
- [Work with a gate-level netlist](docs/src/recipes/netlist.md)
- [Change a gate-level netlist](docs/src/recipes/edit-netlist.md)

Reference:

- [Names, paths and results](docs/src/names.md)
- [Python API](bindings/python/python/verilox/__init__.pyi), as a typed stub;
  `help(verilox)` shows the same text
- [Rust library](docs/src/library.md) and the
  [API reference](https://docs.rs/verilox)
- [How verilox works](docs/src/introduction.md), stage by stage
- [Syntax tree](docs/src/syntax.md)
- [Dataflow, state machines and lint](docs/src/dataflow.md)
- [Writing and editing Verilog](docs/src/codegen.md)
- [Diagnostic codes](docs/diagnostics.md)
- [JSON output](docs/src/json.md)
- [Conformance](docs/src/conformance.md), measured with sv-tests
- [Changelog](CHANGELOG.md)

## Contributing

Questions and ideas are welcome in
[Discussions](https://github.com/ranaumarnadeem/verilox/discussions); report
bugs as [issues](https://github.com/ranaumarnadeem/verilox/issues).

Pull requests start from the branch `dev` and go to `dev`. Setup, required
checks and code rules are in [CONTRIBUTING.md](CONTRIBUTING.md), the tests in
[TESTING.md](TESTING.md).
Everyone taking part follows the [code of conduct](CODE_OF_CONDUCT.md).

## License

Licensed under the [Apache License, Version 2.0](LICENSE). See [NOTICE](NOTICE).

Unless you explicitly state otherwise, any contribution intentionally submitted
for inclusion in verilox by you, as defined in the Apache-2.0 license, shall be
licensed as above, without any additional terms or conditions.
