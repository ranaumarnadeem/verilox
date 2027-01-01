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
  an `initial` driver, as from an `initial` block. So do the members of a
  structure whose type gives them a default.
- Loops are unrolled: `for`, `while` and `do`-`while` when constants set in
  the same procedure, or left by a loop before that ran to its end, decide how
  often they run, also when a signal can end them early; a `for` that counts
  by one from a signal of up to 256 values; `repeat` with a constant count;
  `foreach` over an array of fixed size. What any other loop assigns is
  unknown, over every signal it reads, with a warning (`W-LOOP-UNROLL`).
- `break`, `continue` and `disable` of an enclosing block or label guard the
  statements they skip. A loop or function that ends at the first match reads
  like an `else if` chain: `(v[0] ? 0 : (v[1] ? 1 : 2))`.
- Tasks and functions are followed where they are called. A task or a
  function with output arguments drives its outputs and the signals it
  assigns by name. A call of a task that cannot be followed, such as of a
  recursive one or one with delays, is reported (`W-UNFOLLOWED`).
- A call or an increment behind `&&`, `||` or `?:` changes something only when
  it is evaluated: `y = a && f(b, c);` assigns the output `c` when `a` is
  true.
- A `ref` argument is the variable it is given. An element or a local
  variable is copied in and out instead, which is reported (`W-UNFOLLOWED`)
  when the call reaches it in a second way.
- A call of a recursive function keeps its name, `f(a, b)`. The signals it
  reads by name stand after its arguments. So does a call more than 32 calls
  deep, or after 262,144 statements of functions in one process.
- A static variable of a block that a process reads before it assigns it, or
  assigns with `<=`, keeps its value: it is a register or latch of its own,
  `top.block.name`, or `top.name` when its block has no name.
- A static variable of a task or function that changes, or whose initializer
  reads a signal, has an unknown value when the call starts (`W-UNFOLLOWED`).
- Without `automatic` every local variable with an initializer is static.
  `W-INIT-ONCE` reports it, unless the first statement that uses it sets it.
- A combinational write at a run-time index changes every element the index
  can name, each when the index has its value. Bits past the end of the
  vector, element or member it selects from are not written. When it can reach
  more than 64 places, the value is unknown (`W-UNFOLLOWED`).
- Statements after a blocking assignment read its value, and where a path has
  none, the one that the variable had before the process ran. This includes
  memories: `if (we) mem[wa] = d; q = mem[ra];` loads `d` when `we` is set and
  the addresses are equal.
- An item of a concatenation assigned to an unpacked array, `a = {x, '1}`, is
  one element, extended or cut to its width, unless it is an array of such
  elements itself. The standard leaves the width of an unsized literal open
  there; it fills the element.
- An assignment pattern can be a target, `'{a, b} = s`. Its parts have the
  widths of the elements they get; others are not followed (`W-UNFOLLOWED`).
- A `case` is complete when its labels cover every value that the selector can
  have, also with the wildcards of `casez`, `casex` and `inside` and the ranges
  of `inside`, or when it is `unique`, `priority` or marked
  `(* full_case *)`.
- A `unique if` or `priority if` without a last `else` is complete in
  combinational logic: the last branch is taken when the others are not. In a
  clocked process registers keep their value then, as in simulation.
- The table of a user-defined primitive becomes logic, a latch or a register
  with its clock, set and reset, for inputs of 0 and 1. The output of any
  other table, such as a toggle flip-flop, is unknown over its inputs.
- `iff` after a clock edge is the register's enable.
- `pullup`, `pulldown`, `tri0` and `tri1` give a constant, and a driver weaker
  than `strong` its value, to a net while its other drivers are z.
- An input that an instance leaves open has its default, unless the instance
  writes `.p()`. Without one it has the value of its net type, `tri0` or `tri1`,
  or that of `` `unconnected_drive``. The pull of an input that is connected is
  not followed, with `W-UNFOLLOWED`.
- An `inout` port and the net connected to it are one net. The net has a
  driver from the port when the module or one below it drives the port, and
  the port has one from the net when something else drives the net. `tran`
  gates and `alias` make nets one net in the same way.
- The drivers of a `wor`, `wand`, `trior` or `triand` net are listed as they
  are; the net has their or, or their and.
- A value that nests more than 65536 levels deep becomes unknown over the bits
  it reads, with `W-UNFOLLOWED`.
- Every other expression that is not followed has an unknown value with
  `W-UNFOLLOWED`, such as a call in a continuous assignment of a function that
  writes a variable of the module.
- These have an unknown value or condition, with `W-UNFOLLOWED`: a pull or weak
  driver on an `inout` port, or on a net where it is not known when the other
  drivers are z, `force` and procedural `assign`, `iff` in a list of events,
  and an event control or `wait` after the start of an `always` block. `tranif`
  gates are followed one way.
- A port of an old-style header that stands for `inout` ports, or for ports of
  different directions, is one net with them, as an `inout` connection is. A
  variable among ports of different directions is not followed, with
  `W-UNFOLLOWED`.

Registers are reported with their clock, asynchronous reset (a condition that
an edge of the sensitivity list makes true and that loads a constant),
synchronous reset, enables and next value. Further asynchronous resets, such
as a set, are in `other_resets`; each applies when the ones before it do not.
The clock is the bit or expression in the event control, `ck[0]` or
`clk & en`, with its edge; `posedge ~clk` is given as the falling edge of
`clk`. In a process that waits for several edges, the clock is the one its
body does not test, and there is none when that leaves more than one. Unpacked
arrays written through a run-time index in a clocked process are reported as
memories with their write and read ports; a write port has the bits of the
word it writes, for byte enables.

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
missing bits are zeros. `{4{a}}` is `a` four times. The position in `a[i]` is
an index of the declared range, a signed number when `i` is signed.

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
by testing the register: with `==`, `>=`, `inside` or `casez`, by single bits
as in `case (1'b1) state[0]: ...`, or by a signal such as
`assign idle = state == IDLE`. The next-state logic may be in the same clocked
process, in combinational signals (`state <= next_state`) or in a module of
its own. When a flip-flop module stores the state, the state machine is found
in the parent, with the net that holds the state. Not listed are registers
that are written one bit at a time (`state[RUN] <= 1`), registers of one bit
without an enum type, and those whose next value has more paths than can be
followed, a few hundred thousand.

`state_machines` lists the states (enum constants when the register has an
enum type), the reset state and each transition with the conditions it needs
besides the current state. What a second asynchronous reset or an initial
value loads is a state too:

```text
top.state: states IDLE, RUN, WAIT, reset IDLE
  IDLE -> RUN when top.start
  RUN -> WAIT when top.done
  RUN -> IDLE when !top.done && !top.start
  WAIT -> IDLE
```

Conditions are simplified along each path: branches that the path or the
state it starts from already decides are left out, and constant operands from
parameters are folded. A state machine whose transitions have more than four
million conditions together is not listed. `fsm_dot` draws the state graphs.

## Cones and paths

The fan-in of a signal is the set of inputs, register outputs and undriven
signals it depends on through combinational logic; the fan-out of a signal
is the set of top-level outputs and registers it reaches. Both cross module
boundaries through port connections and interfaces. An interface port of a
top module gets an interface with the default parameters, where what the
design does not drive counts as an input.

In netlists with undefined cells, the pins with these names of standard cells
are outputs, with or without a number at the end: `Y`, `Z`, `ZN`, `X`, `O`,
`OUT`, `Q`, `QN`, `Q_N`, `QB`, `DO`, `DOUT`, `RDATA`, `CO`, `COUT`, `SUM`,
`HI`, `LO`, `GCLK` and `ECK`. `S` is the sum of an adder, and an input where
the cell has another result, as a mux has. Of pins by position the first is
the output. All other pins are inputs. A cell with a clock pin or `D` and `Q`
pins is sequential. A net on a cell of which no pin is known to be an output
is not reported as undriven or unused. Each element of an array of undefined
cells drives its part of a connection that has a multiple of their number of
bits.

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
taken are gone, so every other query answers for that mode of the design:

```python
functional = dataflow.with_constants({"top.test_mode": 0, "top.scan_en": 0})
```

A latch that can only load one value counts as having it. The diagnostics
stay those of the design without fixed values.

## Clock domains and crossings

`clock_domains` groups registers and memories by clock. A divided clock
belongs to the domain of the register that makes it, and a gated clock to
that of the clock it gates. A clock that a multiplexer, an index or gates such
as `(a & s) | (b & ~s)` select stands for all the clocks it is chosen from.
Two top-level inputs are two clocks, and an oscillator that is a black box is
one too. Name the ones that the same clock drives in `same`, which
`clock_crossings` takes too:

```python
dataflow.clock_domains(same=[["top.clk", "top.clk_always_on"]])
```

A gated or divided clock in `same` stands for the clock it comes from, and a
selected one for all the clocks it is chosen from, so those become one domain
too.

Nothing in `a & b`, or in a black box with two inputs, says which of the two
is the clock. An operand from a latch or register that waits for the other one
is an enable. Otherwise the clock is the operand that also clocks something
itself or is named in `same`, or else the one in the most gated clocks; when
that is no answer either, both count. Two clocks that are only used behind
gates with the same enable therefore look like one. Name them to tell them
apart, as in `same=[["top.clk_a"], ["top.clk_b"]]`.

`clock_crossings` lists what gets from the registers of one domain to those of
another through combinational logic, with the protection it found. A register
that gates or selects a clock of another domain crosses to everything that
this clock loads.

| Protection | Meaning |
|---|---|
| `synchronizer` | each bit goes straight into a register that only loads the next one; for a reset, a chain of two or more that shifts a constant in and has that reset itself |
| `skewed` | each bit has a synchronizer, but several bits cross that are of the same signal, or that one register loads although one of them makes the next value of another, and are not seen to hold a number in Gray code, so those that change together can arrive a cycle apart |
| `enable` | loaded only under conditions that registers of the receiving domain make, which have to hold it off while it changes |
| `none` | anything else |

A number is in Gray code when each bit that crosses is loaded with the
exclusive or of two neighboring bits of the same value, `n ^ (n >> 1)`, and
all of them load at the same time. Registers that only delay the number, a
reset to a constant and each element of an array on its own are fine too. It
is not checked that the number changes by one at a time. Different signals
that are synchronized apart and used together, and one signal that is
synchronized more than once, are not checked. Top-level inputs, latches and
black boxes have no known clock and are left out.

## Test checks

`test_issues` lists clocks and asynchronous resets that no top-level input
controls directly: gated, derived and constant clocks, resets that depend on
registers or latches or that only a black box makes, and resets that are
always active. `scan_chain` follows a chain back from its output and returns
its bits in shift order, or the bit where it breaks. Fix the test mode and
scan enable first:

```python
test = dataflow.with_constants({"top.test_mode": 1, "top.scan_en": 1})
for issue in test.test_issues():
    print(issue.kind, issue.source, len(issue.registers))
print(test.scan_chain("top.scan_out").complete)
```

## Lint

| Code | Meaning |
|---|---|
| `W-MULTI-DRIVER` | the same bits have more than one driver that never lets go with z, on a net that does not combine its drivers, also through a run-time index or from an `initial` block next to `always_comb` |
| `W-LATCH-INFERRED` | combinational logic keeps a value on some path |
| `W-COMB-LOOP` | a combinational path from a bit back to itself |
| `W-LOOP-UNROLL` | a loop runs a number of times that is not known, or over 4096 times (65536 in an `initial` block when it neither waits nor calls a system task, 256 when its condition reads a signal), or the loops of an instance have too many statements in total |
| `W-UNFOLLOWED` | a call, an assignment target or another construct whose effect is not known, or known only in part |
| `W-CASE-COVERED` | a `case` item is never chosen, because an earlier one covers it |
| `W-SENSITIVITY` | the sensitivity list of a combinational block lacks a signal, or bits of one, that the block reads, has it only in an expression such as `a \| b`, or is `@*` and a called function reads it |
| `W-RESET-STYLE` | an edge that is not the clock loads a register as the clock does: the block assigns it outside the reset, tests the reset for the other level, or resets it only when two signals are active |
| `W-RESET-HOLD` | the asynchronous reset of a block leaves out a register of it, and so acts as its enable |
| `W-INIT-ONCE` | an initializer that looks like logic, `logic t = a & b;`, runs only once, as does that of a local variable that changes and is not `automatic` |
| `W-READ-FIRST` | a combinational block reads a variable that it assigns only later: a simulator uses the old value, hardware the new one |
| `W-RACE` | a clocked block assigns with `=` what another one reads on the same clock edge |
| `W-UNDRIVEN` | a signal, or bits of one, is read but never driven, or an output of a top module has no driver |
| `N-UNUSED` | a signal is driven but never read |
