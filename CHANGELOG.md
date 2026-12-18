# Changelog

Notable changes to verilox, in the format of
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/). verilox follows
semantic versioning as the guide's Stability chapter describes. Each release
lists its deprecations, removals, breaking changes and behavior changes.

## 0.1.0 - 2026-12-16

First release, as a Rust crate and a Python package.

### Added

- Preprocessor, lexer and lossless parser for Verilog-2005 and the
  synthesizable part of SystemVerilog. Verification constructs are skipped
  with a warning.
- Elaboration: parameters, generate blocks, packages, interfaces and types,
  with the width and signedness of every signal. Gate-level netlists work
  with a cell library or with undefined cells as black boxes.
- Dataflow: drivers, fan-in and fan-out, registers with clocks and resets,
  latches, memories, state machines, and lint for multiple drivers,
  latches, combinational loops, undriven and unused signals. Loops are
  unrolled and tasks followed where they are called, with a warning for a
  loop whose iterations are not known and a call that cannot be followed.
- Elaboration without expanding instances (`expand` off), which holds each
  module once per set of parameter values and keeps large netlists small.
- Output as normalized Verilog, elaborated Verilog, RTLIL for Yosys, with
  memories, and JSON.
- `Rewriter`: renames, port changes and insertions that keep the rest of
  the source file byte for byte.
- Python bindings with type stubs, for CPython 3.10 and newer.
