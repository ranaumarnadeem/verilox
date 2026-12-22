# corpus

Third-party designs for corpus tests and benchmarks. Contents are git-ignored.
Fetch with `scripts/fetch_corpus.sh` (commits pinned in the script).

| Design | Language | Used for |
|---|---|---|
| PicoRV32 | Verilog-2005, single file | corpus tests, Pyverilog benchmarks |
| Ibex | SystemVerilog, multi-file | corpus tests (parse, elaboration) |
| SERV | Verilog-2005, multi-file | equivalence with yosys-slang (`scripts/equiv_hier.py`) |
| sv-tests | SystemVerilog, one file per test | conformance (`sv_tests` in `verilox-testkit`) |

Generated from PicoRV32, also git-ignored:

| Path | Made by | Used for |
|---|---|---|
| `netlist/picorv32_netlist.v` | `bench/make_netlist.sh` (Yosys) | gate-level parse and elab, benchmarks |
| `normalized/picorv32_pyverilog.v` | `bench/normalize_for_pyverilog.sh` | Pyverilog benchmarks and comparisons |