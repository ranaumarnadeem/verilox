# Changelog

Notable changes to verilox, in the format of
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/). verilox follows
semantic versioning as the guide's Stability chapter describes. Each release
lists its deprecations, removals, breaking changes and behavior changes.

## Unreleased

### Added

- `Compiled::netlist` gives the design as modules of nets and instances, to look
  around in and to write as Verilog. What else a module does, such as an `always`
  block, is in `Module::logic` as text that follows its nets. `Design.netlist()`
  in Python, with the edits below as methods of modules, nets and instances.
- `Netlist` can be edited: modules, ports, nets and instances added, removed and
  renamed, pins connected and disconnected, cells swapped, parameters and
  assignments set. An edit that breaks a rule is refused with an `EditError`.
- `Module::terminals` lists the drivers and loads of a bit of a net, and
  `Netlist::insert_buffer` and `remove_buffer` put a cell in front of loads and
  take it out. `Netlist::set_direction` tells the direction of a pin of a cell
  that the design does not define, and `Netlist::read_liberty` reads those of a
  cell library from its Liberty file.
- `Netlist::flatten` replaces instances by what is in them, `uniquify` gives
  every instance a module of its own. `flatten_instance` and `make_unique` do
  it for one, `keep_only` removes the modules that are not in use.
- `Rewriter.replace` puts a text in place of an expression, a statement, a data
  type, an item, or a declaration in a block, function or task, in Rust and
  Python.
- `SourceDb::files`, every file with its id.
- Ports of an old-style header that stand for expressions, such as
  `module m({a, b}, .lo(d[3:0]), d[7:4])`. A port without a name is `port$1`,
  by its position. One over `inout` ports is an `inout` port, which elaborated
  Verilog joins with them by `tran`. The module does not see the name of such a
  port: in `module m(.b({a, b}))` its own signal `b` is `b$inner` in the design.
- Variables of named blocks in procedures read from outside by their path, such as
  `blk.count`, `u.blk.count` or `u.g[0].blk.count`.
- `tran`, `rtran` and `alias` connect nets both ways, in the dataflow and in
  RTLIL. The dataflow followed one way, RTLIL refused them. `Origin::Joined` is
  the origin of such a driver, `joined <instance>` in JSON.
- `Definition::timescale`. Both forms of Verilog output keep timescales.
- A pull or weak driver counts where the other drivers of its net are z, as in
  `tri1 t; assign t = en ? a : 1'bz;`. It was unknown, and RTLIL refused it.
- `` `unconnected_drive`` gives open input ports their value, in every output.
  `Definition::unconnected_drive` has it.

### Changed

- A type or parameter declared twice at the top level of a file is an error.
- `Rewriter` refuses to rename a name that the text of another edit uses, and
  such a text after the rename. The text kept the old name.
- A loop in an `initial` block that waits, by a delay or an event, or calls a
  system task such as `$display`, is unrolled up to 4096 times, no longer 65536.
- A module with a parameter that needs a value is no top module, when others are.
- `` `` `` next to a blank in a macro joins nothing, as in other tools.
- A path into another top module is not followed (`W-UNFOLLOWED`), no error.
- `W-WIDTH-TRUNC` counts the written size of a constant that is added,
  subtracted or multiplied: `a * b + 16'd100` needs 16 bits.

### Fixed

- Both forms of Verilog output wrote `a <= #1 4'd5;` as `a <= #14'd5;`, and
  `#1 0 + b` as `#10 + b`.
- Elaborated Verilog lost the delay, strength and pull of a net declared with a
  value, as in `wire #2 w = a;` or `tri0 t = a;`, and the `automatic` of a module.
- Elaborated Verilog wrote imports outside modules before the packages that they
  name, and both forms wrote an edge `(??)` of a primitive as `(? ?)` and names
  such as `bit` of older Verilog, which are keywords now, without a backslash.
- `tri1 t = en ? a : 1'bz;` lost the pull, without a warning.
- A declaration after an argument of an old-style function, as in `input v; reg
  [7:0] v;`, hid the value of the argument, which was unknown or 0.
- A type used between its forward typedef and the typedef that completes it was
  one bit wide.
- An implicit net of an assignment was another net in each generate block after
  it, and one under `` `default_nettype wand`` or `wor` was a plain wire.
- `defparam top.u.W = W;` in a module `top` with its own parameter `W` went to
  that one, and the instance kept its default.
- A `defparam` inside a generate loop that starts with the name of the loop, and a
  `.*` for a header with an empty place, gave errors.
- Macros: `` `n`` with a parameter `n` uses the macro that the argument names, as
  in `` `define WIDTH(n) `n``_WIDTH``.
- Values of directives can come from macros, as in `` `timescale `UNIT/1ps``, and
  stand on a later line.
- Errors for valid code: `new[n](a)`, a based number after a delay, as in
  `a = #1 'h5;`, specparams of a specify block, and skipped classes and programs
  that the rest of the design names.
- `compile` kept the tokens of all files until the design was done. The peak
  memory of a large netlist is a third lower, that of other designs up to a
  quarter.
- An input with a default was undriven when an instance left its place in an
  ordered list blank, as in `leaf u (, b, y)`. It has its default.
- `tri0` and `tri1` inputs were unknown when an instance left them open. They are 0
  and 1, also in RTLIL and elaborated Verilog.
- Elaborated Verilog left out the value that `` `unconnected_drive`` gives an input
  with a default that is connected as `.a()`.
- Two ports of an old-style header with the same name, as in `module m(a, b, a)`,
  shared one connection. The second is `port$3`, by its position.
- Elaborated Verilog wrote `wor` and `wand` ports as `wire`, so that two drivers
  gave x.
- Elaborated Verilog declared a name that is a keyword, such as `\begin `, without
  its backslash.
- Elaborated Verilog left out the blank that ends an escaped name in a path to an
  element of an instance array, such as `\cells.v [0].n`.
- Valid headers with port expressions or empty ports gave errors, and the ports
  after them were connected one place off.
- `emit` wrote headers with port expressions, or with widths from a parameter in
  the body, that no tool reads. It keeps such headers as they are.
- Elaborated Verilog declared a signal without a driver for each variable that a
  named block keeps.
- RTLIL: `a ==? b`, `a !=? b` and `a inside {b}` with a signal on the right in
  a branch of a `?:` had one bit instead of the width of the branch. With a
  constant condition the result was wrong, with others Yosys refused the file.
- RTLIL: `initial u.r = 3;` for a register `r` of the instance `u` drove the
  register with the constant. The register starts with it now, in a module of
  its own where instances start differently.
- RTLIL refused first values that a procedure computes from constants, such as
  `initial begin t = 5; k = t + 1; end`.
- `inside` with signed and unsigned values extended the operands of a signed
  value such as `s ? a : 40'sh5` or `a / d` as signed. All of them are unsigned
  then. This concerned the dataflow and RTLIL, not constants.
- Loops with too many rounds, such as the clocks `forever #5 clk = !clk;` and
  `for (i = 0; i < 1000000; i++) #5 clk = !clk;`, took up to several seconds and
  used up the rounds of the other loops in their module. These gave unknown
  values with `W-LOOP-UNROLL`, and memories that they fill had no known contents.
- A loop in an `initial` block that clears a memory of about 20,000 words or more
  did the same to the loops of the logic, such as one over the byte enables of
  the memory, and RTLIL refused the design.
- The time for an `else if` chain grows with its length, no longer with the
  square of it.

## 0.0.2 - 2026-12-28

Preview, as a Rust crate and a Python package. Any 0.0 release may change the
API.

### Added

- Preprocessor, lexer and lossless parser for Verilog-2005 and the
  synthesizable part of SystemVerilog. Verification constructs are skipped
  with a warning.
- Tagged unions and pattern matching, user-defined net types, `let`,
  `type()` comparisons and streaming concatenations.
- Elaboration: parameters, generate blocks, packages, interfaces and types,
  with the width and signedness of every signal. Gate-level netlists work
  with a cell library or with undefined cells as black boxes.
- Constant expressions and functions with integers of any width, real
  numbers, strings and arrays, and a warning for a constant that uses
  something verilox does not evaluate.
- Enum methods and array reduction methods, with their `with` clauses, and
  hierarchical references up and across the design.
- Errors for invalid code: redeclarations, variables with conflicting
  drivers, assignments to constants and expressions and procedural ones to
  nets, enum assignments without a cast, interface ports without an interface
  that fits them, unknown types, names that two package imports offer, and
  undeclared names and signals in constant expressions.
- Dataflow: drivers, fan-in and fan-out, registers with clocks, resets and
  sets, latches, memories and state machines, also of structure members and
  array elements, and through flip-flop modules. Loops are unrolled, and
  tasks and functions followed where they are called, with a warning for a
  loop whose iterations are not known and a task that cannot be followed.
- Queries for single bits: fan-in and fan-out with signals to stop at, and
  the path between two signals. Values as trees of operators with their
  widths, in which parts are shared, so that a loop such as a CRC keeps its
  value.
- The dataflow with some inputs fixed, such as a test mode.
- Lint for multiple drivers, latches, combinational loops, undriven bits,
  values that an assignment cuts off, also in called functions and tasks,
  unused signals, incomplete sensitivity lists, `case` items that an earlier
  one covers or no value matches, combinational blocks that read a variable
  before they assign it, blocking assignments that race with another clocked
  block, registers that an asynchronous reset leaves out or loads like a
  clock, initializers that run only once, constant selects outside a signal,
  comparisons with a constant that always have the same result, signed
  operands that an unsigned one keeps from being signed, and conditions or
  operands that are written twice.
- Clock domains, the data and resets that cross between them and how each
  crossing is protected, also whether the bits of a bus can arrive a cycle
  apart. Clocks can be given as the same.
- Checks for test: clocks and resets that no input controls, and scan chains
  in shift order.
- User-defined primitives as logic, latches and flip-flops, so that cell
  libraries show their registers and clocks. Instances of primitives need no
  name.
- A warning for what the dataflow does not follow, such as `force`, `tran`
  gates and waits inside an `always` block. RTLIL reports it as an error.
- Sources from files, from text in memory, also in place of a file, from the
  file lists of other tools and from library folders that are searched for
  missing modules, and values for parameters. A module or package that two of
  them define is reported.
- Chains of any length in `else if`, `?:`, `case` and operators, on a thread
  with any stack size.
- Elaboration without expanding instances (`expand` off), which holds each
  module once per set of parameter values and keeps large netlists small.
- Output as normalized Verilog, elaborated Verilog, RTLIL for Yosys, with
  memories, and JSON. The elaborated outputs report what they cannot write.
- RTLIL for interfaces, tristate and wired nets, streaming, recursive
  functions and tasks, and `$readmemh` and `$readmemb` files. A construct
  without an RTLIL form is written as x and reported.
- The syntax tree of each file with its comments, in Rust and Python.
- `Rewriter`: renames, port changes and insertions that keep the rest of
  the source file byte for byte.
- Python bindings with type stubs, for CPython 3.10 and newer. Objects work
  on any thread, and a thread pool compiles several designs at once.
- A guide with a tutorial, recipes with scripts to copy, and a reference.
  Tests run its examples and compare what they print.
