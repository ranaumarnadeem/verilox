# verilox for Python

Verilog and SystemVerilog parser, elaborator and dataflow analyzer for
Python.

verilox reads synthesizable RTL or a gate-level netlist and answers
questions about the design: module hierarchy, resolved parameters, signal
widths, drivers, registers and state machines. It also edits source files
without touching their formatting, and writes designs back out as Verilog
or as RTLIL for Yosys.
It is written in Rust, needs no external tools such as Icarus Verilog, and
is a modern alternative to Pyverilog that reads SystemVerilog.

## Install

```sh
pip install "verilox~=0.1.0"
```

Python 3.10 or newer, with wheels for Linux (x86-64, arm64), macOS (Intel,
Apple silicon) and Windows (x86-64). `0.y` releases may break the API, so
pin a compatible one as above.

## Examples

Compile a design and walk its hierarchy. What is wrong with the source is
in `diagnostics`; only an unreadable file raises an exception:

```python
import verilox

design = verilox.compile(["top.sv"], top=["top"])
for d in design.diagnostics:
    print(f"{d.file}:{d.line}: {d.code} {d.message}")

for inst in design.instances():
    print(inst.path, inst.definition, inst.parameters)
    for sig in inst.signals:
        print(" ", sig.name, sig.type, sig.width)
```

Find what drives a signal, the registers and the state machines:

```python
dataflow = design.dataflow()
for drv in dataflow.drivers("top.busy"):
    print(drv.location, drv.signal, "=", drv.value, "reads", drv.reads)
print(dataflow.fan_in("top.busy"))

for reg in dataflow.registers():
    print(reg.signal, reg.clock, reg.async_reset, reg.next)
for fsm in dataflow.state_machines():
    for t in fsm.transitions:
        print(fsm.signal, t.source, "->", t.target, t.when)
```

Follow single bits, look at a value as a tree, and fix inputs to see one mode
of the design:

```python
print(dataflow.fan_in("top.next[0]", bits=True))
for step in dataflow.path("top.start", "top.busy") or []:
    print(step.signal, "=", step.value)

expr = dataflow.drivers("top.busy")[0].expr
print(expr.kind, expr.operator, [str(e) for e in expr.operands])

test = dataflow.with_constants({"top.rst_n": 1})
```

Check clock domains and scan:

```python
for c in dataflow.clock_crossings():
    print(c.source_clocks, "->", c.target_clocks, c.target, c.protection)
for issue in test.test_issues():
    print(issue.kind, issue.source, issue.registers)
print(test.scan_chain("top.busy").bits)
```

Read a large netlist module by module, without a copy for each instance:

```python
netlist = verilox.compile(["top.sv"], top=["top"], expand=False)
for inst in netlist.instances():
    for c in inst.connections:
        print(inst.path, c.port, c.value)
```

Edit the source and keep its formatting:

```python
rewriter = verilox.Rewriter(design)
rewriter.rename("top", "busy", "active")
for path, text in rewriter.finish():
    with open(path, "w", newline="") as f:
        f.write(text)
```

Write the design with parameters applied and generate blocks unrolled:

```python
print(design.emit_elaborated().text)
```

Hand the design to Yosys, which then needs no SystemVerilog support of its
own. A construct without an RTLIL form is written as x and reported:

```python
rtlil = design.emit_rtlil()
for d in rtlil.diagnostics:
    print(d)
with open("top.il", "w") as f:
    f.write(rtlil.text)
```

`compile` also takes `texts` for source that is not in a file, `file_lists` as
other tools read them with `-f`, `libraries`, `include_dirs`, `defines` and
`blackbox_unknown`, for netlists whose cells are not defined.

## Documentation

- [Coming from Pyverilog](https://github.com/ranaumarnadeem/verilox/blob/main/docs/src/pyverilog.md):
  each Pyverilog call and what replaces it
- [API stub](https://github.com/ranaumarnadeem/verilox/blob/main/bindings/python/python/verilox/__init__.pyi):
  every class and function, with types
- [Dataflow](https://github.com/ranaumarnadeem/verilox/blob/main/docs/src/dataflow.md),
  [JSON output](https://github.com/ranaumarnadeem/verilox/blob/main/docs/src/json.md),
  [Diagnostics](https://github.com/ranaumarnadeem/verilox/blob/main/docs/diagnostics.md) and
  [Stability](https://github.com/ranaumarnadeem/verilox/blob/main/docs/src/stability.md)
- Rust crate: <https://crates.io/crates/verilox>

The names declared in the type stub are the API; other names, and names
that start with an underscore, are private.

Every object can be used from any thread. `compile`, `dataflow`, the
rewriter and the methods that return a whole design as text release the
GIL, so a thread pool compiles several designs at the same time.

## Build from a checkout

```sh
cd bindings/python
maturin develop --release
python -m unittest discover tests
```

Licensed under the Apache License, Version 2.0.
