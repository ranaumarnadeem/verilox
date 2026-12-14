# verilox

A fast, dependency-free parser, elaborator and analyzer for synthesizable
Verilog and SystemVerilog, written in Rust. A modern successor to Pyverilog.

> **Status:** before 1.0. The [Stability](docs/src/stability.md) chapter
> says what each release may change.

## Goals

- Synthesizable Verilog-2005 and SystemVerilog, plus gate-level netlists
- Verification constructs (classes, assertions, covergroups) skipped with a warning
- Much faster than Pyverilog, with published benchmarks
- No external tools required
- Rust crate and Python package from one repository

## Command line

```sh
verilox parse -I include a.sv b.sv           # syntax check
verilox preprocess a.sv                      # expanded source
verilox elab --top top -f files.f            # elaborate and report diagnostics
verilox elab --top top --dump a.sv           # instances, parameters, ports, signals
verilox elab --dump-json -v cells.v net.v    # the same as JSON; -v adds a cell library
verilox hier --top top a.sv                  # instance tree
verilox dataflow --top top a.sv              # drivers, loads, registers, latches, memories
verilox dataflow --json a.sv                 # the same as JSON; --dot for a Graphviz graph
verilox cone --signal top.y a.sv             # fan-in cone; --fanout for loads
verilox fsm --top top a.sv                   # state machines; --dot for state graphs
verilox emit a.sv                            # normalized source
verilox emit --elaborated --top top a.sv     # one module per specialization, generates flattened
```

Verilog-style `+incdir+`, `+define+` and `-f` file lists are accepted.
`--blackbox-unknown` treats undefined modules as black-box cells.

The guide in [`docs/`](docs/src/SUMMARY.md) (`mdbook build docs`) covers the
command line, the Rust library, dataflow, code generation, migrating from
Pyverilog and every diagnostic.

## Development

```sh
cargo test --workspace                               # tests
cargo clippy --workspace --all-targets -- -D warnings
scripts/fetch_corpus.sh                              # PicoRV32 + Ibex
python3 scripts/check_fixtures_with_slang.py         # needs pyslang
```

Test plan and case catalogue: [TESTING.md](TESTING.md). Fixture format:
[tests/fixtures/README.md](tests/fixtures/README.md).

## Contributing

Setup, required checks and code rules: [CONTRIBUTING.md](CONTRIBUTING.md).
Everyone taking part follows the [code of conduct](CODE_OF_CONDUCT.md).

## License

Licensed under the [Apache License, Version 2.0](LICENSE). See [NOTICE](NOTICE).

Unless you explicitly state otherwise, any contribution intentionally submitted
for inclusion in verilox by you, as defined in the Apache-2.0 license, shall be
licensed as above, without any additional terms or conditions.
