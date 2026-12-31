# Names, paths and results

This page says how to write the name of a signal, how to read the values that
verilox prints, and where to look for each kind of finding. Read it when a
query raises `KeyError` or gives something you did not expect.

## Paths

A path starts at a top module and goes down through the instances. This design
has every form of it:

```systemverilog
// names.sv
interface bus_if;
  logic [7:0] data;
endinterface

module source (bus_if bus, input logic [7:0] d);
  assign bus.data = d;
endmodule

module inverter (input logic a, output logic y);
  assign y = ~a;
endmodule

module top (
  input  logic       clk,
  input  logic [4:0] a,
  input  logic [7:0] d,
  output logic [6:0] y
);
  typedef struct packed {logic [1:0] hi; logic lo;} pair_t;
  pair_t      r;
  logic [3:0] tab [2];
  logic       \sum.0 ;

  for (genvar i = 0; i < 2; i++) begin : g
    inverter u (.a(a[i]), .y(y[i]));
  end
  if (1) begin
    inverter v (.a(a[2]), .y(y[2]));
  end
  inverter w [1:0] (.a(a[4:3]), .y(y[4:3]));

  bus_if b ();
  source s (.bus(b), .d);

  always_ff @(posedge clk) begin
    r      <= a[2:0];
    tab[0] <= a[3:0];
    tab[1] <= tab[0];
  end
  assign \sum.0 = a[0] ^ r.lo;
  assign y[5]   = \sum.0 ;
  assign y[6]   = ^b.data;
endmodule
```

```python
import verilox

design = verilox.compile(["names.sv"], top=["top"])
dataflow = design.dataflow()
paths = [
    "top.y[5]",        # a bit of a signal in the top module
    "top.r.hi",        # a member of a structure
    "top.r.hi[1]",     # a bit of that member
    "top.tab[1]",      # an element of an array
    "top.tab[1][3]",   # a bit of that element
    "top.s.d",         # a signal in the instance s
    "top.g[1].u.y",    # in the generate loop named g, second iteration
    "top.genblk2.v.y", # in the second generate block, which has no name
    "top.w[1].y",      # in the second instance of an array of instances
    "top.b.data",      # a signal of the interface instance b
    "top.sum.0",       # a name that the source escapes with a backslash
]
for path in paths:
    driver = dataflow.drivers(path)[0]
    print(path, "->", driver.signal, "=", driver.value)
```

```text
top.y[5] -> top.y[5] = top.sum.0
top.r.hi -> top.r = top.a[2:0]
top.r.hi[1] -> top.r = top.a[2:0]
top.tab[1] -> top.tab[1] = top.tab[0]
top.tab[1][3] -> top.tab[1] = top.tab[0]
top.s.d -> top.s.d = top.d
top.g[1].u.y -> top.g[1].u.y = ~top.g[1].u.a
top.genblk2.v.y -> top.genblk2.v.y = ~top.genblk2.v.a
top.w[1].y -> top.w[1].y = ~top.w[1].a
top.b.data -> top.b.data = top.s.d
top.sum.0 -> top.sum.0 = (top.a[0] ^ top.r.lo)
```

The query for a member or a bit gives the driver of the range that it is in.
An index is the one of the declaration. Bits 4 and 3 of `logic [4:3] n` are
`n[4]` and `n[3]`.

A generate block without a name is called `genblk` and its position among the
generate constructs of the module (LRM 27.6). An escaped name loses its
backslash and the space after it.

These have no path:

```python
for path in [
    "y",               # the top module is missing
    "top.s.bus.data",  # name the interface, not the port it is connected to
    "top.tab[2]",      # not in the array
]:
    try:
        dataflow.drivers(path)
    except KeyError as error:
        print(error)
```

```text
"no signal or bits 'y' in the design"
"no signal or bits 'top.s.bus.data' in the design"
"no signal or bits 'top.tab[2]' in the design"
```

Variables that a procedure or a function declares have none either. verilox
puts their values into the signals that use them. A variable that an `always`
block keeps from one run to the next, or that the module reads from outside of
its named block, is a signal with the name of the block in its path, such as
`top.blk.count`. Parameters are in `Instance.parameters` and `localparams`.

A port of an old-style header can stand for an expression, as in
`module m({a, b}, .lo(d[3:0]))`. Such a port has a signal of its own, `lo`, or
`port$1` by its position when it has no name or that of a port before it. The
module does not see that name, and can declare another `lo`, which is `lo$inner`
in a path.

`Design.signal` and the queries of the dataflow raise `KeyError` for a name
that does not exist. `Design.instance` returns `None`.

An escaped name can look like a path. If the instance `u` has a signal `y` and
the module around it declares `\u.y `, both have the path `top.u.y`, and a
lookup gives the signal inside `u`.

## Values

A driver's `value` is text for people. For a program, `expr` has the same
value as a tree. Names in a value are full paths.

```python
source = """
module top (input logic clk, en, a, b, input logic [7:0] d,
            output logic q, z, n, output logic [7:0] crc);
  typedef enum logic [1:0] {IDLE, RUN} state_t;
  state_t state;
  always_ff @(posedge clk) begin
    if (en) q <= a;
    state <= (state == IDLE) ? RUN : IDLE;
  end
  NAND2 gate (.A(a), .B(b), .Y(n), .TEST());
  always_comb begin
    crc = d;
    for (int i = 0; i < 20; i++) crc = (crc << 1) ^ (crc >> 3);
  end
  always_comb begin
    int left;
    left = d;
    while (left > 0) left = left - 3;
    z = left[0];
  end
endmodule
"""
design = verilox.compile(texts={"values.sv": source}, top=["top"], blackbox_unknown=True)
dataflow = design.dataflow()
for name in ["q", "state", "n", "z", "crc"]:
    print(dataflow.drivers("top." + name)[0].value[:64])
for pin in design.instance("top.gate").connections:
    print(pin.port, pin.value)
```

```text
(top.en ? top.a : hold)
((top.state == 2'b0) ? 2'b1 : 2'b0)
NAND2(top.a, top.b)
unknown(top.d)[0]
(let $1 = ((top.d << 1) ^ (top.d >> 3)), $2 = (($1 << 1) ^ ($1 >
A top.a
B top.b
Y top.n
TEST None
```

| Text | Meaning |
|---|---|
| `(c ? a : b)` | `a` when `c` is true, otherwise `b` |
| `hold` | the signal keeps its value: a register that is not enabled, or a latch |
| `2'b1` | a constant. An enum constant is its number here, and its name in `StateMachine.states` |
| `NAND2(top.a, top.b)` | the output of a cell whose contents are not known, with the inputs it can depend on |
| `unknown(top.d)` | verilox did not work out the value. What it is known to depend on is in the brackets. Look for a `W-UNFOLLOWED` or `W-LOOP-UNROLL` at that place. Without one, the source may use a name that does not exist, such as a wrong member of a structure |
| `(let $1 = ... in ...)` | a long value, with names for the parts that it uses more than once |
| `None` | the port is not connected |

A value has its width and sign from the assignment.
[Dataflow](dataflow.md#values) has the rules.

## Findings

Four lists hold findings, each what its step found:

| List | Contents |
|---|---|
| `design.diagnostics` | wrong syntax, unknown names, ports and modules, widths that do not fit |
| `dataflow.diagnostics` | latches, loops, races, several drivers, signals that nothing drives or reads |
| `design.emit_elaborated().diagnostics` | what the elaborated Verilog cannot say |
| `design.emit_rtlil().diagnostics` | what has no form in RTLIL |

An error in the first list means that the design is not complete. An instance
of an unknown module, for example, is missing from `instances()`. Check
`design.has_errors` before you trust the rest.
[Diagnostics](https://github.com/ranaumarnadeem/verilox/blob/main/docs/diagnostics.md)
describes each code.
