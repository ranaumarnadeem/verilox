# Rust library

The `verilox` crate re-exports the stage crates (`syntax`, `hir`, `elab`,
`analysis`, `codegen`, `diag`, `span`) and adds `compile`, which runs
preprocessing, parsing and elaboration over a set of files:

```rust,ignore
let mut sources = verilox::Sources::default();
sources.files = vec!["design.sv".into()];
sources.tops = vec!["top".into()];
let compiled = verilox::compile(&sources)?;
for d in &compiled.diagnostics {
    eprintln!("{}", d.render(&compiled.db));
}
```

Option structs such as `Sources` start from `Default` and gain fields in
later releases, so set their fields one by one. `compile` fails with a
`CompileError` only when a file cannot be read; errors in the design are
diagnostics.

The files, then the libraries, are read in order as one compilation unit:
a macro defined in one is defined in those after it, so a file of defines
comes first. Other directives, such as `` `default_nettype``, apply to the
file they are in.

`Sources::texts` takes source text that is not in a file, with the name that
diagnostics give it. `Sources::read_file_list` adds what a file list for `-f`
of other tools names: sources, `+incdir+`, `+define+`, `-v` libraries, further
lists and environment variables. Other options in it are ignored.

`Compiled` holds the source database (for rendering diagnostics), the
elaborated `Design` and every diagnostic, and can be sent to other threads.
Its method `library` returns the definitions with their syntax trees, which
stay on the thread that asked for them. Index a `Design` with an `InstanceId`
for an instance, or walk them all with `Design::instances`; a `SignalId` names
an instance and the index of one of its signals. Both IDs are valid only for
the design that produced them.

`Sources::expand` is on by default: the `Design` has every instance, and
equal ones share their lists. With it off, each module is elaborated once
for each set of parameter values, which keeps netlists with millions of
instances small. Such a module is an instance without a parent, and
`Instance::module` of the instances inside it names the module that holds
their children and processes. Everything else is as in the expanded design:
parameters, widths and connections, `emit_elaborated` and `emit_rtlil`, and
`process_drivers` for what the processes of one module drive. A module
whose names reach an instance above it is elaborated once more for each
different meaning they have. `analyze` needs the expanded design, as it
follows signals through ports.

Enums that grow as the language coverage does, and structs the library
fills in, are `#[non_exhaustive]`: match them with a `_` arm and read their
fields. See [Stability](stability.md) for what the API promises.

## Bits and cones

`SignalBits` is a range of bits of a signal. `SignalBits::find` turns a name
such as `top.r.state` or `top.q[7:4]` into one, with the declared members and
indices, and `name` gives the name back. The bit queries of `Dataflow` take
it: `drivers_of_bits`, `readers_of_bits`, `fan_in_bits`, `fan_out_bits`,
`path`, `with_constants` and `scan_chain`. See [Dataflow](dataflow.md) for
what each answers.

## Instance tree

```rust,ignore
{{#include ../../crates/verilox/examples/hierarchy.rs:9:}}
```

## What drives a signal

```rust,ignore
{{#include ../../crates/verilox/examples/drivers.rs:11:}}
```

Both are in `crates/verilox/examples` and run with
`cargo run -p verilox --example <name> -- <arguments>`.
