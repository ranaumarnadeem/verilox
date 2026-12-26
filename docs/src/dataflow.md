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
  the same procedure, or left by a loop before that ran to its end, decide how
  often they run, also when a signal can end them early; `repeat` with a
  constant count; `foreach` over an array of fixed size. What any other loop
  assigns is unknown, over every signal it reads, with a warning
  (`W-LOOP-UNROLL`).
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
- A value that nests more than 65536 levels deep becomes unknown over the bits
  it reads, with `W-UNFOLLOWED`.
- These have an unknown value or condition, with `W-UNFOLLOWED`: a pull on a
  net with other drivers, `force` and procedural `assign`, `iff` in a list of
  events, and an event control or `wait` after the start of an `always`
  block. `tran` gates and `alias` are followed one way.

Registers are reported with their clock, asynchronous reset (a condition on a
signal of the sensitivity list that loads a constant), synchronous reset,
enables and next value. Further asynchronous resets, such as a set, are in
`other_resets`; each applies when the ones before it do not. The clock is the
bit or expression in the event control, `ck[0]` or `clk & en`, with its edge;
`posedge ~clk` is given as the falling edge of `clk`. In a process that waits
for several edges, the clock is the one its body does not test, and there is
none when that leaves more than one. Unpacked arrays written through a
run-time index in a clocked process are reported as memories with their write
and read ports; a write port has the bits of the word it writes, for byte
enables.

A register in a module that only stores what its parent gives it, such as a
flip-flop of a library, is known in the design by the net that its output
drives. The listing shows both, `top.state_ff.dout as top.state`.
`Dataflow::nets` in Rust and `Register.nets` in Python give these nets, and
the register's own signal for every other register.

Bits have the names and indices of the declaration: `top.r.state`,
`top.table[2]`, `top.q[7:4]`.

## Values

An operator has the width and signedness that the assignment gives it, and
extends operands with fewer bits, with their sign when it is signed and with
zeros otherwise. A comparison extends the narrower side. Everywhere else,
missing bits are zeros. `{4{a}}` is `a` four times.

A value of more than 65536 terms, such as one that a loop uses twice in every
step, is written with names for the parts it uses several times:

```text
(let $1 = ((top.a << 1) ^ (top.a >> 3)), $2 = (($1 << 1) ^ ($1 >> 3)) in ...)
```

In Python, `Driver.expr` is the value as a tree of `Expr` objects with
their operator, operands and width; `next_expr`, `enable_exprs` and
`clock_expr` are the same for a register. In Rust, values are `NodeRef`s,
which give a `Node` and can be copied at no cost. Equal values are equal keys
of a dictionary or a map in both languages. Code that follows operands should
use one to remember the parts it has seen, as a value can use a part more
often than a program can visit.

## State machines

A register, or a structure member or array element of one, is a state
machine when every value it can load is a constant or its own value, chosen
by comparing the register with constants. The
next-state logic may be in the same clocked process or in a combinational
signal the register loads (`state <= next_state`). When a flip-flop module
stores the state, the state machine is found in the parent, with the net that
holds the state. `state_machines` lists the states (enum constants when the
register has an enum type), the reset state and each transition with the
conditions it needs besides the current state:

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

## Cones and paths

The fan-in of a signal is the set of inputs, register outputs and undriven
signals it depends on through combinational logic; the fan-out of a signal
is the set of top-level outputs and registers it reaches. Both cross module
boundaries through port connections and interfaces. In netlists with
undefined cells, a cell's outputs are taken from standard-cell pin names
(`Y`, `Q`, `Z`, ...) and cells with a clock pin or `D`/`Q` pins are
sequential.

Both also take a range of bits, and follow each bit through selects,
concatenations, shifts and bitwise operators. A list of signals to stop at
makes a cone end earlier.

`path` gives the drivers by which a value gets from one signal to another,
by a way with the fewest drivers, optionally through registers.

```python
dataflow.fan_in("top.sum[3:0]", bits=True, stop=["top.stall"])
for step in dataflow.path("top.addr", "top.hit") or []:
    print(step.location, step.signal, "=", step.value)
```

## Fixed values

`with_constants` returns the dataflow while some signals or bits have fixed
values. What follows from them is constant too, and branches that cannot be
taken are gone, so every other query answers for that mode of the design.
Calls of functions are not evaluated:

```python
functional = dataflow.with_constants({"top.test_mode": 0, "top.scan_en": 0})
```

A latch that can only load one value counts as having it. The diagnostics
stay those of the design without fixed values.

## Clock domains and crossings

`clock_domains` groups registers and memories by clock. A divided clock
belongs to the domain of the register that makes it, and a gated clock to
that of the clock it gates. Two top-level inputs are two clocks. Name the
ones that the same clock drives in `same`, which `clock_crossings` takes too:

```python
dataflow.clock_domains(same=[["top.clk", "top.clk_always_on"]])
```

A gated or divided clock in `same` stands for the clock it comes from, and a
selected one for all the clocks it is chosen from, so those become one domain
too.

`clock_crossings` lists what gets from the registers of one domain to those of
another through combinational logic, with the protection it found:

| Protection | Meaning |
|---|---|
| `synchronizer` | each bit goes straight into a register that only loads the next one; for a reset, a chain that shifts a constant in and has that reset itself |
| `enable` | loaded only under conditions that registers of the receiving domain make, which have to hold it off while it changes |
| `none` | anything else |

Bits that are synchronized side by side can still arrive one cycle apart,
which the list does not check. Top-level inputs, latches and black boxes have
no known clock and are left out.

## Test checks

`test_issues` lists clocks and asynchronous resets that no top-level input
controls directly: gated, derived and constant clocks, resets that depend on
registers or latches, and resets that are always active. `scan_chain` follows
a chain back from its output and returns its bits in shift order, or the bit
where it breaks. Fix the test mode and scan enable first:

```python
test = dataflow.with_constants({"top.test_mode": 1, "top.scan_en": 1})
for issue in test.test_issues():
    print(issue.kind, issue.source, len(issue.registers))
print(test.scan_chain("top.scan_out").complete)
```

## Lint

| Code | Meaning |
|---|---|
| `W-MULTI-DRIVER` | the same bits have more than one driver |
| `W-LATCH-INFERRED` | combinational logic keeps a value on some path |
| `W-COMB-LOOP` | a combinational path from a bit back to itself |
| `W-LOOP-UNROLL` | a loop runs a number of times that is not known, or over 4096 times (256 when a signal can end it) |
| `W-UNFOLLOWED` | a call, an assignment target or another construct whose effect is not known, or known only in part |
| `W-CASE-COVERED` | a `case` item is never chosen, because an earlier one covers it |
| `W-SENSITIVITY` | the sensitivity list of a combinational block lacks a signal, or bits of one, that the block reads |
| `W-RACE` | a clocked block assigns with `=` what another one reads on the same clock edge |
| `W-UNDRIVEN` | a signal, or bits of one, is read but never driven |
| `N-UNUSED` | a signal is driven but never read |
