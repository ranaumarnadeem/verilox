# Changelog

Notable changes to verilox, in the format of
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/). verilox follows
semantic versioning as the guide's Stability chapter describes. Each release
lists its deprecations, removals, breaking changes and behavior changes.

## 0.1.0 - unreleased

First release, as a Rust crate and a Python package.

### Added

- Preprocessor, lexer and lossless parser for Verilog-2005 and the
  synthesizable part of SystemVerilog. Verification constructs are skipped
  with a warning.
- Tagged unions and pattern matching, user-defined net types, `let`,
  `type()` comparisons and streaming concatenations.
- Elaboration: parameters, generate blocks, packages, interfaces and types,
  with the width and signedness of every signal. Gate-level netlists work
  with a cell library or with undefined cells as black boxes.
- Enum methods and array reduction methods, with their `with` clauses, and
  hierarchical references up and across the design.
- Errors for invalid code: redeclarations, variables with conflicting
  drivers, procedural assignments to nets, enum assignments without a cast,
  unknown types and undeclared names in constant expressions.
- Dataflow: drivers, fan-in and fan-out, registers with clocks, resets and
  sets, latches, memories and state machines, also of structure members and
  array elements, and through flip-flop modules. Loops are unrolled and tasks followed where they are called,
  with a warning for a loop whose iterations are not known and a call that
  cannot be followed.
- Queries for single bits: fan-in and fan-out with signals to stop at, and
  the path between two signals. Values as trees of operators with their
  widths, in which parts are shared, so that a loop such as a CRC keeps its
  value.
- The dataflow with some inputs fixed, such as a test mode.
- Lint for multiple drivers, latches, combinational loops, undriven bits,
  unused signals, incomplete sensitivity lists, `case` items that are never
  chosen, and blocking assignments that race with another clocked block.
- Clock domains, the data and resets that cross between them and how each
  crossing is protected. Clocks can be given as the same.
- Checks for test: clocks and resets that no input controls, and scan chains
  in shift order.
- User-defined primitives as logic, latches and flip-flops, so that cell
  libraries show their registers and clocks. Instances of primitives need no
  name.
- A warning for what the dataflow does not follow, such as `force`, `tran`
  gates and waits inside an `always` block. RTLIL reports it as an error.
- Sources from files, from text in memory and from the file lists of other
  tools.
- Chains of any length in `else if`, `?:`, `case` and operators, on a thread
  with any stack size.
- Elaboration without expanding instances (`expand` off), which holds each
  module once per set of parameter values and keeps large netlists small.
- Output as normalized Verilog, elaborated Verilog, RTLIL for Yosys, with
  memories, and JSON. The elaborated outputs report what they cannot write.
- RTLIL for interfaces, tristate and wired nets, streaming, recursive
  functions and tasks, and `$readmemh` and `$readmemb` files. A construct
  without an RTLIL form is written as x and reported.
- `Rewriter`: renames, port changes and insertions that keep the rest of
  the source file byte for byte.
- Python bindings with type stubs, for CPython 3.10 and newer. Objects work
  on any thread, and a thread pool compiles several designs at once.
