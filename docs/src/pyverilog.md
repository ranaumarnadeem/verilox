# Coming from Pyverilog

verilox covers what Pyverilog's parser, dataflow analyzer, control-flow
analyzer and code generator do, from Python or Rust, and reads
SystemVerilog as well. In Rust:

| Pyverilog | verilox |
|---|---|
| `pyverilog.vparser.parser.parse(files)` | `verilox::compile`, or `verilox::syntax::parse` for the tree |
| `VerilogDataflowAnalyzer(files, top).generate()` | `verilox::compile`, then `.dataflow()` |
| `getBinddict()`: binds per destination | `Dataflow::drivers_of`: per bit range, with value and reads |
| `getTerms()`: signals and their widths | `signals` of each instance in the `Design` |
| `VerilogDataflowOptimizer.resolveConstant()` | constants are folded during elaboration |
| `ASTCodeGenerator().visit(ast)` | `codegen::emit`, normalized; `codegen::emit_elaborated` |
| Edit the AST, then regenerate | `rewrite::Rewriter`: edits the source text, formatting kept |
| `VerilogControlflowAnalyzer` (FSMs) | `analysis::state_machines` |

Differences to expect:

- **Language.** verilox reads SystemVerilog (packages, interfaces,
  structs, enums, `always_ff`, assignment patterns) as well as Verilog-2005.
  Pyverilog cannot parse upstream PicoRV32 at all: spaces between a
  literal's base and digits, attributes and an `assert` macro stop it; the
  benchmark uses a normalized copy.
- **Speed.** On PicoRV32, dataflow takes well under a second in verilox
  and tens of seconds to minutes in Pyverilog.
- **Blocking temporaries.** Pyverilog names a temporary assigned earlier in
  the same block as a source; verilox substitutes its value.
- **Configurations.** verilox drops branches whose conditions are constant
  for the given parameters; Pyverilog keeps them as dependencies.

`scripts/compare_pyverilog_dataflow.py` runs both tools on the same file
and reports, per destination signal, where their source sets differ.

## From Python

| Pyverilog | verilox |
|---|---|
| `parse(files)` | `verilox.compile(files)`; syntax errors are in `design.diagnostics` |
| `VerilogDataflowAnalyzer(files, top).generate()` | `verilox.compile(files, top=[top]).dataflow()` |
| `getTerms()` | `design.instances()`, then each instance's `signals` |
| Walking `ModuleDef` and `InstanceList` nodes | `verilox.compile(files, expand=False)`, then `instances()` and `connections` |
| Walking `Assign` and `Always` nodes | each instance's `drivers` |
| `getBinddict()` | `dataflow.drivers(path)` for each signal; `reads` has the signals in the value |
| `VerilogControlflowAnalyzer` | `dataflow.state_machines()` |
| `ASTCodeGenerator().visit(ast)` | `design.emit()`, or `design.emit_elaborated().text` |
| Edit the AST, then regenerate | `verilox.Rewriter(design)` |

The Python package has no syntax-tree API. `compile` raises `OSError` only
when a file cannot be read; everything wrong with the design is a
diagnostic:

```python
import verilox

design = verilox.compile(["top.sv"], top=["top"])
for d in design.diagnostics:
    print(f"{d.file}:{d.line}:{d.column}: {d.code} {d.message}")
```

The usual Pyverilog loop over terms and binds becomes a loop over signals
and their drivers. A driver's value is the expression it assigns, with
blocking temporaries substituted, and `drv.expr` is the same as a tree with
operators, operands and widths, like the `tree` of a bind. Input ports have a
driver of origin `input`, which Pyverilog's bind dictionary leaves out:

```python
dataflow = design.dataflow()
for inst in design.instances():
    for sig in inst.signals:
        for drv in dataflow.drivers(sig.path):
            if drv.origin != "input":
                print(f"{sig.path} [{sig.width}] {drv.kind}: {drv.value}")
```

Cones, registers and state machines:

```python
print(dataflow.fan_in("top.state"))
for reg in dataflow.registers():
    print(reg.signal, reg.clock, reg.edge, reg.async_reset, reg.next)
for fsm in dataflow.state_machines():
    for t in fsm.transitions:
        when = " && ".join(t.when) or "always"
        print(f"{fsm.signal}: {t.source} -> {t.target} when {when}")
```

Pyverilog scripts often walk the modules of a netlist rather than its
instances. `expand=False` gives that view: each module once for each set of
parameter values, with the instances inside it, what their pins connect to
and what its assignments and `always` blocks drive. It stays small however
large the netlist is, and parameters and widths are exact:

```python
netlist = verilox.compile(["top.sv"], top=["top"], expand=False)
for inst in netlist.instances():
    if inst.parent is None:
        print(f"module {inst.path}: {len(inst.ports)} ports")
        for drv in inst.drivers:
            print(f"  {drv.signal} = {drv.value}")
        continue
    pins = ", ".join(f"{c.port}={c.value}" for c in inst.connections)
    print(f"  {inst.name}: {inst.module or inst.definition} ({pins})")
```

`inst.module` is the path of the module an instance refers to; it is `None`
for black boxes, which are in no source file. A module whose names reach an
instance above it appears once more for each different meaning they have.
There is no dataflow in this view, which follows signals through ports.
`connections` and `drivers` are also there in the expanded design.

Code generation, as written or with parameters applied:

```python
print(design.emit_elaborated().text)
```

Pyverilog edits a design by changing its tree and generating the code
again, which loses comments and layout. `Rewriter` edits the source text
instead and returns each changed file:

```python
rewriter = verilox.Rewriter(design)
rewriter.rename("top", "next", "state_next")
rewriter.add_port("top", "output", "logic", "idle")
rewriter.insert("top", "assign idle = state == IDLE;")
for path, text in rewriter.finish():
    print(text)
```
