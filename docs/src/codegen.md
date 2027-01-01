# Writing Verilog

verilox can write a design back in three ways, and hand the elaborated
design to Yosys as RTLIL.

**Reprint.** The syntax tree keeps every byte of the input, so printing it
gives back the file exactly, including comments, directives, odd spacing
and files with syntax errors. Tools that edit a file can change one node
and keep everything else untouched.

**Normalized source** (`codegen::emit`, `Design.emit()` in Python). One
statement per line, two-space indentation, comments dropped, parentheses
only where operator precedence needs them, literals and escaped names
exactly as written, typedef names kept, and non-ANSI module headers
rewritten as ANSI headers, except those with port expressions or with widths
from a parameter in the body. Macros appear expanded. Of the directives,
`` `timescale`` and `` `unconnected_drive`` stay.

**Elaborated design** (`codegen::emit_elaborated`,
`Design.emit_elaborated()`). One module for all instances with the same
contents, named after its parameter values and interfaces when a module of the
source gives several, parameters written as `localparam`s, generate blocks flattened with
their signals, instances, types and functions named by escaped hierarchical
names (`\g[0].t`), and instances pointing at the specialized modules. An enum
type that a module declares itself becomes a plain vector in a module that gets
it as a type parameter. Where that vector or a written out type does not fit,
as when an output drives an enum variable or a packed array has elements of a
signed type, the result carries an `E-EMIT-UNSUPPORTED` error: check
`diagnostics` before using `text`. Two cases are not reported: an enum read
from a signal of an interface that got its type as a parameter, and copies
between unpacked structures declared together without a type name.

The elaborated design keeps the attributes of modules, ports, signals,
instances and procedures, their values computed. It leaves out those of
continuous assignments and interfaces, where Yosys takes none, and those
whose value is not a constant.

Both emitted forms are checked to mean the same as their input: they
reparse without errors, normalized output elaborates to the same design,
slang accepts the elaborated one, and Yosys proves PicoRV32 (both forms) and
SERV (elaborated) equivalent.

## RTLIL for Yosys

`codegen::emit_rtlil` (`Design.emit_rtlil()` in Python) writes the
elaborated design in RTLIL, the text form of Yosys's netlist. Yosys then
synthesizes the design as verilox elaborated it, also after a script has
changed it. Yosys reads SystemVerilog itself since version 0.67, with
[sv-elab](https://github.com/povik/sv-elab), which was called yosys-slang
before. RTLIL needs neither that version nor a plugin.

The example `rtlil` prints it:

```sh
cargo run -p verilox --example rtlil -- mask_irq examples/status.sv
```

```text
...
module \mask_irq
...
  cell $and $and$2
...
end
```

Save the output as `mask_irq.il` for Yosys:

```sh
yosys -p "read_rtlil mask_irq.il; synth -top mask_irq"
```

Each operator becomes one Yosys cell at the width and signedness the LRM's
expression rules give it, procedures become RTLIL processes for Yosys's
`proc` passes, `unique` and `priority` cases carry `parallel_case` and
`full_case`, and instances with the same contents share one module. Edges
that one condition tests, as in `if (!a_n || !b_n)`, become one reset. A
black-box cell keeps the parameters it is given, a string as a string and an
unnamed one as `$1`, `$2` and so on, as Yosys's own frontend names them, and
pins connected by position have such names too. An array of black boxes with a
connection of several bits is left to Yosys, which splits it when it knows the
width of the port. A cell that has the name of another object, such as a net
`\u[0]`, keeps it, and the net gets a number at the end. An unpacked array is
written as a memory when nonblocking assignments of processes with one clock
edge write it at a run-time index, whole words or parts of them, and
everything that reads it reads one word. Other arrays are plain vectors.
The attributes of modules, signals, memories and instances are kept.
`codegen::emit_rtlil_with_sources` (`Design.emit_rtlil(src=True)`) also gives
each module, signal, cell and process its place in the source as `\src`,
which Yosys shows in its messages.
Initial values, from `initial` blocks or declarations such as
`reg q = 1'b0`, become init rules; a variable that nothing else drives keeps
its value as a constant, and the constants assigned to a memory, as a whole
or in a loop over its words, become a `$meminit` cell. A procedure can compute
the values from constants. A value for a register of an instance below, as in
`initial u.r = 3;`, goes into the module of that instance, and instances that
start differently get modules of their own.

Function calls are inlined, each as a process driving the result; tasks
and functions with output arguments become part of the process that calls
them. A read of a signal in an instance below becomes an output port on
every module along the way, named by its path, such as `\l.inner`; an
input port read this way leaves its module through a wire named
`\port.in`, unless the read follows whole signals to a source above.
An interface's signals are wires of the module that instantiates it, named
by instance, such as `\bus.data`, and its logic is written there; a module
it is passed to gets a port for each member of the modport, or each signal
without one, such as `\b.data`, an output where it or a module below drives
the signal. A signal referenced up or across the hierarchy becomes a port
named by its path, such as `\top.k`, on each module between the reader
and the closest instance above both, an output where it is written, or an
inout port where its own module drives it with z too. A module
that drives only some bits of such a signal gets the others through an input
of its own, such as `\b.data.in`. Instances of one module that mean different
signals by one name are reported. A loop
bounded by a signal unrolls until the widths of its operands decide the
condition, and a recursive function or task is expanded until constant arguments
end it, at most 64 calls deep. A continuous assignment that is z under a condition becomes a
`$tribuf` on its net, so several drivers and inout pads share it. The drivers
of a `wor` or `wand` net, outputs of instances included, are combined with or
and and; one that is z does not count, and a net without any other is 0 as
`wor` and 1 as `wand`. A module that drives a wired net of another one reads
it through an input too. A wired net with other drivers has no RTLIL form when
it is on an inout port that is driven inside, when an output or a net that can
be z drives it, or when a module above or beside its own does.
`$readmemh` and `$readmemb` set the starting contents, reading a
relative file name from the folder of the source file that calls them.
The enum methods `next` and `prev` compare with each value of the enum, the
reduction methods of a fixed-size array (`sum`, `product`, `and`, `or`,
`xor`) combine its elements, or the values a `with` clause maps them to, and
`$countones`, `$countbits`, `$onehot`, `$onehot0` and `$clog2` of a signal
become cells;
`$isunknown` is 0. Other methods with a `with` clause are reported.
Loops that do not unroll, calls that cannot be expanded and registers with
more than one clock edge have no RTLIL form: each is reported as
`E-RTLIL-UNSUPPORTED` and written as x. `scripts/equiv.sh <file> <top> rtlil`
proves the output equivalent to Yosys's own reading of a source it can
parse. `scripts/equiv_hier.py` proves a whole design equivalent to
sv-elab's reading, one instance at a time, which scales to processor
cores. Both are run with Yosys 0.61 and with the OSS CAD Suite build that the
nightly job in `.github/workflows/ci.yml` names.

## Editing source files

`verilox::rewrite::Rewriter` (`verilox.Rewriter` in Python) changes the
source files of a compiled design and leaves every byte it does not touch
as it was, comments and alignment included. It collects edits and
`finish` returns each changed file's new text; it writes nothing. Added
lines use the line ending of the file. In Python, write the text back with
`encoding="utf-8"` and `newline=""`, or Windows changes the line endings and
other characters again.

- `rename(module, old, new)` renames a name declared in the module: the
  declaration, every reference that resolves to it (a local of the same
  name in a function or block shadows it), end labels, hierarchical
  references from other modules (`u.old`, `g[0].u.old`, `module.old`,
  `defparam`s), and for a port or parameter the named connections and
  overrides in every instance. An implicit connection `.old` becomes
  `.new(old)`, and `u(.*)` in the module becomes `u(.old(new), .*)`. Text in
  branches that an `ifdef` leaves out stays as it is.
- `add_port(module, direction, type, name)` appends a port in the
  header's style: inline or one per line, ANSI, or a non-ANSI list entry
  with its declaration. Instances stay as they are: one with `.*` connects
  the port to the signal of its name.
- `remove_port(module, name)` removes the port, its non-ANSI declaration
  and its named connections. The port after it keeps a direction and type it
  inherited. Uses inside the module stay for you to edit.
- `insert(module, text)` adds items before `endmodule`, indented like the
  module's last item.
- `replace(node, text)` puts a text in place of an expression, a statement, a
  data type, an item, or a declaration in a block, function or task. `node` is
  from the syntax tree of the same design, in Rust from `library()`. An
  expression gets parentheses where the operators around it need them, and an
  empty text removes an item or a declaration with its attributes.

```rust
use verilox::rewrite::Rewriter;

let mut r = Rewriter::new();
r.rename(&compiled, "fifo", "wr_en", "push")?;
r.add_port(&compiled, "fifo", verilox::elab::Direction::Out, "logic", "full")?;
for (path, text) in r.finish(&compiled)? {
    std::fs::write(path, text)?;
}
```

The example `edit` renames a name, compiles the result before anything is
saved and prints the lines that change:

```sh
cargo run -p verilox --example edit -- sync2 meta first examples/blinker.sv
```

```text
line 3: logic first;
line 5: first <= d;
line 6: q    <= first;
```

[Change code with a script](recipes/edit.md) goes through the same steps in
Python.

Each call checks its edit and refuses it with a `RewriteError`, recording
nothing: a new name that is taken, already used or given by an earlier edit,
a hierarchical name it cannot follow, such as one that leads up the hierarchy
or through a generic interface port, a name that a `bind` uses, a type or item
that does not parse, an instance that connects the module by position or with
`.*` where the edit needs names, text that comes from a macro body, text of a
macro argument or included file that also stands for something else, or two
edits of the same text. A name written as a macro argument is renamed at
the macro's use. Names inside verification constructs, which verilox does
not parse, are renamed by spelling; a hierarchical path there is followed
when it has no index selects. `finish` refuses to change a file that is not
UTF-8, as text could not keep its other bytes. After a `replace` it also reads
the design again with the new text, and refuses a new syntax error.
