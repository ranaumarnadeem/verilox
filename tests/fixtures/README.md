# Fixtures

Small, single-feature HDL files that drive the snapshot tests in
`crates/verilox-testkit/tests/stages.rs`. Real third-party designs do not
belong here; they go in `corpus/`.

## Layout

```
tests/fixtures/<stage>/<name>.{v,sv}   one fixture per file
tests/fixtures/<stage>/inc/            support files (headers), not fixtures
tests/fixtures/<stage>/lib/            cell libraries for @library, not fixtures
tests/snapshots/<stage>/<name>.snap    expected output, written by insta
```

Stages: `preprocess`, `lex`, `parse`, `elab`, `dataflow`, `codegen`.
Only `.v` and `.sv` files directly inside a stage directory are fixtures.
`.svh` files and subdirectories are support files.

## Header directives

Every fixture starts with a header: the leading lines that are blank or
start with `//`. Directives have the form `// @key: value`. Other comment
lines in the header are free text. The header ends at the first line of code.

| Directive | Required | Repeatable | Meaning |
|---|---|---|---|
| `@test: <stage>` | yes | no | Stage under test; must match the directory |
| `@desc: <text>` | yes | no | What the fixture checks, one line. Becomes the snapshot description |
| `@expect: ok\|warning\|error` | no (default `ok`) | no | Overall outcome |
| `@diag: <CODE>` | see below | yes | A diagnostic code that must be produced |
| `@lrm: <refs>` | yes | yes | LRM clauses (IEEE 1800-2023) or `VLX-*` tags, comma-separated; must match the `TESTING.md` row |
| `@top: <module>` | for `elab`, `dataflow` | no | Top module; `auto` tests top detection |
| `@define: NAME[=VALUE]` | no | yes | Same as `+define+NAME=VALUE` |
| `@include: <dir>` | no | yes | Include dir, relative to the fixture |
| `@library: <file>` | no | yes | Verilog file of cell definitions, relative to the fixture, used like `-v`: its modules resolve instances but are never tops |
| `@phase: <n>` | no | no | Phase in which the fixture becomes active. Defaults to the stage's first phase |
| `@strict` | no | no | Run in strict mode (verification constructs become errors) |
| `@blackbox` | no | no | Treat undefined modules as black-box cells (`--blackbox-unknown`), for gate-level netlists |
| `@constant: NAME=NUMBER` | no | yes | For `dataflow`: hold a signal or bits of it at a value |
| `@same: NAME, NAME` | no | yes | For `dataflow`: clocks that count as one when crossings are listed |
| `@scan: NAME` | no | no | For `dataflow`: scan output whose chain to follow, with what a scan test cannot control |
| `@unexpanded` | no | no | Elaborate each module once for each set of parameter values instead of expanding its instances |

Consistency rules (checked by `tests/harness.rs`):

- `@expect: ok` may list only `N-` codes.
- `@expect: warning` needs at least one `W-` code and no `E-` codes.
- `@expect: error` needs at least one `E-` code.
- Unexpected `N-` codes at run time are not failures; unexpected `E-`/`W-` are.
- Fixtures are at most 80 lines. Aim for under 40.

## Naming

- `error_*`: negative tests (`@expect: error`). Check recovery, not just the error.
- `verif_skip_*`: verification constructs that must be skipped with `W-VERIF-SKIP`.
- `roundtrip_*` (codegen): CST printer output must equal the input byte for byte.
- `emit_*` (codegen): normalized emitter output, snapshot-checked.

## Snapshot format

Render functions produce:

```
== diagnostics ==
<CODE> [<file>:]<line>:<col> <message>
  note: <location> <message>
== output ==
<stage-specific dump>
```

`<file>` appears when the diagnostic is in another file, such as an included
header; paths are relative to `tests/fixtures`. Notes carry context such as
the macro expansion a diagnostic comes from.

Stage dumps:

- `preprocess`: the expanded source, then `-- expansions --` (use site,
  definition, tokens produced; nested expansions indented) and
  `-- directives --` (directives with lasting effect and the first token
  they apply to)
- `lex`: one token per line, `<line>:<col> <kind> "<text>"`, without
  whitespace and newlines
- `parse`: the syntax tree, one node per line with its text
- `elab`: each instance depth first (parameters, ports, modports, generate
  scopes, signals with width and signedness), then the instance count of
  each specialization
- `dataflow`: per signal its drivers (`<range> <kind> <origin> @<line>:<col>
  <- <value>`, values in terms of signals before the driver acts, `hold`
  where it keeps its value) and readers, then `-- registers --`,
  `-- latches --`, `-- memories --`, `-- constants --`, `-- tristate --`,
  `-- cones --` (fan-in of top outputs, fan-out of top inputs),
  `-- crossings --` between clock domains and, with `@scan`, `-- scan --`
- `codegen`: `roundtrip_*` state that the reprint equals the source (the
  round-trip invariant compares the bytes); `emit_*` show the normalized
  output, or with `@top` the elaborated output

Workflow:

```sh
INSTA_UPDATE=always cargo test -p verilox-testkit   # write .snap.new files
cargo insta review                                  # accept or reject each
```

Never accept a changed snapshot without reading the diff.

## Diagnostic code registry

Every `@diag` code in a fixture and every code named in a `TESTING.md` row must
be listed here (checked by `tests/harness.rs`). Once `verilox-diag` exists it
becomes the source of truth and this table is generated from it.

| Code | Stage | Meaning |
|---|---|---|
| `E-MACRO-UNDEFINED` | preprocess | Use of an undefined macro |
| `E-MACRO-ARGS` | preprocess | Wrong number of macro arguments, or unterminated argument list |
| `E-MACRO-RECURSION` | preprocess | Macro expands to itself |
| `W-MACRO-REDEFINED` | preprocess | Macro redefined; last definition wins |
| `E-INCLUDE-CYCLE` | preprocess | Recursive `` `include`` without a guard |
| `E-INCLUDE-NOT-FOUND` | preprocess | Include file not found on the search path |
| `E-UNTERMINATED-CONDITIONAL` | preprocess | `` `ifdef`` without `` `endif`` |
| `E-STRAY-DIRECTIVE` | preprocess | `` `else``/`` `elsif``/`` `endif`` without `` `ifdef`` |
| `E-BAD-DIRECTIVE` | preprocess | Malformed compiler directive |
| `N-PRAGMA-UNKNOWN` | preprocess | Unknown `` `pragma`` ignored |
| `E-TRANSLATE-OFF` | preprocess | translate_off comment without a matching translate_on before the end of the file |
| `E-BAD-DIGIT` | lex | Digit not valid for the literal's base |
| `E-BAD-LITERAL-SIZE` | lex | Literal size of zero, or wider than 2^24 - 1 bits |
| `E-UNTERMINATED-STRING` | lex | Newline or end of file inside a string |
| `E-UNTERMINATED-COMMENT` | lex | Block comment without `*/` |
| `E-UNEXPECTED-CHAR` | lex | Character that cannot start a token |
| `E-EXPECTED-TOKEN` | parse | Parser expected a specific token |
| `E-NESTING-DEPTH` | parse | Nesting deeper than the parser supports |
| `W-VERIF-SKIP` | parse | Verification construct skipped |
| `E-VERIF-SKIP` | parse | Same, in strict mode |
| `N-NONSYNTH` | parse | Non-synthesizable construct kept but ignored by analysis |
| `E-RESETALL` | parse | `` `resetall`` inside a design element |
| `E-UNDECLARED` | elab | Undeclared identifier |
| `E-UNKNOWN-MODULE` | elab | Instance of an undefined module |
| `E-INSTANCE-NAME` | elab | Instance without a name of something that is not a primitive |
| `E-MODPORT-DIR` | elab | Signal driven against its modport direction |
| `E-PARAM-LOCAL` | elab | Override of a localparam |
| `E-PARAM-UNKNOWN` | elab | Override of a parameter that does not exist |
| `E-PORT-UNKNOWN` | elab | Connection to a port that does not exist |
| `E-ENUM-DUP` | elab | Duplicate enum value |
| `E-ENUM-VALUE` | elab | Sized enum value whose size differs from the enum base type |
| `E-ENUM-ASSIGN` | elab | Value that is not of the enum type assigned to an enum variable |
| `E-UNKNOWN-TYPE` | elab | Type name that nothing declares, or a forward typedef that is never completed |
| `E-SPECPARAM` | elab | Specparam used in the value of a parameter |
| `E-PACKED-INIT` | elab | Default value on a member of a packed structure |
| `E-SELECT-WIDTH` | elab | Indexed part-select whose width is not positive |
| `E-STREAM-WIDTH` | elab | Stream wider than the value it is assigned to |
| `E-PATTERN-COUNT` | elab | Positional assignment pattern with the wrong number of values |
| `E-REDECLARED` | elab | Name declared twice in one scope |
| `E-VAR-DRIVERS` | elab | Variable with a continuous driver and another driver |
| `E-PROC-NET` | elab | Procedural assignment to a net |
| `E-VOID-RETURN` | elab | Return with a value from a void function |
| `E-WIDTH-LIMIT` | elab | Dimension or packed type wider than 2^24 - 1 bits |
| `E-ELAB-LIMIT` | elab | Instance array, generate loop, design or constant function over the supported size |
| `E-GENVAR-REPEAT` | elab | Generate loop whose genvar has the same value twice |
| `E-RECURSIVE-INST` | elab | Unbounded recursive instantiation |
| `E-NOT-EXPANDED` | dataflow | Dataflow of a design whose instances are not expanded |
| `W-DEFPARAM` | elab | defparam used |
| `W-WIDTH-TRUNC` | elab | Assignment truncates the value |
| `W-LITERAL-TRUNC` | elab | Literal value does not fit its size |
| `W-PORT-WIDTH` | elab | Port connected with a different width |
| `N-IMPLICIT-NET` | elab | Implicit net created |
| `N-BLACKBOX` | elab | Undefined module treated as a black-box cell |
| `N-UNCONNECTED` | elab | Input port left unconnected |
| `W-MULTI-DRIVER` | dataflow | Same bits driven by more than one driver |
| `W-LATCH-INFERRED` | dataflow | Latch inferred from incomplete assignment |
| `W-COMB-LOOP` | dataflow | Combinational loop |
| `W-CASE-COVERED` | dataflow | Case item that is never chosen, as an earlier one covers it |
| `W-SENSITIVITY` | dataflow | Sensitivity list without a signal that the block reads |
| `W-RACE` | dataflow | Blocking assignment that another block reads on the same clock edge |
| `W-LOOP-UNROLL` | dataflow | Loop whose iterations are not known |
| `W-UNFOLLOWED` | dataflow | Construct whose effect the dataflow does not have, or has only in part |
| `W-READMEM` | elab | Memory contents file that cannot be read, or text in it that is not an address or a word |
| `W-UNDRIVEN` | dataflow | Signal, or bits of one, read but never driven |
| `N-UNUSED` | dataflow | Signal driven but never read |
| `E-EMIT-UNSUPPORTED` | codegen | Construct the elaborated Verilog output cannot represent |
| `E-RTLIL-UNSUPPORTED` | codegen | Construct the RTLIL output cannot represent |

## Adding a fixture

1. Add a row to the catalogue in `TESTING.md` (ID, fixture, LRM, phase, checks).
2. Pick the earliest stage that can observe the behavior.
3. Copy a neighbor, change the header, keep it small. `@lrm` must match the row.
4. Run `cargo test -p verilox-testkit --test harness --test coverage`.
5. Run `python3 scripts/check_fixtures_with_slang.py`.
6. If the stage is active, generate and review the snapshot.
