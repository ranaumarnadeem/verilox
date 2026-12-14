# verilox

A fast parser, elaborator and analyzer for synthesizable Verilog and
SystemVerilog. It preprocesses, parses and elaborates a design, then reports
the instance hierarchy, drivers and loads, registers, latches, memories and
state machines, and can write normalized Verilog back out.

```toml
[dependencies]
verilox = "0.5"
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
        println!("{} ({})", inst.name, inst.definition);
    }
    let dataflow = compiled.dataflow();
    println!("{} registers", dataflow.registers.len());
    Ok(())
}
```

This crate re-exports the stage crates (`verilox-syntax`, `verilox-hir`,
`verilox-elab`, `verilox-analysis`, `verilox-codegen` and others); depend on
`verilox` rather than on them directly.

- API documentation: <https://docs.rs/verilox>
- Guide, including the
  [Rust library](https://github.com/ranaumarnadeem/verilox/blob/main/docs/src/library.md)
  and [Stability](https://github.com/ranaumarnadeem/verilox/blob/main/docs/src/stability.md)
  chapters: <https://github.com/ranaumarnadeem/verilox/tree/main/docs/src>
- Command line and Python package: <https://github.com/ranaumarnadeem/verilox>

Licensed under the Apache License, Version 2.0.
