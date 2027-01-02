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

A module, interface, primitive or package that two source files define is
reported, and the last definition is used. A definition in a source file wins
over one in a library without a report.

`Sources::texts` takes source text that is not in a file, with the name that
diagnostics give it. A text named after a file is read in place of that file,
so an edit can be compiled before it is saved: where `files` or `libraries`
name the file, where a source includes it and where a library folder has it.
When nothing leads to the file, the text is one more source.
`Sources::read_file_list` adds what a file list for `-f`
of other tools names: sources, `+incdir+`, `+define+`, `-v` libraries, `-y`
library folders with `+libext+`, `-G` parameters, further lists and
environment variables. Other options in it are ignored.

`Sources::parameters` sets parameters from outside the design, as pairs of a
name and a constant expression: `WIDTH` is a parameter of the top modules, and
`u_core.g[1].DEPTH` one of an instance below them. The expression can use
packages, and the text of a string has its quotes, as in `"\"fast\""`. A name
that no top module has is an error.

A module, interface or package that no file defines is read from the file of
its name in `Sources::library_dirs`, with the ending `.v` or `.sv` unless
`Sources::library_extensions` names others.

`Compiled` holds the source database (for rendering diagnostics), the
elaborated `Design` and every diagnostic, and can be sent to other threads.
Its method `library` returns the definitions with their syntax trees, which
stay on the thread that asked for them. Index a `Design` with an `InstanceId`
for an instance, or walk them all with `Design::instances`; a `SignalId` names
an instance and the index of one of its signals. Both IDs are valid only for
the design that produced them.

`attributes` of an `Instance`, `Port` or `Signal` has the `(* ... *)`
attributes of its declaration with their values, and
`Instance::module_attributes` those of the module.
A parameter, dimension or generate condition can use a name or a function
that verilox does not evaluate, such as `$urandom`. `W-CONST-UNKNOWN` names it
there, and its bits are x, or 0 in a 2-state type. An x written in the source
is a value like any other and gives no message. A signal in such a place is
an error, `E-NOT-CONST`.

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

## Netlists

In Python see [Change a gate-level netlist](recipes/edit-netlist.md).

`Compiled::netlist` gives the design as a `Netlist`: its modules, each held
once for all its instances, with their nets, instances, assignments between
nets, and what else they do as logic.

```rust,ignore
let netlist = compiled.netlist()?;
let top = &netlist[netlist.tops()[0]];
let net = top.net("n42").ok_or("no such net")?;
for c in top.connections(net) {
    println!("{} {}[{}]", top[c.instance].name, c.pin, c.bit);
}
std::fs::write("out.v", netlist.verilog())?;
```

A `NetId` or `InstanceId` is an index into its module, a `ModuleId` into the
netlist. The pins of an instance hold a `NetBit` for each bit: a bit of a net, a
constant or nothing.

A built-in gate such as `nand` is an instance with the pins `0`, `1` and so on.
One without a name gets one, such as `gate_1`.

`Module::logic` gives what a module does besides connecting instances and nets,
each item as Verilog: an assignment with an operator, a process, a gate with a
delay. The text follows its nets: it has the new name of a renamed net, and
moves with the module when that is flattened. An input that is connected to an
expression, as in `.A(~n)`, gets a net such as `u1_A` and an assignment in the
logic. An instance with an interface is logic too.

An array of a cell that the design does not define is one instance with a
`range()`, since the width of its ports is not known.

A module with interface ports or default values of ports is held as text as a
whole: `Module::is_text` tells, and it has its ports only.

Generate blocks are gone, their nets and instances are named by the path, as in
`\g[0].u `, and a module with several sets of parameters is one module for each.
`Netlist::verilog` writes new text, without the comments and the layout of the
source.

The methods of `Netlist` edit it. This puts a buffer between a net and what
reads it:

```rust,ignore
let top = netlist.module("top").ok_or("no such module")?;
let net = netlist[top].net("n42").ok_or("no such net")?;
let loads = netlist[top].terminals(net, 0).loads;
let buffer = netlist.add_instance(top, "BUF", "fix_1")?;
netlist.insert_buffer(top, &loads, buffer, "A", "Y")?;
netlist.set_cell(top, buffer, "BUF_X4")?;
```

`Module::terminals` lists the drivers and the loads of a bit: ports, pins,
assignments and logic. The direction of a pin of an undefined cell is not known,
so it is in the list `unknown` until the Liberty file of the cell library or
`Netlist::set_direction` tells it:

```rust,ignore
netlist.read_liberty(&std::fs::read("cells.lib")?)?;
netlist.set_direction("MACRO", "D", Direction::In)?;
```

`read_liberty` reads the directions of pins, buses, bundles and supply pins, and
nothing else. A pin for which the file has none stays unknown. Files packed with
gzip have to be unpacked before.

`insert_buffer` can take some of the loads only, and any cell that has an input
and an output. `remove_buffer` takes one out again. It does not look at what the
cell does. Logic can only change to another net where it uses a net of one bit.

`flatten` puts what is in the instances of a module in their place, down to the
cells. A net `n` in the instance `u` becomes `\u.n `, and so do parameters,
types and functions. An instance stays when its module is held as text, or when
logic in it names something by a path, or an `inout` port that is not connected
to one net. `flatten_instance` does it for one instance.

`uniquify` gives every instance below a module a module of its own, with names
such as `half_1`, and `make_unique` one instance, to edit it alone. `keep_only`
removes the modules that are no longer in use:

```rust,ignore
netlist.flatten(top)?;
netlist.keep_only(&[top])?;
```

An edit that does not fit is refused with an `EditError`, and the netlist stays
as it was: a name that is in use, a pin of another width, a net that is removed
while something is connected to it, a module that would contain itself. So is a
new name for something that a path in the logic of a module leads to. IDs stay
valid until the thing itself is removed.

## Examples

These programs are in
[crates/verilox/examples](https://github.com/ranaumarnadeem/verilox/tree/main/crates/verilox/examples)
and run in a checkout of the repository. Each is a page of code to copy from.

`hierarchy` walks the instances and prints them with their parameters:

```sh
cargo run -p verilox --example hierarchy -- examples/blinker.sv
```

```text
blinker (blinker) LIMIT=9
  u_sync (sync2)
```

`drivers` finds a signal by name and prints what drives it and what it depends on:

```sh
cargo run -p verilox --example drivers -- status.next examples/status.sv
```

```text
status.next[2:0] <- (status.clear ? status.active : (status.flags | status.active))[2:0]
status.next[3] <- (status.test_mode ? 1'b1 : (status.clear ? status.active : (status.flags | status.active))[3])
depends on: status.clear, status.test_mode, status.irq, status.mask, status.flags
```

`lint` joins the diagnostics of `Compiled` with those of the dataflow:

```sh
cargo run -p verilox --example lint -- examples/timer.sv
```

```text
.../examples/timer.sv:14:21: warning[W-WIDTH-TRUNC]: assignment truncates 8-bit value to 6 bits
.../examples/timer.sv:17:3: warning[W-LATCH-INFERRED]: latch inferred for 'timer.busy'
```

`syntax` walks the syntax trees, which keep the whole text of a file, also what
elaboration drops. It prints the comments, except those in directives, in macro
calls and in text that `` `ifdef`` leaves out, whose tokens have other kinds.

```sh
cargo run -p verilox --example syntax -- examples/stream/producer.sv
```

```text
.../producer.sv:1: // producer.sv
.../producer.sv:13: // count the words that were taken
```

`netlist` counts the cells of a netlist and prints it as Verilog:

```sh
cargo run -p verilox --example netlist -- examples/netlist/counter.v
```

```text
// 2 DFF
// 1 INV
// 1 NAND2
// 2 XOR2
module counter(
  input clk,
  input en,
  output [1:0] q
);
...
  INV u3(
    .A(n2),
    .Y(n3)
  );
...
endmodule
```

`edit` and `rtlil` are in [Writing Verilog](codegen.md).
