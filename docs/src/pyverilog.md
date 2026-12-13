# Coming from Pyverilog

| Pyverilog | verilox |
|---|---|
| `pyverilog.vparser.parser.parse(files)` | `verilox parse`, or `verilox::syntax::parse` for the tree |
| `VerilogDataflowAnalyzer(files, top).generate()` | `verilox dataflow --top top --json`, or `verilox::compile` then `.dataflow()` |
| `getBinddict()`: binds per destination | `drivers` in the dataflow JSON: per bit range, with value and reads |
| `getTerms()`: signals and their widths | `signals` in the dataflow JSON, or `verilox elab --dump-json` |
| `VerilogDataflowOptimizer.resolveConstant()` | constants are folded during elaboration |
| `ASTCodeGenerator().visit(ast)` | `verilox emit`, normalized; `verilox emit --elaborated` |
| `VerilogControlflowAnalyzer` (FSMs) | `verilox fsm`, or `state_machines` in the dataflow JSON |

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
