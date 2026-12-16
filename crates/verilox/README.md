# verilox

Verilog and SystemVerilog parser, elaborator and dataflow analyzer in Rust.

verilox turns synthesizable RTL or a gate-level netlist into a design you
can query: module hierarchy, resolved parameters, signal widths, drivers
and loads, registers, latches, memories and state machines. It also edits
source files without touching their formatting, and writes designs back out
as Verilog or as RTLIL for Yosys. It needs no external tools.

```toml
[dependencies]
verilox = "0.1"
```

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

| Module | Contents |
|---|---|
| `syntax` | preprocessor, lexer and a lossless syntax tree |
| `elab` | instances with resolved parameters, widths and signedness |
| `analysis` | drivers, cones, registers, memories, state machines and lint |
| `codegen` | Verilog, elaborated Verilog and RTLIL output |
| `rewrite` | edits to the source that keep its formatting |
| `diag` | diagnostics with stable codes |

It reads Verilog-2005 and the synthesizable part of SystemVerilog:
packages, interfaces, structs, enums, generate blocks, type parameters and
assignment patterns. Classes, assertions and covergroups are skipped with a
warning.

This crate re-exports the stage crates (`verilox-syntax`, `verilox-hir`,
`verilox-elab`, `verilox-analysis`, `verilox-codegen` and others); depend on
`verilox` rather than on them directly.

- API documentation: <https://docs.rs/verilox>
- Guide, including the
  [Rust library](https://github.com/ranaumarnadeem/verilox/blob/main/docs/src/library.md)
  and [Stability](https://github.com/ranaumarnadeem/verilox/blob/main/docs/src/stability.md)
  chapters: <https://github.com/ranaumarnadeem/verilox/tree/main/docs/src>
- Python package: <https://pypi.org/project/verilox/>

Licensed under the Apache License, Version 2.0.
