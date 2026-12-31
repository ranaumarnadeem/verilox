# Change a gate-level netlist

This page swaps cells, puts a buffer on a net, flattens a design and writes the
result as Verilog. To look around in a netlist, see
[Work with a gate-level netlist](netlist.md). To change RTL and keep its
comments and layout, see [Change code with a script](edit.md).

The example is the counter in
[examples/netlist](https://github.com/ranaumarnadeem/verilox/tree/main/examples/netlist).
`Design.netlist()` gives a copy to edit:

```python
import verilox

design = verilox.compile(["netlist/counter.v"], top=["counter"], blackbox_unknown=True)
netlist = design.netlist()
top = netlist.module("counter")
print([f"{i.name}: {i.cell}" for i in top.instances()])
```

```text
['u1: XOR2', 'u2: NAND2', 'u3: INV', 'u4: XOR2', 'r0: DFF', 'r1: DFF']
```

## Swap cells

The connections stay. When the netlist defines the new cell, it needs a port for
each connected pin:

```python
for gate in top.instances("INV"):
    gate.cell = "INV_X2"
print(top.instance("u3").cell)
```

```text
INV_X2
```

## Put a buffer on a net

verilox does not know the direction of a pin of a cell that the design does not
define. Tell it once for each cell, or read the netlist with its library:

```python
for cell, inputs, output in [
    ("XOR2", "AB", "Y"),
    ("NAND2", "AB", "Y"),
    ("INV_X2", "A", "Y"),
    ("DFF", ["CK", "D"], "Q"),
]:
    for pin in inputs:
        netlist.set_direction(cell, pin, "input")
    netlist.set_direction(cell, output, "output")

for net in top.nets:
    for bit in net:
        print(bit, [str(t) for t in bit.drivers], "->", [str(t) for t in bit.loads])
```

```text
clk ['clk'] -> ['r0.CK', 'r1.CK']
en ['en'] -> ['u1.B', 'u2.B']
q[0] ['r0.Q'] -> ['u1.A', 'u2.A', 'q']
q[1] ['r1.Q'] -> ['u4.A', 'q']
n1 ['u1.Y'] -> ['r0.D']
n2 ['u2.Y'] -> ['u3.A']
n3 ['u3.Y'] -> ['u4.B']
n4 ['u4.Y'] -> ['r1.D']
```

Then every net with more than one pin to drive gets a buffer:

```python
for net in top.nets:
    for bit in net:
        pins = [t for t in bit.loads if t.kind == "pin"]
        if len(pins) > 1:
            buffer = top.add_instance("BUF", f"fix_{bit.net.name}")
            new = bit.insert_buffer(buffer, "A", "Y", loads=pins)
            print(bit, "->", new.name)
```

```text
clk -> fix_clk_Y
en -> fix_en_Y
q[0] -> fix_q_Y
```

`remove_buffer("A", "Y")` of an instance takes it out again.

## Write the result

```python
print(netlist.verilog(), end="")
```

```text
module counter(
  input clk,
  input en,
  output [1:0] q
);
...
  INV_X2 u3(
    .A(n2),
    .Y(n3)
  );
...
  BUF fix_clk(
    .A(clk),
    .Y(fix_clk_Y)
  );
...
endmodule
```

The text is new: comments and the layout of the source are gone. Generate blocks
and parameters of modules are too, as the netlist comes from the elaborated
design.

## Make a netlist flat, or each instance its own module

A netlist holds a module once for all its instances, so an edit of a module
changes every instance. `make_unique` gives one instance a module of its own,
`uniquify` all below a module. `flatten` puts what is in the instances in
their place:

```python
text = """
module pair (input clk, en, output [3:0] q);
  counter low (.clk(clk), .en(en), .q(q[1:0]));
  counter high (.clk(clk), .en(en), .q(q[3:2]));
endmodule
"""
design = verilox.compile(
    ["netlist/counter.v"], texts={"pair.v": text}, top=["pair"], blackbox_unknown=True
)
netlist = design.netlist()
pair = netlist.module("pair")
high = pair.instance("high").make_unique()
high.instance("u3").cell = "INV_X2"
print([m.name for m in netlist.modules])
pair.flatten()
netlist.keep_only([pair])
print([f"{i.name}: {i.cell}" for i in pair.instances() if i.cell.startswith("INV")])
```

```text
['pair', 'counter', 'counter_1']
['low.u3: INV', 'high.u3: INV_X2']
```

## Modules with logic

A module can have more than cells. What it computes is in `logic`, item by item
as Verilog. Its nets and instances can be edited as before, and the text follows
them:

```python
text = """
module top (input clk, d, en, output reg q);
  wire n, load;
  INV u1 (.A(d), .Y(n));
  assign load = en & ~q;
  always @(posedge clk) if (load) q <= n;
endmodule
"""
design = verilox.compile(texts={"top.v": text}, blackbox_unknown=True)
top = design.netlist().module("top")
top.instance("u1").cell = "INV_X2"
top.net("n").name = "d_n"
print([str(t) for t in top.net("load").loads])
print(top.logic[1])
```

```text
['logic 1']
always @(posedge clk) if (load) q <= d_n;
```

The text itself cannot be edited. To change RTL, see
[Change code with a script](edit.md).

## What cannot be edited

A module with interface ports or default values of ports is held as text:
`is_text` is `True`, and it has its ports only. It can be instantiated, and its
instances stay when a module is flattened.

An edit that breaks a rule raises `ValueError` and changes nothing:

```python
try:
    pair.add_net("clk")
except ValueError as error:
    print(error)
```

```text
'clk' is already in use
```
