# Rust library

The `verilox` crate re-exports the stage crates (`syntax`, `hir`, `elab`,
`analysis`, `codegen`, `diag`, `span`) and adds `compile`, which runs
preprocessing, parsing and elaboration over a set of files:

```rust,ignore
let compiled = verilox::compile(&verilox::Sources {
    files: vec!["design.sv".into()],
    tops: vec!["top".into()],
    ..verilox::Sources::default()
})?;
for d in &compiled.diagnostics {
    eprintln!("{}", d.render(&compiled.db));
}
```

`Compiled` holds the source database (for rendering diagnostics), the
library of definitions with their syntax trees, the elaborated `Design` and
every diagnostic. Instances live in an arena and are addressed by
`InstanceId`; signals by `SignalId` (instance and index).

## Instance tree

```rust,ignore
{{#include ../../crates/verilox/examples/hierarchy.rs:10:}}
```

## What drives a signal

```rust,ignore
{{#include ../../crates/verilox/examples/drivers.rs:11:}}
```

Both are in `crates/verilox/examples` and run with
`cargo run -p verilox --example <name> -- <arguments>`.
