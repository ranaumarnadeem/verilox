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

## Quick start in Python

```python
import verilox

design = verilox.compile(["top.sv"], top=["top"])
for d in design.diagnostics:
    print(f"{d.file}:{d.line}: {d.code} {d.message}")

for inst in design.instances():
    print(inst.path, inst.definition, inst.parameters)

dataflow = design.dataflow()
for drv in dataflow.drivers("top.busy"):
    print(drv.signal, "=", drv.value)
for reg in dataflow.registers():
    print(reg.signal, "is clocked by", reg.clock)
for fsm in dataflow.state_machines():
    print(fsm.signal, "has the states", ", ".join(fsm.states))
```

## Quick start in Rust

```rust
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut sources = verilox::Sources::default();
    sources.files = vec!["top.sv".into()];
    let compiled = verilox::compile(&sources)?;
    for d in &compiled.diagnostics {
        eprintln!("{}", d.render(&compiled.db));
    }
    for id in compiled.design.preorder() {
        let inst = &compiled.design[id];
        println!("{} ({})", inst.path, inst.definition);
    }
    println!("{} registers", compiled.dataflow().registers.len());
    Ok(())
}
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
| Rename signals, change ports, insert logic | `verilox.Rewriter` | `rewrite::Rewriter` |
| Write Verilog, as written or elaborated | `design.emit()`, `design.emit_elaborated()` | `codegen::emit`, `codegen::emit_elaborated` |
| Export to Yosys | `design.emit_rtlil()` | `codegen::emit_rtlil` |
| Export JSON | `to_json()` | `elab::to_json`, `analysis::to_json` |
| Walk the lossless syntax tree | | `syntax::parse` |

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
when the cells are not defined. `expand=False` keeps netlists with many
instances small.

**Can Yosys synthesize SystemVerilog through verilox?**
Yes. `design.emit_rtlil()` in Python and `codegen::emit_rtlil` in Rust write
the elaborated design as RTLIL, which Yosys reads with `read_rtlil`.
[Writing Verilog](docs/src/codegen.md) lists what has no RTLIL form.

**Is verilox a simulator or a synthesis tool?**
No. It reads, analyzes, edits and writes designs.

**Is the API stable?**
verilox is before 1.0. `0.1.z` releases stay compatible with each other,
and `0.2.0` may break the API. See [Stability](docs/src/stability.md).

## Documentation

- [Rust library](docs/src/library.md) and the
  [API reference](https://docs.rs/verilox)
- [Python API](bindings/python/python/verilox/__init__.pyi), as a typed stub
- [Dataflow, state machines and lint](docs/src/dataflow.md)
- [Writing and editing Verilog](docs/src/codegen.md)
- [Coming from Pyverilog](docs/src/pyverilog.md)
- [Diagnostic codes](docs/diagnostics.md)
- [JSON output](docs/src/json.md)
- [Changelog](CHANGELOG.md)

## Contributing

Questions and ideas are welcome in
[Discussions](https://github.com/ranaumarnadeem/verilox/discussions); report
bugs as [issues](https://github.com/ranaumarnadeem/verilox/issues).

Setup, required checks and code rules are in
[CONTRIBUTING.md](CONTRIBUTING.md), the tests in [TESTING.md](TESTING.md).
Everyone taking part follows the [code of conduct](CODE_OF_CONDUCT.md).

## License

Licensed under the [Apache License, Version 2.0](LICENSE). See [NOTICE](NOTICE).

Unless you explicitly state otherwise, any contribution intentionally submitted
for inclusion in verilox by you, as defined in the Apache-2.0 license, shall be
licensed as above, without any additional terms or conditions.
