# Writing Verilog

verilox can write a design back in three ways, and hand the elaborated
design to Yosys as RTLIL.

**Reprint.** The syntax tree keeps every byte of the input, so printing it
gives back the file exactly, including comments, directives, odd spacing
and files with syntax errors. Tools that edit a file can change one node
and keep everything else untouched.

**Normalized source** (`verilox emit`). One statement per line, two-space
indentation, comments dropped, parentheses only where operator precedence
needs them, literals and escaped names exactly as written, typedef names
kept, and non-ANSI module headers rewritten as ANSI headers. Macros appear
expanded.

**Elaborated design** (`verilox emit --elaborated`). One module per set of
parameter values (named after the values when a module has several),
parameters written as `localparam`s, generate blocks flattened with their
signals and instances named by escaped hierarchical names (`\g[0].t`), and
instances pointing at the specialized modules.

Both emitted forms are checked to mean the same as their input: they
reparse without errors, normalized output elaborates to the same design,
and `scripts/equiv.sh` proves PicoRV32 equivalent with Yosys.

## RTLIL for Yosys

`verilox emit --rtlil` writes the elaborated design in RTLIL, the text form
of Yosys's netlist, so Yosys can synthesize SystemVerilog it cannot read
itself:

```sh
verilox emit --rtlil --top top design.sv > top.il
yosys -p "read_rtlil top.il; synth -top top"
```

Each operator becomes one Yosys cell at the width and signedness the LRM's
expression rules give it, procedures become RTLIL processes for Yosys's
`proc` passes, `unique` and `priority` cases carry `parallel_case` and
`full_case`, and every specialization is one module. Unpacked arrays are
written as plain vectors, so Yosys does not infer memories from them.

Function calls are inlined, each as a process driving the result. A read
of a signal in an instance below becomes an output port on every module
along the way, named by its path, such as `\l.inner`. References up or
across the hierarchy, interfaces and loops that do not unroll have no
RTLIL form yet: each is reported as `E-RTLIL-UNSUPPORTED` and written as
x. `scripts/equiv.sh <file> <top> rtlil` proves the output equivalent to
Yosys's own reading of a source it can parse.
