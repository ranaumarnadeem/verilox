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
rewritten as ANSI headers. Macros appear expanded.

**Elaborated design** (`codegen::emit_elaborated`,
`Design.emit_elaborated()`). One module per set of parameter values
(named after the values when a module has several), parameters written as
`localparam`s, generate blocks flattened with their signals, instances, types
and functions named by escaped hierarchical names (`\g[0].t`), and instances
pointing at the specialized modules. An enum type that a module declares
itself becomes a plain vector in a module that gets it as a type parameter.
Where that vector or a written out type does not fit, as when an output
drives an enum variable, the result carries an `E-EMIT-UNSUPPORTED` error:
check `diagnostics` before using `text`. Two cases are not reported: an enum
read from a signal of an interface that got its type as a parameter, and
copies between unpacked structures declared together without a type name.

Both emitted forms are checked to mean the same as their input: they
reparse without errors, normalized output elaborates to the same design,
slang accepts the elaborated one, and Yosys proves PicoRV32 (both forms) and
SERV (elaborated) equivalent.

## RTLIL for Yosys

`codegen::emit_rtlil` (`Design.emit_rtlil()` in Python) writes the
elaborated design in RTLIL, the text form of Yosys's netlist, so Yosys can
synthesize SystemVerilog it cannot read itself:

```rust
let rtlil = verilox::codegen::emit_rtlil(&compiled.design);
std::fs::write("top.il", rtlil.text)?;
```

```sh
yosys -p "read_rtlil top.il; synth -top top"
```

Each operator becomes one Yosys cell at the width and signedness the LRM's
expression rules give it, procedures become RTLIL processes for Yosys's
`proc` passes, `unique` and `priority` cases carry `parallel_case` and
`full_case`, and every specialization is one module. A black-box cell keeps
the parameters written on it, a string as a string and an unnamed one as
`$1`, `$2` and so on, as Yosys's own frontend names them. An unpacked array is
written as a memory when nonblocking assignments of processes with one clock
edge write it at a run-time index, whole words or parts of them, and
everything that reads it reads one word. Other arrays are plain vectors.
Initial values, from `initial` blocks or declarations such as
`reg q = 1'b0`, become init rules; a variable that nothing else drives keeps
its value as a constant, and a memory given its whole contents gets a
`$meminit` cell.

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
and the closest instance above both, an output where it is written. A loop
bounded by a signal unrolls until the widths of its operands decide the
condition, and a recursive function or task is expanded until constant arguments
end it, at most 64 calls deep. A continuous assignment that is z under a condition becomes a
`$tribuf` on its net, so several drivers and inout pads share it, and the
drivers of a `wor` or `wand` net are combined with or and and.
`$readmemh` and `$readmemb` set the starting contents, reading a
relative file name from the folder of the source file that calls them.
The enum methods `next` and `prev` compare with each value of the enum, the
reduction methods of a fixed-size array (`sum`, `product`, `and`, `or`,
`xor`) combine its elements, or the values a `with` clause maps them to, and
`$countones`, `$onehot`, `$onehot0` and `$clog2` of a signal become cells;
`$isunknown` is 0. Other methods with a `with` clause are reported.
Loops that do not unroll and calls that cannot be expanded have no RTLIL
form: each is reported as `E-RTLIL-UNSUPPORTED` and written as x. `scripts/equiv.sh <file> <top> rtlil`
proves the output equivalent to Yosys's own reading of a source it can
parse. `scripts/equiv_hier.py` proves a whole design equivalent to
yosys-slang's reading, one instance at a time, which scales to processor
cores.

## Editing source files

`verilox::rewrite::Rewriter` (`verilox.Rewriter` in Python) changes the
source files of a compiled design and leaves every byte it does not touch
as it was, comments and alignment included. It collects edits and
`finish` returns each changed file's new text; it writes nothing. Added
lines use the line ending of the file. In Python, write the text back with
`newline=""`, or Windows changes the line endings again.

- `rename(module, old, new)` renames a name declared in the module: the
  declaration, every reference that resolves to it (a local of the same
  name in a function or block shadows it), end labels, hierarchical
  references from other modules (`u.old`, `g[0].u.old`, `module.old`,
  `defparam`s), and for a port or parameter the named connections and
  overrides in every instance. An implicit connection `.old` becomes
  `.new(old)`.
- `add_port(module, direction, type, name)` appends a port in the
  header's style: inline or one per line, ANSI, or a non-ANSI list entry
  with its declaration.
- `remove_port(module, name)` removes the port, its non-ANSI declaration
  and its named connections. Uses inside the module stay for you to edit.
- `insert(module, text)` adds items before `endmodule`, indented like the
  module's last item.

```rust
use verilox::rewrite::Rewriter;

let mut r = Rewriter::new();
r.rename(&compiled, "fifo", "wr_en", "push")?;
r.add_port(&compiled, "fifo", verilox::elab::Direction::Out, "logic", "full")?;
for (path, text) in r.finish(&compiled)? {
    std::fs::write(path, text)?;
}
```

Each call checks its edit and refuses it with a `RewriteError`, recording
nothing: a new name that is taken or already used, a type or item that
does not parse, an instance that connects the module by position or with
`.*` where the edit needs names, text that comes from a macro body, or two
edits of the same text. A name written as a macro argument is renamed at
the macro's use. Names inside verification constructs, which verilox does
not parse, are renamed by spelling; a hierarchical path there is followed
when it has no index selects.
