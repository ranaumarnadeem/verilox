# Work with a gate-level netlist

This page is for netlists that come out of synthesis: count cells, find what a
net drives, list the registers and compare two versions. The example is a
counter of two bits in
[examples/netlist](https://github.com/ranaumarnadeem/verilox/tree/main/examples/netlist):

```systemverilog
// counter.v
module counter (clk, en, q);
  input clk, en;
  output [1:0] q;
  wire n1, n2, n3, n4;

  XOR2  u1 (.A(q[0]), .B(en), .Y(n1));
  NAND2 u2 (.A(q[0]), .B(en), .Y(n2));
  INV   u3 (.A(n2), .Y(n3));
  XOR2  u4 (.A(q[1]), .B(n3), .Y(n4));
  DFF   r0 (.CK(clk), .D(n1), .Q(q[0]));
  DFF   r1 (.CK(clk), .D(n4), .Q(q[1]));
endmodule
```

## Choose how to read it

A netlist uses cells that it does not define. How you read them decides which
questions verilox can answer:

| | `libraries=["cells.v"]` | `blackbox_unknown=True` |
|---|---|---|
| Needs | the Verilog models of the cells | nothing |
| Cells, pins, nets | yes | yes |
| What a net depends on | yes | yes. A flip-flop is known by the names of its pins, such as `CK`, `D` and `Q` |
| Registers, clocks, crossings, scan chains | yes | no, the lists are empty |

Empty lists are no error here, as verilox cannot know that a cell of unknown
contents is a register. Use the library when you have one. With a Liberty file
only, `Netlist.read_liberty` gives the directions of the pins, see
[Change a gate-level netlist](edit-netlist.md):

```python
import verilox

cells = verilox.compile(["netlist/counter.v"], top=["counter"], blackbox_unknown=True)
print(len(cells.dataflow().registers()))
design = verilox.compile(["netlist/counter.v"], top=["counter"], libraries=["netlist/cells.v"])
dataflow = design.dataflow()
print(len(dataflow.registers()))
```

```text
0
2
```

## Count the cells

```python
from collections import Counter

counts = Counter(inst.definition for inst in design.instances() if inst.parent)
for cell, number in counts.most_common():
    print(cell, number)
```

```text
DFF 2
XOR2 2
NAND2 1
INV 1
```

## See what a net drives

`readers` gives the drivers that use a net. In a netlist with a library these
are the input pins of cells:

```python
print([pin.signal for pin in dataflow.readers("counter.q[0]")])
```

```text
['counter.u1.A', 'counter.u2.A']
```

The pins of one cell and their nets:

```python
print({pin.port: pin.value for pin in design.instance("counter.u4").connections})
```

```text
{'A': 'counter.q[1]', 'B': 'counter.n3', 'Y': 'counter.n4'}
```

## List the registers

The register is inside the flip-flop cell. `nets` has the net that it drives,
which is the name you know:

```python
for register in dataflow.registers():
    print(register.signal, register.nets, register.clock)
for domain in dataflow.clock_domains():
    print(domain.clocks, len(domain.registers))
```

```text
counter.r0.Q ['counter.q[0]'] counter.r0.CK
counter.r1.Q ['counter.q[1]'] counter.r1.CK
['counter.clk'] 2
```

`clock_domains` follows the clock through buffers to its source. The recipe
[Review clocks, resets and crossings](clocks.md) works for netlists as well.

## Compare two netlists

The second version has two inverters in front of one clock pin. The same name
stands for the same cell in both, so two dictionaries show the difference:

```python
def connections(file):
    design = verilox.compile([file], top=["counter"], blackbox_unknown=True)
    return {
        inst.path: (inst.definition, {pin.port: pin.value for pin in inst.connections})
        for inst in design.instances()
    }

old, new = connections("netlist/counter.v"), connections("netlist/counter_fixed.v")
for path in sorted(old.keys() | new.keys()):
    if old.get(path) != new.get(path):
        print(path, old.get(path), "->", new.get(path))
```

```text
counter.c1 None -> ('INV', {'A': 'counter.clk', 'Y': 'counter.n5'})
counter.c2 None -> ('INV', {'A': 'counter.n5', 'Y': 'counter.clk2'})
counter.r1 ('DFF', {'CK': 'counter.clk', 'D': 'counter.n4', 'Q': 'counter.q[1]'}) -> ('DFF', {'CK': 'counter.clk2', 'D': 'counter.n4', 'Q': 'counter.q[1]'})
```

This needs no library. It compares names and not the function.

## Change it

`design.netlist()` gives modules of nets and instances that can be edited and
written as Verilog, see [Change a gate-level netlist](edit-netlist.md).

## Large netlists

A netlist with millions of cells fits in less memory with `expand=False`,
which keeps the contents of each cell once. Cells, pins and nets are there,
and `dataflow()` is not. See [Very large
designs](hierarchy.md#very-large-designs).

The folder
[bench/scripts](https://github.com/ranaumarnadeem/verilox/tree/main/bench/scripts)
has longer scripts that public projects use on their netlists, rewritten for
verilox: a difference between netlists, a repair of clock buffers and a chain
of flip-flops.
