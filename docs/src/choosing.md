# Is verilox the right tool?

verilox is a library for scripts and tools that ask questions about
synthesizable Verilog and SystemVerilog, or change it. It fits when you want
to:

- list modules, ports, parameters and connections of a design or a netlist,
- find what drives a signal, which registers and state machines there are, or
  where a value crosses between clocks,
- check code for latches, loops and similar mistakes,
- rename signals, change ports or insert logic without losing comments,
- swap cells, insert buffers or flatten a netlist,
- write a design out with its parameters applied, for a tool that reads less.

Other tools fit better for other work:

| You want to | Use |
|---|---|
| Run a design or its testbench | a simulator, such as Verilator or Icarus Verilog |
| Turn a design into gates | a synthesis tool, such as Yosys. Since version 0.67 it reads SystemVerilog with [sv-elab](https://github.com/povik/sv-elab) |
| Check testbenches, classes and assertions, or test a file against the whole standard | [slang](https://sv-lang.com), which covers all of SystemVerilog and has Python bindings |
| Prove that two designs are the same | an equivalence checker, such as the one in Yosys |

verilox skips classes, assertions and other verification code with a warning.
If a script needs what is inside them, verilox is the wrong choice. It also
knows no delays, and reports nothing about timing or area.

It works well next to those tools. [Writing Verilog](codegen.md) describes the
output for Yosys, and [Coming from Pyverilog](pyverilog.md) helps with old
scripts.

## When something does not work

Mistakes in a design never raise an exception. If a result is empty or odd,
look at `design.diagnostics` first:

```python
import verilox

def errors(design):
    return [f"{d.code}: {d.message}" for d in design.diagnostics if d.severity == "error"]
```

**`TypeError` for a string passed to a list argument.** Every sequence
argument to `verilox.compile` takes a list, even for one item. For example:
`verilox.compile(["top.sv"], top=["top"])`. Passing `"top.sv"` instead of
`["top.sv"]` raises a `TypeError` with an example of the expected list.

**Unknown top module.** No file defines the name in `top`. The design is empty
then:

```python
design = verilox.compile(texts={"cpu.sv": "module cpu; endmodule"}, top=["top"])
print(errors(design), design.tops)
```

```text
["E-UNKNOWN-MODULE: unknown top module 'top'"] []
```

**Unknown module.** Add the file that defines it, name its folder in
`library_dirs`, or use `blackbox_unknown=True` for cells without a model:

```python
source = {"cpu.sv": "module cpu; alu u (); endmodule"}
print(errors(verilox.compile(texts=source)))
print(errors(verilox.compile(texts=source, blackbox_unknown=True)))
```

```text
["E-UNKNOWN-MODULE: unknown module 'alu'"]
[]
```

**Include file not found.** verilox looks in the folder of the file that
includes it and in `include_dirs`:

```python
source = {"cpu.sv": '`include "defs.svh"\nmodule cpu; endmodule'}
print(errors(verilox.compile(texts=source)))
```

```text
["E-INCLUDE-NOT-FOUND: cannot find include file 'defs.svh' (searched: no directories)"]
```

**Undefined macro.** A macro is known from its definition on, so the file that
defines it comes first. If it has to be set from outside, use
`defines={"WIDTH": "8"}`:

```python
cpu = "module cpu (output logic [`WIDTH-1:0] y); endmodule"
defs = "`define WIDTH 8"
print(errors(verilox.compile(texts={"cpu.sv": cpu, "defs.svh": defs}))[0])
print(errors(verilox.compile(texts={"defs.svh": defs, "cpu.sv": cpu})))
```

```text
E-MACRO-UNDEFINED: undefined macro 'WIDTH'
[]
```

**`KeyError` from a query.** [Names, paths and results](names.md) shows how to
write the path of a signal.

**No registers in a netlist.** The cells need their models. See [Work with a
gate-level netlist](recipes/netlist.md).

If verilox rejects correct code or gives a wrong answer, please [open an
issue](https://github.com/ranaumarnadeem/verilox/issues) with a small example.
