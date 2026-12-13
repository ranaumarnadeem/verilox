# Writing Verilog

verilox can write a design back in three ways.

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
