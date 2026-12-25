# Dataflow

The dataflow analysis (`analysis::analyze`, `Design.dataflow()` in Python)
runs every process of the elaborated design symbolically and reports, for
each bit range of each signal, the value it receives in terms of the values
signals had before the process ran.

- Blocking assignments are substituted in order, so `t = a & b; t = t | c;
  y = t;` gives `y <- ((a & b) | c)` and no loop through `t`.
- Nonblocking assignments read the old values, so a register swap has no
  combinational path.
- `if` and `case` become `(cond ? a : b)`; a `unique` statement is marked
  `unique` because its conditions exclude each other.
- A path that does not assign the target is written `hold`. In
  combinational logic that is a latch (`W-LATCH-INFERRED`, unless written
  with `always_latch`); in a clocked process it is the register's enable.
- Constant conditions from parameters are folded, so branches a
  configuration turns off do not show up as dependencies.
- A variable declared with a value, `logic [3:0] k = 4'h5;`, gets it from
  an `initial` driver, as from an `initial` block.
- Loops are unrolled: `for`, `while` and `do`-`while` when constants set in
  the same procedure, or left by a loop before that ran to its end, decide
  how often they run, also when a signal can end them early; `repeat` with a constant count; `foreach` over an array of
  fixed size. What any other loop assigns is unknown, over every signal it
  reads, with a warning (`W-LOOP-UNROLL`).
- `break`, `continue` and `disable` of an enclosing block guard the
  statements they skip.
- A task, a void function or a function with output arguments is followed
  where it is called: it drives its outputs and the signals it assigns by
  name. A call that cannot be followed, such as of a recursive task, a task
  of an interface or one with delays, is reported (`W-UNFOLLOWED`).
- A call of any other function keeps its name, `f(a, b)`. The signals it
  reads by name stand after its arguments.
- A combinational write at a run-time index changes every element the index
  can name, each when the index has its value. Bits past the end of the
  vector, element or member it selects from are not written.
- A `case` is complete when its labels cover every selector value, or when
  it is `unique`, `priority` or marked `(* full_case *)`.
- The table of a user-defined primitive becomes logic, a latch or a register
  with its clock, set and reset, for inputs of 0 and 1. The output of any
  other table, such as a toggle flip-flop, is unknown over its inputs.
- `iff` after a clock edge is the register's enable.
- `pullup`, `pulldown`, `tri0` and `tri1` give a constant to a net that has
  no other driver.
- These have an unknown value or condition, with `W-UNFOLLOWED`: a pull on a
  net with other drivers, `force` and procedural `assign`, `iff` in a list of
  events, and an event control or `wait` after the start of an `always`
  block. `tran` gates and `alias` are followed one way.

Registers are reported with their clock, asynchronous reset (a condition on
a signal of the sensitivity list that loads a constant), synchronous reset,
enables and next value. The clock is the bit or expression in the event
control, `ck[0]` or `clk & en`, with its edge; `posedge ~clk` is given as
the falling edge of `clk`. In a process that waits for several edges, the
clock is the one its body does not test, and there is none when that leaves
more than one. Unpacked arrays written through a run-time index in
a clocked process are reported as memories with their write and read ports;
a write port has the bits of the word it writes, for byte enables.

## State machines

A register is a state machine when every value it can load is a constant
or its own value, chosen by comparing the register with constants. The
next-state logic may be in the same clocked process or in a combinational
signal the register loads (`state <= next_state`). `state_machines` lists
the states (enum constants when the register has an enum type), the reset
state and each transition with the conditions it needs besides the current
state:

```text
top.state: states IDLE, RUN, WAIT, reset IDLE
  IDLE -> RUN when top.start
  RUN -> WAIT when top.done
  RUN -> IDLE when !top.done && !top.start
  WAIT -> IDLE
```

Conditions are simplified along each path: branches a path already decides
are left out, and constant operands from parameters are folded. `fsm_dot`
draws the state graphs.

## Cones

The fan-in of a signal is the set of inputs, register outputs and undriven
signals it depends on through combinational logic; the fan-out of a signal
is the set of top-level outputs and registers it reaches. Both cross module
boundaries through port connections and interfaces. In netlists with
undefined cells, a cell's outputs are taken from standard-cell pin names
(`Y`, `Q`, `Z`, ...) and cells with a clock pin or `D`/`Q` pins are
sequential.

## Lint

| Code | Meaning |
|---|---|
| `W-MULTI-DRIVER` | the same bits have more than one driver |
| `W-LATCH-INFERRED` | combinational logic keeps a value on some path |
| `W-COMB-LOOP` | a combinational path from a bit back to itself |
| `W-LOOP-UNROLL` | a loop runs a number of times that is not known, or over 4096 times (256 when a signal can end it) |
| `W-UNFOLLOWED` | a call, an assignment target or another construct whose effect is not known, or known only in part |
| `W-UNDRIVEN` | a signal is read but never driven |
| `N-UNUSED` | a signal is driven but never read |
