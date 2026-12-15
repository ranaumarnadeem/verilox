# verilox for Python

Python bindings for verilox, a fast parser, elaborator and analyzer for
synthesizable Verilog and SystemVerilog. The design stays in Rust; queries
return small value objects.

```python
import verilox

d = verilox.compile(["top.sv", "core.sv"], top=["top"], include_dirs=["inc"])
for x in d.diagnostics:
    print(x)

for inst in d.instances():
    print(inst.path, inst.definition, dict(inst.parameters))

df = d.dataflow()
for drv in df.drivers("top.u_core.pc_q"):
    print(drv.signal, "<-", drv.value)
print(df.fan_in("top.data_o"))
for m in df.state_machines():
    print(m.signal, m.states, [(t.source, t.target, t.when) for t in m.transitions])

open("flat.sv", "w").write(d.emit(elaborated=True))
```

Install a compatible release; `0.y` releases may break the API:

```sh
pip install "verilox~=0.5.0"
```

The names declared in the type stub are the API; other names, and names
that start with an underscore, are private. Use a `Design`, and the
`Instance` and `Dataflow` objects made from it, on the thread that
compiled it.

Build and test from a checkout:

```sh
cd bindings/python
maturin develop --release
python -m unittest discover tests
```
