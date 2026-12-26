# Testing verilox
This file is the test plan **and** the machine-checked test-case catalogue.
`cargo test -p verilox-testkit --test coverage` parses the tables below and
fails if they disagree with `tests/fixtures/`.

LRM clause numbers refer to IEEE 1800-2023. `VLX-*` tags mark verilox
behavior that the LRM does not define (recovery, skipping, analysis output).

---

## 1. Test layers

| # | Layer | Proves | Oracle | Where | When |
|---|---|---|---|---|---|
| L1 | Harness self-tests | fixture headers and catalogue are valid | rules in testkit | `crates/verilox-testkit` | every push |
| L2 | Fixture validity | fixtures are (in)valid SystemVerilog as claimed | slang | `scripts/check_fixtures_with_slang.py` | every push |
| L3 | Unit tests | small functions and data structures | hand-written asserts | `#[cfg(test)]` in each crate | every push |
| L4 | Snapshot tests | stage output did not change unexpectedly | reviewed `.snap` files | `tests/stages.rs` | every push |
| L5 | Invariants | properties that always hold, whatever the output | rules (see 3) | `tests/invariants.rs` | every push |
| L6 | Property tests | arithmetic and lexer laws on random input | reference models | `proptest` in crates | every push |
| L7 | Differential | elaboration matches an independent tool | slang JSON references | `tests/reference/`, `scripts/slang_reference.py` | every push |
| L8 | Equivalence | emitted Verilog means the same as the input | Yosys `equiv_*` passes | `scripts/equiv.sh` | nightly |
| L9 | Corpus | real designs parse and elaborate with zero errors | zero diagnostics | `tests/corpus.rs` | every push (small), nightly (large) |
| L10 | Fuzzing | no panics, hangs or exponential blowups | crash-free | `fuzz/` | manual, before releases |
| L11 | Benchmarks | performance vs Pyverilog and vs ourselves | recorded baselines | `bench/` | per release |
| L12 | API compatibility | the public API, Python stub and JSON keys did not break | entry-point signatures, `Send`/`Sync` checks, `tests/json-keys.txt`, stubtest, cargo-semver-checks against the latest release tag | `crates/verilox/tests/api.rs`, `tests/json_keys.rs`, CI | every push |

A snapshot (L4) only proves the output **did not change**. Correctness comes
from reviewing the first snapshot by hand and from the independent oracles:
slang (L2, L7; pyslang 12.2.0), Yosys (L8), Verilator and Pyverilog
(differential scripts).

## 2. Running

```sh
cargo test --workspace                                    # L1, L3-L6, L9 small
cargo test -p verilox-testkit --test coverage -- --nocapture   # coverage report
python3 scripts/check_fixtures_with_slang.py              # L2
python3 scripts/slang_reference.py --check                # L7 references up to date
scripts/fetch_corpus.sh && cargo test -- --ignored        # L9 corpus
INSTA_UPDATE=always cargo test -p verilox-testkit && cargo insta review   # new snapshots
```

## 3. Invariants (L5)

Checked on every active fixture of the stage. Implemented and unit-tested in
`crates/verilox-testkit/src/invariants.rs`.

| Invariant | Stages | Rule |
|---|---|---|
| no panic | all | any input, including error fixtures, returns diagnostics instead of panicking |
| determinism | all | two runs produce identical output |
| diagnostics match header | all | every `@diag` code produced, no unexpected `E-`/`W-` codes |
| spans in bounds | lex, parse, all diagnostics | every span inside its file, on UTF-8 boundaries |
| preprocessor round-trip | preprocess | the stream's tokens that are not expanded text reproduce the file byte for byte |
| lexer round-trip | lex | concatenating all tokens and trivia reproduces the file byte for byte |
| CST round-trip | parse, codegen `roundtrip_*` | printing the CST reproduces the file byte for byte, also for files with errors |
| parallel = serial | all | running all fixtures on many threads matches a serial run |

## 4. Differential references (L7)

`scripts/slang_reference.py` elaborates each `elab` fixture with slang and
writes a canonical JSON description to `tests/reference/elab/<name>.json`:
instance paths, module names, resolved parameter values, and the width and
signedness of every net and variable. `verilox elab --dump-json` must produce
the same JSON (schema in `tests/reference/README.md`).
References are committed so that comparisons do not need pyslang;
CI regenerates them and fails if they are stale.

## 5. Corpus (L9)

| Design | Parse | Elaborate | Analysis | Notes |
|---|---|---|---|---|
| PicoRV32 | zero errors, CST round-trip | `picorv32` | dataflow vs Pyverilog (normalized copy, `scripts/compare_pyverilog_dataflow.py`), emit + equivalence | Verilog-2005, every push |
| PicoRV32 netlist (Yosys) | zero errors | with `--blackbox-unknown` | cones | `bench/make_netlist.sh`, generated in CI |
| Ibex | all `rtl/*.sv` | `ibex_top`, widths vs Verilator | dataflow | SystemVerilog, every push |
| sv-tests | pass rate tracked | | | nightly |
| CVA6, OpenTitan IPs | | zero errors | | nightly |

## 6. Fixture rules

Header format and naming: `tests/fixtures/README.md`. Summary:

- one feature per fixture, at most 80 lines, aim for under 40
- every fixture lists `@lrm` clauses; they must match its catalogue row
- `error_*` fixtures check recovery as well as the error
- elab and dataflow fixtures name a `@top` (`@top: auto` tests top detection)
- a fixture exists on disk only if it is in the catalogue

---

## 7. Clause scope

Every clause here must be covered by at least one fixture by its phase.
Sub-clauses count (`22.5.1` covers `22.5`).

<!-- scope:begin -->
| Clause | Title | Phase |
|---|---|---|
| 3.12.1 | Compilation units | 1 |
| 3.14.2 | timeunit and timeprecision | 1 |
| 5.3 | White space | 1 |
| 5.4 | Comments | 1 |
| 5.5 | Operators (lexical) | 1 |
| 5.6 | Identifiers, keywords and system names | 1 |
| 5.7.1 | Integer literal constants | 1 |
| 5.7.2 | Real literal constants | 1 |
| 5.8 | Time literals | 1 |
| 5.9 | String literals | 1 |
| 5.12 | Attributes | 1 |
| 6.5 | Nets and variables | 2 |
| 6.6 | Net types | 1 |
| 6.7 | Net declarations | 1 |
| 6.8 | Variable declarations | 1 |
| 6.11 | Integer data types | 1 |
| 6.18 | User-defined types | 1 |
| 6.19 | Enumerations | 1 |
| 6.20 | Constants (parameters) | 1 |
| 6.21 | Scope and lifetime | 1 |
| 6.22 | Type compatibility | 2 |
| 6.23 | Type operator | 1 |
| 6.24 | Casting | 1 |
| 7.2 | Structures | 1 |
| 7.3 | Unions | 1 |
| 7.4 | Packed and unpacked arrays | 1 |
| 7.12 | Array manipulation methods | 1 |
| 9.2 | Structured procedures | 1 |
| 9.3 | Block statements | 1 |
| 9.4 | Procedural timing controls | 1 |
| 9.6 | Process execution control | 1 |
| 10.3 | Continuous assignments | 1 |
| 10.4 | Procedural assignments | 1 |
| 10.6 | Procedural continuous assignments | 3 |
| 10.9 | Assignment patterns | 1 |
| 10.11 | Net aliasing | 1 |
| 11.3 | Operators and precedence | 1 |
| 11.4 | Operator descriptions | 1 |
| 11.5 | Operands and selects | 1 |
| 11.9 | Tagged union expressions and member access | 1 |
| 11.12 | Let construct | 1 |
| 12.4 | Conditional if | 1 |
| 12.5 | Case statements | 1 |
| 12.6 | Pattern matching conditional statements | 1 |
| 12.7 | Loop statements | 1 |
| 12.8 | Jump statements | 1 |
| 13.3 | Tasks | 1 |
| 13.4 | Functions | 1 |
| 13.5 | Subroutine calls and arguments | 1 |
| 22.3 | `resetall | 1 |
| 22.4 | `include | 1 |
| 22.5 | `define, `undef, `undefineall | 1 |
| 22.6 | `ifdef family | 1 |
| 22.7 | `timescale | 1 |
| 22.8 | `default_nettype | 1 |
| 22.9 | `unconnected_drive | 1 |
| 22.10 | `celldefine | 1 |
| 22.11 | `pragma | 1 |
| 22.12 | `line | 1 |
| 22.13 | `__FILE__ and `__LINE__ | 1 |
| 22.14 | `begin_keywords | 1 |
| 15.5 | Named events | 3 |
| 21.4 | Loading memory array data from a file | 2 |
| 23.2 | Module definitions and ports | 1 |

| 23.3 | Module instances and connections | 1 |
| 23.6 | Hierarchical names | 1 |
| 23.8 | Upward name referencing | 1 |
| 23.9 | Scope rules | 3 |
| 23.10 | Overriding module parameters | 1 |
| 25.3 | Interface syntax | 1 |
| 25.5 | Modports | 1 |
| 26 | Packages | 1 |
| 27.3 | Generate syntax | 1 |
| 27.4 | Loop generate constructs | 1 |
| 27.5 | Conditional generate constructs | 1 |
| 28.3 | Gate and switch declarations | 1 |
| 28.8 | Bidirectional pass switches | 3 |
| 28.10 | pullup and pulldown sources | 3 |
| 29 | User-defined primitives | 1 |
| 30 | Specify blocks | 1 |
| 33.4 | Configurations | 1 |
| VLX-CLI | Command-line defines and options | 1 |
| VLX-DIAG | Diagnostic locations and macro traces | 1 |
| VLX-NETLIST | Gate-level netlists | 1 |
| VLX-NONSYNTH | Non-synthesizable constructs kept, ignored by analysis | 1 |
| VLX-RECOVERY | Parser error recovery | 1 |
| VLX-TRANSLATE | Text skipped between translate_off and translate_on comments | 1 |
| VLX-VERIF-SKIP | Verification constructs skipped | 1 |
| 6.10 | Implicit declarations | 2 |
| 11.6 | Expression bit lengths | 2 |
| 11.7 | Signed expressions | 2 |
| 11.8 | Expression evaluation rules | 2 |
| 13.4.3 | Constant functions | 2 |
| 20.6 | Data query functions | 2 |
| 20.8 | Math functions | 2 |
| 20.9 | Bit vector system functions | 2 |
| 27.6 | External names for unnamed generate blocks | 2 |
| VLX-CONST | Constant evaluation beyond the LRM examples | 2 |
| VLX-ELAB | Elaboration structure (memoization, recursion) | 2 |
| VLX-LINT | Width and connection warnings | 2 |
| VLX-DATAFLOW | Drivers, loads, cones, inference reports | 3 |
| VLX-EMIT | Normalized Verilog emitter | 3 |
| VLX-ROUNDTRIP | Lossless CST printing | 3 |
| VLX-RTLIL | RTLIL output for Yosys | 3 |
<!-- scope:end -->

---

## 8. Test-case catalogue

Columns: ID, fixture (`stage/name`), LRM clauses, phase in which the fixture
must exist, what it checks. Diagnostic codes in the description are the
`@diag` codes the fixture expects.

### 8.1 Preprocess

| ID | Fixture | LRM | Phase | Checks |
|---|---|---|---|---|
| PP-01 | `preprocess/define_object` | 22.5.1, 22.5.2 | 1 | object-like macros, macro in macro, `undef |
| PP-02 | `preprocess/define_function_args` | 22.5.1 | 1 | function-like macros, default argument |
| PP-03 | `preprocess/define_multiline` | 22.5.1 | 1 | backslash line continuation in a macro body |
| PP-04 | `preprocess/define_redefine` | 22.5.1 | 1 | redefinition, last definition wins; W-MACRO-REDEFINED |
| PP-05 | `preprocess/undefineall` | 22.5.3 | 1 | `undefineall clears every macro |
| PP-06 | `preprocess/macro_nested_expansion` | 22.5.1 | 1 | macros used in bodies and in actual arguments |
| PP-07 | `preprocess/macro_args_with_commas` | 22.5.1 | 1 | commas inside (), {}, [] and strings do not split arguments |
| PP-08 | `preprocess/macro_not_expanded_in_string` | 22.5.1 | 1 | macro names inside string literals are not expanded |
| PP-09 | `preprocess/token_paste_stringify` | 22.5.1 | 1 | `` token pasting, `" stringification |
| PP-10 | `preprocess/stringify_escaped_quote` | 22.5.1 | 1 | `\`" inside a stringified argument |
| PP-11 | `preprocess/macro_empty_args` | 22.5.1 | 1 | empty actual arguments use defaults or expand to nothing |
| PP-12 | `preprocess/error_macro_arg_count` | 22.5.1 | 1 | too many arguments; E-MACRO-ARGS |
| PP-13 | `preprocess/error_macro_recursion` | 22.5.1 | 1 | self-referential macro is detected; E-MACRO-RECURSION |
| PP-14 | `preprocess/error_undefined_macro` | 22.5.1 | 1 | undefined macro; E-MACRO-UNDEFINED |
| PP-15 | `preprocess/ifdef_nesting` | 22.6 | 1 | nested `ifdef/`elsif/`else with a command-line define |
| PP-16 | `preprocess/ifndef_basic` | 22.6 | 1 | `ifndef with and without else |
| PP-17 | `preprocess/elsif_chain` | 22.6 | 1 | long `elsif chain picks the first true branch only |
| PP-18 | `preprocess/ifdef_inactive_garbage` | 22.6 | 1 | invalid text in inactive branches is ignored |
| PP-19 | `preprocess/ifdef_expression` | 22.6 | 1 | 1800-2023 `ifdef expressions with &&, or, !, -> |
| PP-20 | `preprocess/error_unterminated_ifdef` | 22.6 | 1 | missing `endif; E-UNTERMINATED-CONDITIONAL |
| PP-21 | `preprocess/error_stray_endif` | 22.6 | 1 | `endif without `ifdef; E-STRAY-DIRECTIVE |
| PP-22 | `preprocess/include_guard` | 22.4, 22.6 | 1 | include via -I, guard makes the second include a no-op |
| PP-23 | `preprocess/include_relative_to_file` | 22.4 | 1 | nested include resolves relative to the including file first |
| PP-24 | `preprocess/include_macro_filename` | 22.4, 22.5.1 | 1 | `include `HDR with a macro file name |
| PP-25 | `preprocess/error_include_not_found` | 22.4 | 1 | missing include file; E-INCLUDE-NOT-FOUND |
| PP-26 | `preprocess/error_include_cycle` | 22.4 | 1 | recursive includes without guards; E-INCLUDE-CYCLE |
| PP-27 | `preprocess/file_line_macros` | 22.13 | 1 | `__FILE__ and `__LINE__ values |
| PP-28 | `preprocess/timescale_directive` | 22.7 | 1 | `timescale recorded with its location |
| PP-29 | `preprocess/default_nettype_directive` | 22.8 | 1 | `default_nettype changes recorded per region |
| PP-30 | `preprocess/resetall` | 22.3, 22.8 | 1 | `resetall restores `default_nettype (no `timescale: mixing timescaled and untimescaled modules is an error) |
| PP-31 | `preprocess/cell_directives` | 22.9, 22.10 | 1 | `celldefine, `unconnected_drive and their end directives |
| PP-32 | `preprocess/pragma_directive` | 22.11 | 1 | unknown `pragma is ignored with a note; N-PRAGMA-UNKNOWN |
| PP-33 | `preprocess/line_directive` | 22.12 | 1 | `line remaps reported file and line |
| PP-34 | `preprocess/define_cmdline` | VLX-CLI, 22.5.1 | 1 | +define+ value used, source `ifndef default skipped |
| PP-35 | `preprocess/macro_expansion_sourcemap` | VLX-DIAG, 22.5.1 | 1 | expanded tokens map back to definition and use site |
| PP-36 | `preprocess/error_unterminated_macro_args` | 22.5.1 | 1 | EOF inside macro arguments; E-MACRO-ARGS |
| PP-37 | `preprocess/directive_in_macro_body` | 22.5.1, 22.6 | 1 | `ifdef inside a multi-line macro body is evaluated on expansion |
| PP-38 | `preprocess/error_bad_directive` | 22.7, 22.8 | 1 | malformed `default_nettype and `timescale; E-BAD-DIRECTIVE |
| PP-39 | `preprocess/error_macro_recursion_in_string` | 22.5.1 | 1 | macro used inside its own `" string; E-MACRO-RECURSION once |
| PP-40 | `preprocess/error_macro_recursion_through_args` | 22.5.1 | 1 | recursion through an argument list that runs past the body; E-MACRO-RECURSION once |
| PP-41 | `preprocess/paste_comment` | 22.5.1, 5.4 | 1 | a comment whose delimiters are pasted together is a comment after expansion |
| PP-42 | `preprocess/translate_off` | VLX-TRANSLATE, 5.4 | 1 | text between translate_off and translate_on comments is skipped, in the forms slang reads by default |
| PP-43 | `preprocess/error_translate_off_open` | VLX-TRANSLATE, 5.4 | 1 | a translate_off comment with no translate_on skips the rest of the file and is reported; E-TRANSLATE-OFF |
| PP-44 | `preprocess/paste_in_comment` | 22.5.1, 5.4 | 1 | a paste right after a pasted comment opener keeps the tokens before the comment |

### 8.2 Lex

| ID | Fixture | LRM | Phase | Checks |
|---|---|---|---|---|
| LX-01 | `lex/numeric_literals` | 5.7.1, 5.7.2 | 1 | sized, based, signed, underscored, x/z/?, real |
| LX-02 | `lex/unbased_unsized` | 5.7.1 | 1 | '0 '1 'x 'z |
| LX-03 | `lex/based_literal_spacing` | 5.7.1 | 1 | white space between size, base and digits |
| LX-04 | `lex/signed_based_literals` | 5.7.1 | 1 | 's / 'S with every base |
| LX-05 | `lex/literal_xz_uppercase` | 5.7.1 | 1 | X, Z, H, B, O, D in upper case |
| LX-06 | `lex/large_literal_width` | 5.7.1 | 1 | 128-bit and 1024-bit literals |
| LX-07 | `lex/real_literal_forms` | 5.7.2 | 1 | exponents, signs, underscores in reals |
| LX-08 | `lex/time_literals` | 5.8 | 1 | s ms us ns ps fs with integer and real values |
| LX-09 | `lex/string_escapes` | 5.9 | 1 | \n \t \\ \" \v \f \a octal and hex escapes |
| LX-10 | `lex/escaped_identifiers` | 5.6.1 | 1 | escaped identifiers end at white space |
| LX-11 | `lex/identifiers_dollar_underscore` | 5.6 | 1 | `_` start, `$` inside, case sensitivity |
| LX-12 | `lex/keywords_sv` | 5.6.2 | 1 | SystemVerilog keywords are keywords by default |
| LX-13 | `lex/begin_keywords_2005` | 22.14, 5.6.2 | 1 | under `begin_keywords "1364-2005", `logic` is an identifier |
| LX-14 | `lex/operators_all` | 5.5, 11.3 | 1 | every operator token, longest match (<<<=, ==?, ->, +:, ::) |
| LX-15 | `lex/apostrophe_contexts` | 5.7.1, 6.24, 10.9 | 1 | ' in literals, casts and assignment patterns |
| LX-16 | `lex/comments_attributes` | 5.4, 5.12 | 1 | comments as trivia, (* *) attributes |
| LX-17 | `lex/attribute_vs_star_sensitivity` | 5.12, 9.4.2 | 1 | @(*) and @ (*) are not attributes |
| LX-18 | `lex/system_and_time` | 5.6.3, 5.8, 5.9, 22.7 | 1 | system names, time literals, strings |
| LX-19 | `lex/whitespace_crlf_tabs` | 5.3 | 1 | CRLF line endings, tabs, form feeds |
| LX-20 | `lex/utf8_in_comments` | 5.4 | 1 | non-ASCII text in comments and strings is preserved |
| LX-21 | `lex/error_bad_digit` | 5.7.1 | 1 | digit invalid for its base; E-BAD-DIGIT |
| LX-22 | `lex/error_unterminated_string` | 5.9 | 1 | newline inside a string; E-UNTERMINATED-STRING |
| LX-23 | `lex/error_unterminated_comment` | 5.4 | 1 | block comment without */; E-UNTERMINATED-COMMENT |
| LX-24 | `lex/error_unexpected_char` | 5.3 | 1 | non-ASCII character in code; E-UNEXPECTED-CHAR |
| LX-25 | `lex/error_zero_width_literal` | 5.7.1 | 1 | size 0 in a sized literal; E-BAD-LITERAL-SIZE |

### 8.3 Parse

| ID | Fixture | LRM | Phase | Checks |
|---|---|---|---|---|
| PA-001 | `parse/module_ansi_ports` | 23.2.2.2 | 1 | ANSI header with parameter port list, all directions |
| PA-002 | `parse/module_nonansi_ports` | 23.2.2.1 | 1 | Verilog-2001 non-ANSI ports |
| PA-003 | `parse/module_empty_forms` | 23.2 | 1 | empty port lists, macromodule, end labels |
| PA-004 | `parse/port_implicit_types` | 23.2.2.2, 6.7 | 1 | implicit net ports, reg/signed/var ports |
| PA-005 | `parse/port_unpacked_dims` | 23.2.2.2, 7.4 | 1 | ports with packed and unpacked dimensions |
| PA-006 | `parse/port_explicit_names` | 23.2.2.1 | 1 | explicit port expressions .name(expr) in the header |
| PA-007 | `parse/timeunit_decl` | 3.14.2 | 1 | timeunit and timeprecision in a module |
| PA-008 | `parse/unit_scope_decls` | 3.12.1 | 1 | typedefs, functions and localparams outside modules |
| PA-010 | `parse/parameters` | 6.20.2, 6.20.3, 6.20.4 | 1 | typed, type and local parameters |
| PA-011 | `parse/param_list_implicit_keyword` | 6.20.2 | 1 | parameter port list without repeated keyword |
| PA-012 | `parse/param_body_decls` | 6.20.2, 6.20.4 | 1 | parameters and localparams declared in the body |
| PA-013 | `parse/defparam_stmt` | 23.10.1 | 1 | defparam with hierarchical target |
| PA-020 | `parse/struct_enum_typedef` | 6.18, 6.19, 7.2.1, 7.3.1 | 1 | enum, packed struct, packed union |
| PA-021 | `parse/net_declarations` | 6.7 | 1 | wire, tri, wand, wor, uwire, supply nets, strengths, delays |
| PA-022 | `parse/variable_declarations` | 6.8 | 1 | logic, reg, bit, var with initializers |
| PA-023 | `parse/packed_unpacked_dims` | 7.4 | 1 | multi-dimensional packed and unpacked arrays |
| PA-024 | `parse/enum_forms` | 6.19 | 1 | anonymous enums, base types, name ranges |
| PA-025 | `parse/integer_atom_types` | 6.11 | 1 | byte, shortint, int, longint, integer, time, signing |
| PA-026 | `parse/casts` | 6.24 | 1 | type, size, sign and typedef casts |
| PA-027 | `parse/assignment_patterns` | 10.9 | 1 | positional, named and default patterns |
| PA-028 | `parse/typedef_forward` | 6.18 | 1 | forward typedef followed by the definition |
| PA-030 | `parse/operator_precedence` | 11.3.2 | 1 | precedence and associativity |
| PA-031 | `parse/concat_replication` | 11.4.12 | 1 | nested concatenation and replication |
| PA-032 | `parse/part_selects` | 11.5.1 | 1 | bit, part and indexed part selects, multi-dimensional |
| PA-033 | `parse/streaming_operators` | 11.4.14 | 1 | {<< {}} and {>> {}} with slice sizes |
| PA-034 | `parse/system_function_calls` | 20.6, 20.8 | 1 | $clog2, $bits, $signed in constant and normal expressions |
| PA-035 | `parse/increment_assignment_ops` | 11.4.1, 11.4.2 | 1 | ++, --, +=, <<= and friends |
| PA-036 | `parse/wildcard_equality` | 11.4.6 | 1 | ==? and !=? |
| PA-037 | `parse/inside_operator` | 11.4.13 | 1 | inside with values and ranges |
| PA-038 | `parse/conditional_nested` | 11.4.11 | 1 | nested ?: is right-associative |
| PA-039 | `parse/error_bad_expression` | VLX-RECOVERY | 1 | missing operand, next statement still parsed; E-EXPECTED-TOKEN |
| PA-040 | `parse/always_variants` | 9.2.2 | 1 | always_ff, always_comb, always_latch, always @* |
| PA-041 | `parse/case_unique_priority` | 12.5.3, 12.5.1, 11.4.13 | 1 | unique/priority case, casez, inside |
| PA-042 | `parse/if_unique_priority` | 12.4.2 | 1 | unique if, unique0 if, priority if |
| PA-043 | `parse/loop_statements` | 12.7 | 1 | for, while, do-while, repeat, forever, foreach |
| PA-044 | `parse/casex_casez` | 12.5.1 | 1 | casex and casez with wildcard items |
| PA-045 | `parse/case_inside` | 12.5.4 | 1 | case inside with ranges |
| PA-046 | `parse/named_blocks_labels` | 9.3.5 | 1 | named blocks, end labels, statement labels |
| PA-047 | `parse/event_controls` | 9.4.2 | 1 | edge lists with or/comma, @*, @(*), iff |
| PA-048 | `parse/continuous_assign_forms` | 10.3 | 1 | assign with delay, strength, multiple targets |
| PA-049 | `parse/jump_statements` | 12.8 | 1 | return, break, continue |
| PA-050 | `parse/procedural_assignments` | 10.4 | 1 | blocking, nonblocking, intra-assignment timing |
| PA-051 | `parse/initial_final_blocks` | 9.2.1, 9.2.3, VLX-NONSYNTH | 1 | initial and final kept with a note; N-NONSYNTH |
| PA-055 | `parse/functions_tasks` | 13.3, 13.4 | 1 | automatic function and task |
| PA-056 | `parse/function_void_default_args` | 13.4.1, 13.5.3, 13.5.4 | 1 | void functions, default and named arguments |
| PA-057 | `parse/function_nonansi_args` | 13.4 | 1 | Verilog-2001 function with body declarations |
| PA-058 | `parse/function_return_forms` | 13.4.1 | 1 | return statement and assignment to function name |
| PA-060 | `parse/instances` | 23.3.2, 23.3.3.5 | 1 | named, positional, .name connections, instance arrays |
| PA-061 | `parse/instance_wildcard_connect` | 23.3.2.4 | 1 | .* with explicit overrides |
| PA-062 | `parse/instance_unconnected_ports` | 23.3.2 | 1 | empty .a() and empty positional slots |
| PA-063 | `parse/multiple_instances_one_stmt` | 23.3 | 1 | several instances in one statement |
| PA-064 | `parse/hierarchical_references` | 23.6 | 1 | dotted hierarchical names in expressions |
| PA-070 | `parse/generate_constructs` | 27.4, 27.5 | 1 | for/if/case generate with names |
| PA-071 | `parse/generate_unnamed_blocks` | 27.5, 27.6 | 1 | unnamed generate blocks |
| PA-072 | `parse/generate_region_nested` | 27.3, 27.4 | 1 | generate region with nested loops |
| PA-073 | `parse/genvar_outside_loop` | 27.4 | 1 | genvar declared before the loop |
| PA-080 | `parse/package_import` | 26.2, 26.3 | 1 | package items, header import, scoped call |
| PA-081 | `parse/import_forms` | 26.3, 26.6 | 1 | wildcard and explicit imports, export |
| PA-085 | `parse/interface_modport` | 25.3, 25.5 | 1 | interface with modports and an interface port |
| PA-086 | `parse/interface_port_forms` | 25.3, 25.5 | 1 | generic interface ports, modport-qualified ports |
| PA-090 | `parse/gate_level_netlist` | VLX-NETLIST, 5.6.1 | 1 | Yosys-style netlist with escaped names |
| PA-091 | `parse/gate_primitives` | 28.3 | 1 | built-in gates with and without names and delays |
| PA-092 | `parse/udp_declaration` | 29 | 1 | combinational and sequential UDPs |
| PA-093 | `parse/netlist_escaped_assigns` | VLX-NETLIST, 5.6.1 | 1 | assigns and selects on escaped names |
| PA-094 | `parse/specify_block` | 30, VLX-NONSYNTH | 1 | specify block kept with a note; N-NONSYNTH |
| PA-095 | `parse/cell_library_module` | VLX-NETLIST, 22.10, 29 | 1 | cell library style module with celldefine and UDP |
| PA-100 | `parse/verif_skip_class` | VLX-VERIF-SKIP | 1 | class skipped; W-VERIF-SKIP |
| PA-101 | `parse/verif_skip_assertions` | VLX-VERIF-SKIP | 1 | property and concurrent assertions skipped; W-VERIF-SKIP |
| PA-102 | `parse/verif_skip_strict` | VLX-VERIF-SKIP | 1 | strict mode turns skip into error; E-VERIF-SKIP |
| PA-103 | `parse/verif_skip_covergroup` | VLX-VERIF-SKIP | 1 | covergroup skipped; W-VERIF-SKIP |
| PA-104 | `parse/verif_skip_program` | VLX-VERIF-SKIP | 1 | program block skipped; W-VERIF-SKIP |
| PA-105 | `parse/verif_skip_clocking` | VLX-VERIF-SKIP | 1 | clocking block skipped; W-VERIF-SKIP |
| PA-106 | `parse/verif_skip_immediate_assert` | VLX-VERIF-SKIP | 1 | immediate assert in procedural code skipped; W-VERIF-SKIP |
| PA-107 | `parse/verif_skip_dpi` | VLX-VERIF-SKIP | 1 | DPI import skipped; W-VERIF-SKIP |
| PA-108 | `parse/verif_skip_checker` | VLX-VERIF-SKIP | 1 | checker skipped; W-VERIF-SKIP |
| PA-109 | `parse/verif_skip_nested_ends` | VLX-VERIF-SKIP | 1 | skip region ends at the right endclass despite nested ends; W-VERIF-SKIP |
| PA-110 | `parse/nonsynth_kept` | VLX-NONSYNTH, 9.2.1 | 1 | delays and system tasks kept with a note; N-NONSYNTH |
| PA-120 | `parse/error_missing_semicolon` | VLX-RECOVERY | 1 | recovery after missing ;; E-EXPECTED-TOKEN |
| PA-121 | `parse/error_unclosed_begin` | VLX-RECOVERY | 1 | begin without end reported at endmodule; E-EXPECTED-TOKEN |
| PA-122 | `parse/error_missing_endmodule` | VLX-RECOVERY | 1 | EOF inside a module; E-EXPECTED-TOKEN |
| PA-123 | `parse/error_multiple_independent` | VLX-RECOVERY | 1 | three errors in three modules, each reported once; E-EXPECTED-TOKEN |
| PA-124 | `parse/error_in_macro_expansion` | VLX-DIAG, 22.5.1 | 1 | error inside expanded text points at use and definition; E-EXPECTED-TOKEN |
| PA-125 | `parse/error_keyword_as_identifier` | VLX-RECOVERY, 5.6.2 | 1 | keyword used as a name; E-EXPECTED-TOKEN |
| PA-126 | `parse/method_call_on_member` | 6.19.5, 12.7.1 | 1 | method calls on members, two-variable for-init |
| PA-127 | `parse/error_nesting_depth` | VLX-RECOVERY, 11.3 | 1 | nesting past the parser limit; E-NESTING-DEPTH |
| PA-128 | `parse/default_disable` | VLX-VERIF-SKIP | 1 | default disable iff is skipped with a warning |
| PA-129 | `parse/param_named_type_dims` | 6.20.1, 7.4.1 | 1 | a parameter of a named type with packed dimensions, next to one with unpacked dimensions |
| PA-130 | `parse/let_declaration` | 11.12 | 1 | let declarations with typed, untyped and default formals, and without formals |
| PA-131 | `parse/array_method_keywords` | 7.12 | 1 | array methods named by keywords, methods without parentheses and with clauses |
| PA-132 | `parse/verif_skip_out_of_block` | VLX-VERIF-SKIP | 1 | a method and a constraint defined outside their class skipped; W-VERIF-SKIP |
| PA-133 | `parse/verif_skip_random_statements` | VLX-VERIF-SKIP | 1 | randcase and randsequence skipped as statements; W-VERIF-SKIP |
| PA-134 | `parse/verif_skip_inline_constraint` | VLX-VERIF-SKIP | 1 | inline constraints of randomize calls skipped; W-VERIF-SKIP |
| PA-135 | `parse/verif_skip_class_handles` | VLX-VERIF-SKIP | 1 | specialized class handles, typed constructors and shallow copies parse |
| PA-136 | `parse/type_op_compare` | 6.23 | 1 | type() operands of equality operators, as a case selector and as case items |
| PA-137 | `parse/nettype_decl` | 6.6.7 | 1 | nettype declarations with a data type, a resolution function, a package-qualified function and another nettype; N-NONSYNTH |
| PA-138 | `parse/tagged_union_expr` | 7.3.2, 11.9 | 1 | tagged union types; tagged expressions without a value, with a value, a pattern and a nested tagged value |
| PA-139 | `parse/pattern_matching` | 12.6.1, 12.6.2, 12.6.3 | 1 | patterns in case matches items with &&& guards, if conditions and conditional operators |
| PA-140 | `parse/error_resetall_in_module` | 22.3 | 1 | `resetall inside a module is an error, before and between modules it is not; E-RESETALL |
| PA-141 | `parse/net_alias` | 10.11 | 1 | alias of two and three nets, with selects and concatenations |
| PA-142 | `parse/config_block` | 33.4 | 1 | a config block is kept as text and noted once |
| PA-143 | `parse/udp_instance_unnamed` | 29.8 | 1 | primitive instances without a name, with strengths and delays, several in one statement |

### 8.4 Elaboration

| ID | Fixture | LRM | Phase | Checks |
|---|---|---|---|---|
| EL-001 | `elab/param_override` | 23.10.2, 6.20.2 | 2 | default, named, positional overrides, dependent parameter |
| EL-002 | `elab/generate_unroll` | 27.4, 27.5 | 2 | loop and if generate unroll to named scopes |
| EL-003 | `elab/hierarchy_memo` | VLX-ELAB | 2 | four instances, two specializations |
| EL-004 | `elab/width_context` | 11.6 | 2 | context-determined width keeps the carry |
| EL-005 | `elab/signed_unsigned_mix` | 11.7, 11.8.1 | 2 | mixed signedness compare, sign extension |
| EL-006 | `elab/struct_widths` | 7.2.1, 20.6.2 | 2 | $bits of a struct with an enum member |
| EL-007 | `elab/package_param` | 26.3 | 2 | package parameter and typedef in port widths |
| EL-008 | `elab/implicit_net` | 6.10 | 2 | implicit 1-bit wire from a port connection; N-IMPLICIT-NET |
| EL-009 | `elab/width_truncation` | VLX-LINT, 11.6 | 2 | truncating assignment; W-WIDTH-TRUNC |
| EL-010 | `elab/error_default_nettype_none` | 22.8, 6.10 | 2 | undeclared net with none; E-UNDECLARED |
| EL-011 | `elab/error_unknown_module` | 23.3 | 2 | undefined module; E-UNKNOWN-MODULE |
| EL-012 | `elab/netlist_blackbox` | VLX-NETLIST | 2 | undefined cells black-boxed; N-BLACKBOX |
| EL-013 | `elab/interface_modport` | 25.3, 25.5 | 2 | interface instance, modport directions, parameterized width |
| EL-014 | `elab/interface_generic_port` | 25.3, 25.5 | 2 | generic interface port with modport selection |
| EL-015 | `elab/interface_array` | 25.3 | 2 | array of interface instances |
| EL-016 | `elab/error_modport_direction` | 25.5 | 2 | driving an input modport signal; E-MODPORT-DIR |
| EL-020 | `elab/top_autodetect` | 23.3.1 | 2 | uninstantiated modules become tops |
| EL-021 | `elab/param_dependent_chain` | 6.20.2 | 2 | parameter chains recomputed after override |
| EL-022 | `elab/param_type_override` | 6.20.3 | 2 | type parameter override changes widths |
| EL-023 | `elab/error_localparam_override` | 6.20.4 | 2 | overriding a localparam; E-PARAM-LOCAL |
| EL-024 | `elab/defparam_override` | 23.10.1 | 2 | defparam applied with a warning; W-DEFPARAM |
| EL-025 | `elab/param_constant_function` | 13.4.3 | 2 | parameter computed by a constant function |
| EL-026 | `elab/param_real_string` | 6.20.2 | 2 | real and string parameters |
| EL-027 | `elab/error_param_unknown` | 23.10.2 | 2 | override of a missing parameter; E-PARAM-UNKNOWN |
| EL-030 | `elab/generate_case` | 27.5 | 2 | case generate selects one branch |
| EL-031 | `elab/generate_nested_loops` | 27.4 | 2 | nested loops name scopes g[i].h[j] |
| EL-032 | `elab/generate_unnamed_genblk` | 27.6 | 2 | unnamed blocks named genblkN |
| EL-033 | `elab/generate_bound_from_override` | 27.4, 23.10.2 | 2 | loop bound from an overridden parameter |
| EL-034 | `elab/generate_else_if_chain` | 27.5, 27.6 | 2 | else-if chain opens one scope; unnamed final else is genblkN |
| EL-035 | `elab/generate_scope_localparam` | 27.4, 6.20.4 | 2 | localparam per generate block sets widths, not instance params |
| EL-040 | `elab/width_self_determined` | 11.6.1 | 2 | concatenation operands are self-determined |
| EL-041 | `elab/width_shift_power` | 11.6.1 | 2 | shift amount and exponent are self-determined |
| EL-042 | `elab/width_comparison` | 11.6.1, 11.8.1 | 2 | comparison operands sized to the max, result 1 bit |
| EL-043 | `elab/width_conditional` | 11.6.1, 11.4.11 | 2 | ?: operands sized to the max |
| EL-044 | `elab/unbased_unsized_fill` | 5.7.1, 11.6 | 2 | '1 fills the context width |
| EL-045 | `elab/signed_arith_shift` | 11.4.10, 11.7 | 2 | >>> on signed and unsigned operands |
| EL-046 | `elab/literal_truncation` | 5.7.1, VLX-LINT | 2 | 8'd300 truncates; W-LITERAL-TRUNC |
| EL-047 | `elab/port_width_mismatch` | 23.3.2, VLX-LINT | 2 | port width mismatch; W-PORT-WIDTH |
| EL-050 | `elab/const_eval_4state` | 11.4, VLX-CONST | 2 | x and z propagate through constant expressions |
| EL-051 | `elab/const_eval_div_by_zero` | 11.4.2, VLX-CONST | 2 | division by zero yields x |
| EL-052 | `elab/const_eval_system_functions` | 20.6.2, 20.8.1 | 2 | $clog2 edge cases, $bits of types |
| EL-053 | `elab/const_eval_wide` | VLX-CONST | 2 | 200-bit parameter arithmetic |
| EL-054 | `elab/enum_auto_values` | 6.19 | 2 | explicit then auto-incremented enum values |
| EL-055 | `elab/error_enum_duplicate_value` | 6.19 | 2 | duplicate enum value; E-ENUM-DUP |
| EL-056 | `elab/assignment_pattern_params` | 10.9.1, 10.9.2 | 2 | struct, array and replication patterns in parameters |
| EL-057 | `elab/param_string_to_int` | 5.9, 6.20.2 | 2 | string literal in an integral parameter |
| EL-060 | `elab/port_dot_star_resolution` | 23.3.2.4 | 2 | .* binds same-named signals |
| EL-061 | `elab/error_port_unknown` | 23.3.2.2 | 2 | connection to a missing port; E-PORT-UNKNOWN |
| EL-062 | `elab/unconnected_input` | 23.3.2, VLX-LINT | 2 | unconnected input; N-UNCONNECTED |
| EL-063 | `elab/instance_array_slicing` | 23.3.3.5 | 2 | instance array port slicing |
| EL-064 | `elab/hierarchical_reference_resolve` | 23.6 | 2 | dotted references resolved to signals |
| EL-065 | `elab/package_wildcard_precedence` | 26.3 | 2 | local declaration wins over wildcard import |
| EL-066 | `elab/unpacked_array_ports` | 7.4, 23.3.3 | 2 | unpacked array ports connect element-wise |
| EL-067 | `elab/nested_struct_widths` | 7.2.1 | 2 | nested packed struct member offsets |
| EL-068 | `elab/typedef_shadowing` | 6.18, 26.3 | 2 | module typedef shadows an imported one |
| EL-069 | `elab/error_recursive_instantiation` | VLX-ELAB | 2 | unbounded self-instantiation; E-RECURSIVE-INST |
| EL-070 | `elab/netlist_cell_library` | VLX-NETLIST | 2 | cell definitions from a -v library file (needs @library) |
| EL-071 | `elab/interface_in_generate` | 25.3, 27.4 | 2 | interface instances inside generate loops |
| EL-072 | `elab/error_interface_member_unknown` | 25.5 | 2 | access to a missing interface member; E-UNDECLARED |
| EL-073 | `elab/error_width_limit` | 7.4.1 | 2 | dimension or packed type over 2^24 - 1 bits; E-WIDTH-LIMIT |
| EL-074 | `elab/error_literal_too_wide` | 5.7.1 | 2 | sized literal over 2^24 - 1 bits; E-BAD-LITERAL-SIZE |
| EL-075 | `elab/replication_zero` | 11.4.12.1 | 2 | zero replication inside a concatenation adds no bits |
| EL-076 | `elab/error_elab_limit` | 23.3.3 | 2 | instance array over 65536 elements; E-ELAB-LIMIT |
| EL-077 | `elab/instance_array_2d` | 23.3.3 | 2 | two-dimensional instance array, one instance per index pair |
| EL-078 | `elab/error_const_function_steps` | 13.4.3 | 2 | constant functions with endless for and while loops stop after the step budget; E-ELAB-LIMIT |
| EL-079 | `elab/error_const_function_nested_steps` | 13.4.3 | 2 | nested constant function calls share one step budget; E-ELAB-LIMIT once |
| EL-080 | `elab/const_function_scopes` | 13.4.3 | 2 | equal constant function calls in different instances see each instance's parameters |
| EL-081 | `elab/recursive_body_parameter` | 23.10, 27.5 | 2 | recursion that ends by a parameter declared in the module body |
| EL-082 | `elab/equal_instances` | 23.6, 27.4 | 2 | equal instances keep their own paths; hierarchical names reach into each |
| EL-083 | `elab/unexpanded_modules` | VLX-ELAB | 2 | without expansion each module appears once for each parameter set |
| EL-084 | `elab/package_self_reference` | 26.3, 20.8.1 | 2 | a package names its own items through its scope |
| EL-085 | `elab/const_function_members` | 13.4.3, 7.2.1, 11.4.12 | 2 | a constant function assigns members, part selects, elements and concatenations of its variables |
| EL-086 | `elab/macro_across_files` | 3.12.1, 22.5.1 | 2 | a macro of the first file is defined in the library after it |
| EL-087 | `elab/const_function_foreach` | 13.4.3, 12.7.3, 12.8 | 2 | a constant function loops with foreach, with break and over two dimensions |
| EL-088 | `elab/const_function_increment` | 13.4.3, 11.4.2 | 2 | a constant function increments variables inside conditions and other expressions |
| EL-089 | `elab/const_function_compound` | 13.4.3, 11.4.1, 11.6.1, 13.5.3, 13.5.4 | 2 | compound assignments in constant functions at the width of the wider operand; arguments by name and default |
| EL-090 | `elab/const_function_recursive` | 13.4.2, 13.4.3 | 2 | a constant function that calls itself |
| EL-091 | `elab/const_function_widths` | 13.4.3, 11.6.1, 12.5, 12.5.1, 11.4.13 | 2 | a constant function returns at the width of its result, and case and inside compare at the widest operand, with the sign of all of them |
| EL-092 | `elab/port_default` | 23.2.2.4 | 2 | an input port with a default is not reported when it is left out |
| EL-093 | `elab/struct_unpacked` | 7.2, 13.4.3 | 2 | an array member of an unpacked struct takes the bits of all its elements |
| EL-094 | `elab/width_truncation_concat` | VLX-LINT, 11.6, 11.4.12 | 2 | an assignment to a concatenation narrower than its value truncates; W-WIDTH-TRUNC |
| EL-095 | `elab/param_string_literal` | 6.20, 5.9 | 2 | a parameter without a type set from a string literal is a packed value of 8 bits a character |
| EL-096 | `elab/pattern_default_nested` | 10.9.1, 10.9.2 | 2 | a default item applies to every element of every unpacked dimension and to each struct member, unless its type matches the element |
| EL-097 | `elab/readmem_missing_file` | 21.4 | 2 | a memory file that cannot be read leaves the contents unknown; W-READMEM |
| EL-098 | `elab/array_reduction_with_params` | 7.12.3 | 2 | constant reductions with with clauses, at the type of the with expression |
| EL-099 | `elab/type_op_compare` | 6.23, 6.22.1 | 2 | type() of a data type, a type parameter and an expression; equality operators fold to whether the types match |
| EL-100 | `elab/nettype_decl` | 6.6.7 | 2 | nets declared with a nettype, and with a nettype naming another, are nets of its data type; N-NONSYNTH |
| EL-101 | `elab/tagged_union_layout` | 7.3.2, 11.9 | 2 | tagged union widths with tag bits for the member count, and constant tagged values with the tag above the right-justified member |
| EL-102 | `elab/error_redeclared` | 6.5, 23.2.2 | 2 | a variable declared again as a net and an ANSI port declared again in the body; E-REDECLARED |
| EL-103 | `elab/nonansi_port_redeclare` | 23.2.2 | 2 | a non-ANSI port declaration completed by one net or variable declaration, before or after it, is no redeclaration |
| EL-104 | `elab/error_var_drivers` | 6.5 | 2 | a variable with continuous and procedural drivers, two continuous drivers, or an output port and a procedural driver; separate bits are fine; E-VAR-DRIVERS |
| EL-105 | `elab/error_proc_net` | 10.3, 10.4 | 2 | a net assigned in initial and always blocks and with ++; E-PROC-NET |
| EL-106 | `elab/error_void_return` | 13.4.1 | 2 | a return with a value from a void function, called or not; E-VOID-RETURN |
| EL-107 | `elab/error_enum_assign` | 6.19.3, 6.19.4 | 2 | integers, arithmetic, another enum type, compound assignments and ++ on an enum variable; E-ENUM-ASSIGN |
| EL-108 | `elab/enum_assign_ok` | 6.19.3 | 2 | enum constants, same-type variables, casts, conditional operators and enum parameters assign without errors |
| EL-109 | `elab/error_enum_value` | 6.19 | 2 | a sized enum value whose size differs from the base type; E-ENUM-VALUE |
| EL-110 | `elab/error_unknown_type` | 6.18 | 2 | a type name that nothing declares, in a typedef and a declaration, and a forward typedef never completed; a completed forward typedef is accepted; E-UNKNOWN-TYPE |
| EL-111 | `elab/error_undeclared_const` | 6.20.2, 6.18 | 2 | an undeclared name in a dimension, a structure member and a parameter value; pattern keys and constant function calls are accepted; E-UNDECLARED |
| EL-112 | `elab/error_specparam` | 6.20.5 | 2 | a specparam in the value of a parameter or localparam, not in another specparam; E-SPECPARAM |
| EL-113 | `elab/error_packed_init` | 7.2.2 | 2 | a default value on a member of a packed structure, not of an unpacked one; E-PACKED-INIT |
| EL-114 | `elab/error_select_width` | 11.5.1, 7.4.3 | 2 | an indexed part-select of zero or negative width, read and written; E-SELECT-WIDTH |
| EL-115 | `elab/error_stream_width` | 11.4.14.3 | 2 | a stream wider than its target in an initializer, a continuous and a procedural assignment; E-STREAM-WIDTH |
| EL-116 | `elab/error_pattern_count` | 10.9.1, 10.9.2 | 2 | a positional pattern with the wrong number of values for an array or a structure; replication, default and nested patterns are accepted; E-PATTERN-COUNT |
| EL-117 | `elab/error_enum_assign_port` | 6.19.3, 23.3.3, 13.5 | 2 | an integer on an enum input port, a non-enum output on an enum variable and an integer for an enum argument; casts and values of the type are accepted; E-ENUM-ASSIGN |
| EL-118 | `elab/typedef_unpacked_dims` | 7.4.4, 6.18 | 2 | dimensions of a declaration are outside the unpacked dimensions of its type |
| EL-119 | `elab/enum_packed_array` | 6.19.3, 7.4.1 | 2 | a packed array of an enum type takes values that are not of the enum type |
| EL-120 | `elab/error_generate_loop_limit` | 27.4 | 2 | endless generate loops, nested, in a finite loop and in several instances, are one error each and build no blocks; E-ELAB-LIMIT |
| EL-121 | `elab/error_genvar_repeat` | 27.4 | 2 | a genvar with the same value twice ends the loop with one error and keeps the blocks before it; E-GENVAR-REPEAT |
| EL-122 | `elab/error_instance_name` | 23.3.2, 29.8 | 2 | only an instance of a primitive can go without a name; E-INSTANCE-NAME |
| EL-123 | `elab/condition_chain` | 11.4.11, 12.4.1 | 2 | 640 conditions in one `?:` chain and in one `else if` chain, which nest in their last branch but do not reach the nesting limit |

### 8.5 Dataflow

| ID | Fixture | LRM | Phase | Checks |
|---|---|---|---|---|
| DF-01 | `dataflow/simple_assign` | VLX-DATAFLOW, 10.3 | 3 | drivers and loads through a wire |
| DF-02 | `dataflow/reg_with_reset` | VLX-DATAFLOW, 9.2.2.4 | 3 | register with async reset and enable |
| DF-03 | `dataflow/mux_case` | VLX-DATAFLOW, 12.5 | 3 | case becomes a mux with default |
| DF-04 | `dataflow/bit_range_drivers` | VLX-DATAFLOW | 3 | disjoint bit-range drivers are not a conflict |
| DF-05 | `dataflow/hierarchical_cone` | VLX-DATAFLOW, 23.3 | 3 | fan-in cone across an instance |
| DF-06 | `dataflow/multiple_drivers` | VLX-DATAFLOW, 10.3 | 3 | two drivers on the same bits; W-MULTI-DRIVER |
| DF-07 | `dataflow/latch_inferred` | VLX-DATAFLOW, 9.2.2.2 | 3 | incomplete always_comb; W-LATCH-INFERRED |
| DF-10 | `dataflow/sync_reset_register` | VLX-DATAFLOW, 9.2.2.4 | 3 | synchronous reset recognized |
| DF-11 | `dataflow/register_without_reset` | VLX-DATAFLOW | 3 | registers without reset listed |
| DF-12 | `dataflow/register_enable_chain` | VLX-DATAFLOW | 3 | nested enables combine |
| DF-13 | `dataflow/blocking_order_comb` | VLX-DATAFLOW, 10.4.1 | 3 | blocking order inside always_comb |
| DF-14 | `dataflow/nonblocking_swap` | VLX-DATAFLOW, 10.4.2 | 3 | nonblocking swap reads old values |
| DF-15 | `dataflow/loop_unrolled_comb` | VLX-DATAFLOW, 12.7 | 3 | loop in always_comb unrolled into a reduction |
| DF-16 | `dataflow/function_inlined` | VLX-DATAFLOW, 13.4 | 3 | dataflow through a function body |
| DF-17 | `dataflow/struct_field_drivers` | VLX-DATAFLOW, 7.2 | 3 | struct fields as bit ranges |
| DF-18 | `dataflow/memory_inference` | VLX-DATAFLOW, 7.4 | 3 | unpacked array written in always_ff becomes a memory |
| DF-19 | `dataflow/combinational_loop` | VLX-DATAFLOW | 3 | combinational loop; W-COMB-LOOP |
| DF-20 | `dataflow/undriven_signal` | VLX-DATAFLOW | 3 | read but never driven; W-UNDRIVEN |
| DF-21 | `dataflow/unused_signal` | VLX-DATAFLOW | 3 | driven but never read; N-UNUSED |
| DF-22 | `dataflow/cone_stops_at_registers` | VLX-DATAFLOW | 3 | fan-in cone stops at register outputs |
| DF-23 | `dataflow/fanout_multi_level` | VLX-DATAFLOW | 3 | fan-out cone through two instance levels |
| DF-24 | `dataflow/interface_signal_flow` | VLX-DATAFLOW, 25.5 | 3 | drivers through modport signals |
| DF-25 | `dataflow/generate_signal_flow` | VLX-DATAFLOW, 27.4 | 3 | drivers inside generate scopes named by path |
| DF-26 | `dataflow/netlist_cone` | VLX-DATAFLOW, VLX-NETLIST | 3 | cone through black-box cells |
| DF-27 | `dataflow/unique_case_parallel` | VLX-DATAFLOW, 12.5.3 | 3 | unique case marked parallel |
| DF-28 | `dataflow/always_latch_no_warning` | VLX-DATAFLOW, 9.2.2.3 | 3 | intentional latch, no warning |
| DF-29 | `dataflow/tristate_driver` | VLX-DATAFLOW | 3 | 'z driver recognized as tristate |
| DF-30 | `dataflow/constant_driver` | VLX-DATAFLOW | 3 | tie-off constants reported |
| DF-31 | `dataflow/fsm_two_process` | VLX-DATAFLOW, 6.19, 12.5 | 3 | enum state machine with a next-state process |
| DF-32 | `dataflow/fsm_one_process` | VLX-DATAFLOW, 12.5 | 3 | state machine in one clocked case, no reset |
| DF-33 | `dataflow/instance_array_outputs` | VLX-DATAFLOW, 23.3.3.5 | 3 | instance array connections split per instance |
| DF-34 | `dataflow/fsm_value_conditions` | VLX-DATAFLOW, 11.4.5, 11.8.2 | 3 | FSM conditions on multi-bit and signed values kept |
| DF-35 | `dataflow/fsm_wide_label` | VLX-DATAFLOW, 12.5, 11.8.2 | 3 | case label wider than the state never matches |
| DF-36 | `dataflow/fsm_constant_load` | VLX-DATAFLOW, 9.2.2.4 | 3 | constant loaded under one signal is a transition |
| DF-37 | `dataflow/instance_array_2d` | VLX-DATAFLOW, 23.3.3.5 | 3 | connection split over a two-dimensional instance array |
| DF-38 | `dataflow/cast_type_and_sign` | VLX-DATAFLOW, 6.24.1 | 3 | enum, struct and sign casts keep their operand's bits |
| DF-39 | `dataflow/cast_resize` | VLX-DATAFLOW, 6.24.1, 11.8.2 | 3 | size casts truncate or extend like an assignment |
| DF-40 | `dataflow/inside_set` | VLX-DATAFLOW, 11.4.13 | 3 | inside as equality, wildcard and range comparisons |
| DF-41 | `dataflow/casez_wildcard_labels` | VLX-DATAFLOW, 12.5.1 | 3 | wildcard labels are not tristate drivers |
| DF-42 | `dataflow/pattern_struct` | VLX-DATAFLOW, 10.9 | 3 | struct patterns by name, position, default and nesting |
| DF-43 | `dataflow/pattern_array` | VLX-DATAFLOW, 10.9 | 3 | array patterns with defaults, index keys and replication |
| DF-44 | `dataflow/local_bit_select` | VLX-DATAFLOW, 7.4.6, 9.3.4 | 3 | selects of a procedural local touch only their bits |
| DF-45 | `dataflow/error_not_expanded` | VLX-DATAFLOW | 3 | dataflow of a design that is not expanded; E-NOT-EXPANDED |
| DF-46 | `dataflow/select_after_index` | VLX-DATAFLOW, 7.4.5, 11.5.1 | 3 | a member or bit select after an index keeps both, whether the index is constant or not |
| DF-47 | `dataflow/write_at_index` | VLX-DATAFLOW, 7.4.6, 10.4.1 | 3 | a combinational write at a run-time index changes every element the index can name |
| DF-48 | `dataflow/memory_byte_enable` | VLX-DATAFLOW, 7.4.6, 11.5.1 | 3 | each write port of a memory has the bits of the word it writes |
| DF-49 | `dataflow/fill_literal_context` | VLX-DATAFLOW, 5.7.1, 11.6.1 | 3 | '1 and '0 take the width of their context, not one bit |
| DF-50 | `dataflow/loop_jumps` | VLX-DATAFLOW, 12.8 | 3 | break skips the later iterations, continue the rest of one, and the loop variable keeps its value |
| DF-51 | `dataflow/disable_block` | VLX-DATAFLOW, 9.6.2 | 3 | disable of an enclosing block skips the rest of it |
| DF-52 | `dataflow/case_inside_range` | VLX-DATAFLOW, 12.5.4, 11.4.13 | 3 | case inside with range labels compares with both bounds |
| DF-53 | `dataflow/parameter_table` | VLX-DATAFLOW, 6.20, 11.5.1 | 3 | a run-time index into a parameter reads its value |
| DF-54 | `dataflow/loop_repeat` | VLX-DATAFLOW, 12.7.2 | 3 | repeat runs its body as often as its count says, also in a clocked process with a counter |
| DF-55 | `dataflow/loop_while` | VLX-DATAFLOW, 12.7.4, 12.7.5, 12.7.6 | 3 | while and do-while run until a counter set before them reaches its bound, forever until its break |
| DF-56 | `dataflow/loop_foreach` | VLX-DATAFLOW, 12.7.3 | 3 | foreach visits each element, over several dimensions or with one left out |
| DF-57 | `dataflow/loop_runtime_exit` | VLX-DATAFLOW, 12.7.1, 12.7.4 | 3 | a loop that a signal can end early, each iteration under the condition of those before |
| DF-58 | `dataflow/loop_not_unrolled` | VLX-DATAFLOW, 12.7.1, 12.7.2, 12.7.4 | 3 | loops whose iterations depend on signals give unknown values over all they read; W-LOOP-UNROLL |
| DF-59 | `dataflow/shadowed_local` | VLX-DATAFLOW, 6.21 | 3 | a local of an inner block is not the local of the same name around it |
| DF-60 | `dataflow/increment_in_expression` | VLX-DATAFLOW, 11.4.2, 12.7.4 | 3 | i++ inside an expression gives the value before it and changes the variable, also in a loop condition |
| DF-61 | `dataflow/loop_variable_reused` | VLX-DATAFLOW, 12.7.1 | 3 | the variable of an inner loop keeps its value for the next iteration of the outer one |
| DF-62 | `dataflow/loop_jumps_instances` | VLX-DATAFLOW, 12.8, 23.3.2 | 3 | equal instances of a module with break are equal in all they hold |
| DF-63 | `dataflow/cast_wider_context` | VLX-DATAFLOW, 6.24.1, 11.6.1, 11.4.1 | 3 | a cast keeps its operand to itself in a wider expression, a comparison or a compound assignment |
| DF-64 | `dataflow/write_past_end` | VLX-DATAFLOW, 11.5.1, 7.4.6 | 3 | a write partly past the end keeps the bits inside and does not reach the next element or member |
| DF-65 | `dataflow/index_past_dimension` | VLX-DATAFLOW, 7.4.6 | 3 | an index past the end of an inner dimension does not select an element of the next row |
| DF-66 | `dataflow/function_arguments` | VLX-DATAFLOW, 13.3, 13.5.3, 13.5.4 | 3 | function arguments by name, left out with a default, and with a direction but no type |
| DF-67 | `dataflow/function_reads_signal` | VLX-DATAFLOW, 13.4 | 3 | a function depends on the signals it reads by name, at their value when it is called |
| DF-68 | `dataflow/task_call` | VLX-DATAFLOW, 13.3, 13.5 | 3 | tasks drive their outputs and the signals they assign by name, in comb and clocked processes |
| DF-69 | `dataflow/task_return` | VLX-DATAFLOW, 12.8, 9.6.2, 13.3 | 3 | return and disable leave a task early without inferring a latch |
| DF-70 | `dataflow/function_output` | VLX-DATAFLOW, 13.4.1, 13.5 | 3 | output arguments of void functions and of calls in expressions, conditions and declarations |
| DF-71 | `dataflow/streaming_target` | VLX-DATAFLOW, 11.4.14.2, 11.4.14.3 | 3 | a streaming concatenation as an assignment target drives its operands |
| DF-72 | `dataflow/call_not_followed` | VLX-DATAFLOW, 13.3, 13.4.2 | 3 | a task that calls itself is followed one level and its inner call is reported, as what it assigns has no driver; W-UNFOLLOWED |
| DF-73 | `dataflow/port_default` | VLX-DATAFLOW, 23.2.2.4 | 3 | an input port left out of the connections has its default |
| DF-74 | `dataflow/supply_net` | VLX-DATAFLOW, 6.7 | 3 | supply0 and supply1 nets are constants |
| DF-75 | `dataflow/struct_unpacked` | VLX-DATAFLOW, 7.2, 10.9.2 | 3 | the elements of an array member of an unpacked struct do not overlap, also through a port and a pattern |
| DF-76 | `dataflow/select_of_value` | VLX-DATAFLOW, 7.2.1, 11.4.12, 11.5.1 | 3 | a member of a function result and a select of a concatenation keep their dependencies |
| DF-77 | `dataflow/increment_prefix` | VLX-DATAFLOW, 11.4.2 | 3 | ++i inside an expression gives the value after it |
| DF-78 | `dataflow/tristate_gate` | VLX-DATAFLOW, 28.3 | 3 | bufif and notif gates drive their input while enabled and z otherwise |
| DF-79 | `dataflow/inside_common_width` | VLX-DATAFLOW, 11.4.13, 12.5, 12.5.4 | 3 | inside and case compare every item at the widest operand, signed only when all are |
| DF-80 | `dataflow/call_interface_function` | VLX-DATAFLOW, 13.4, 25.3 | 3 | a call of a function of an interface is followed and reads the signals of the interface |
| DF-81 | `dataflow/variable_initializer` | VLX-DATAFLOW, 6.8 | 3 | a variable declared with a value gets it once, at the start; one nothing else drives keeps it |
| DF-82 | `dataflow/pattern_default_nested` | VLX-DATAFLOW, 10.9.1, 10.9.2 | 3 | a default item fills every element of a two-dimensional array and each member of its structs, in a reset and from a signal |
| DF-83 | `dataflow/select_call_index` | VLX-DATAFLOW, 11.5.1, 13.4 | 3 | a select whose index is a call on a signal stays a run-time select, though the call has a value when the signal is unknown |
| DF-84 | `dataflow/translate_off` | VLX-DATAFLOW, VLX-TRANSLATE | 3 | an instance and an assignment between translate_off and translate_on comments are not part of the design |
| DF-85 | `dataflow/assign_in_expression` | VLX-DATAFLOW, 11.3.6 | 3 | an assignment in an expression runs before the statement, which reads the value it leaves |
| DF-86 | `dataflow/let_expression` | VLX-DATAFLOW, 11.12 | 3 | a let stands for its expression with the actuals in place of the formals, at the width of the context |
| DF-87 | `dataflow/hier_later_sibling` | VLX-DATAFLOW, 23.6, 23.8 | 3 | a hierarchical name reaches an instance declared after the reader, from beside it and from below |
| DF-88 | `dataflow/loop_variable_bound` | VLX-DATAFLOW, 12.7.1 | 3 | a loop bounded by a signal runs once for each value the bound can have, each iteration guarded by the condition |
| DF-89 | `dataflow/blocking_truncation` | VLX-DATAFLOW, 10.4, 11.6.1 | 3 | a value read back from a narrower variable keeps the truncation of its assignment, also through a branch |
| DF-90 | `dataflow/enum_methods` | VLX-DATAFLOW, 6.19.5 | 3 | enum methods: first, last and num are constants, next and prev select the value that follows or precedes |
| DF-91 | `dataflow/array_reductions` | VLX-DATAFLOW, 7.12.3 | 3 | array reduction methods combine the elements at the width of an element, also on a constant array |
| DF-92 | `dataflow/array_reductions_with` | VLX-DATAFLOW, 7.12.3, 7.12.4 | 3 | a with clause maps each element before the reduction, at the type of the with expression; item.index |
| DF-93 | `dataflow/loop_while_continues` | VLX-DATAFLOW, 12.7.4 | 3 | a while loop starts from the counter value a fully unrolled loop before it leaves |
| DF-94 | `dataflow/tagged_union_matches` | VLX-DATAFLOW, 7.3.2, 11.9, 12.6.1, 12.6.2, 12.6.3 | 3 | tagged values and case, if and ?: pattern matching as compares of the tag and member bits, with pattern variables as member bits |
| DF-95 | `dataflow/clock_bit_select` | VLX-DATAFLOW, 9.4.2 | 3 | two bits of one vector are two clocks; a clock and a reset in one vector are told apart; a whole vector clocks on its least significant bit |
| DF-96 | `dataflow/clock_struct_field` | VLX-DATAFLOW, 7.2, 9.4.2 | 3 | a clock and a reset that are fields of one struct |
| DF-97 | `dataflow/clock_expression` | VLX-DATAFLOW, 9.4.2 | 3 | a gated and a muxed clock are the expression in the event control, whatever the order of declaration |
| DF-98 | `dataflow/clock_inverted` | VLX-DATAFLOW, 9.4.2 | 3 | a rising edge of an inverted clock is a falling edge of the clock and the reverse; two edges of one clock are both edges |
| DF-99 | `dataflow/clock_async_set_reset` | VLX-DATAFLOW, 9.4.2 | 3 | the clock is the edge the block does not test, wherever it is listed, also for a register that keeps its value in reset or loads the reset value; no clock when two edges are left |
| DF-100 | `dataflow/memory_clock_bit` | VLX-DATAFLOW, 9.4.2 | 3 | write ports of a memory on two bits of one vector have two clocks |
| DF-101 | `dataflow/udp_combinational` | VLX-DATAFLOW, 29.3.4, 29.4 | 3 | the table of a combinational primitive as logic: a multiplexer, an exclusive or, and x for the inputs that no row gives |
| DF-102 | `dataflow/udp_flip_flop` | VLX-DATAFLOW, 29.5, 29.6, 29.7 | 3 | edge rows of a primitive make a register: with an asynchronous reset given as a level, with set over reset, with an enable and a falling clock, and with an initial value |
| DF-103 | `dataflow/udp_latch` | VLX-DATAFLOW, 29.5, 29.7 | 3 | level rows of a primitive that keep the value make a latch, also when some rows are written as edges |
| DF-104 | `dataflow/udp_not_followed` | VLX-DATAFLOW, 29.6 | 3 | a table that is neither logic, a latch nor a register with a known next value: the output is unknown and reads the inputs; W-UNFOLLOWED |
| DF-105 | `dataflow/clock_iff` | VLX-DATAFLOW, 9.4.2, 9.4.2.3 | 3 | the condition after iff enables the register, and an event control that starts the block of an always is its clock |
| DF-106 | `dataflow/event_not_followed` | VLX-DATAFLOW, 9.4.2.3, 9.4.3, 15.5.1 | 3 | iff in a list of events, a second event control or a wait in an always block, and an event trigger give an unknown condition or value; W-UNFOLLOWED |
| DF-107 | `dataflow/pull_weak` | VLX-DATAFLOW, 28.10, 6.6.5 | 3 | pullup, pulldown, tri0 and tri1 are constants on a net without another driver, per bit; with one, or on an inout port, the pull is unknown and is not a second driver; W-UNFOLLOWED |
| DF-108 | `dataflow/net_two_way` | VLX-DATAFLOW, 28.8, 10.11, 6.6.4 | 3 | tran gates and alias connect both ways and are followed one way, a trireg net keeps a charge that is not followed; W-UNFOLLOWED |
| DF-109 | `dataflow/force_release` | VLX-DATAFLOW, 10.6.1, 10.6.2 | 3 | procedural assign and force give an unknown value, also to a signal of another instance; W-UNFOLLOWED for them, deassign and release |
| DF-110 | `dataflow/udp_unnamed` | VLX-DATAFLOW, 29.8 | 3 | a primitive instance without a name drives its output like a named one |
| DF-111 | `dataflow/fsm_struct_member` | VLX-DATAFLOW, 6.19, 7.2 | 3 | state machines in members of structures: an enum member loaded with the whole structure, and a member of a nested structure assigned on its own |
| DF-112 | `dataflow/fsm_array_element` | VLX-DATAFLOW, 6.19, 7.4 | 3 | one state machine per element of an array of states; a counter and a tested bit of a vector are not state machines |
| DF-113 | `dataflow/sensitivity_incomplete` | VLX-DATAFLOW, 9.4.2.1, 9.4.2.2 | 3 | signals and bits a block reads that its sensitivity list lacks; complete lists, constants and what the block itself assigns are not reported; W-SENSITIVITY |
| DF-114 | `dataflow/case_item_covered` | VLX-DATAFLOW, 12.5, 12.5.1 | 3 | case items an earlier item covers, equal or through wildcards; overlapping patterns are not reported; W-CASE-COVERED |
| DF-115 | `dataflow/loop_between_bits` | VLX-DATAFLOW, 11.4.8, 11.4.10 | 3 | a chain through the bits of one vector is not a loop; a path from a bit back to itself is; W-COMB-LOOP |
| DF-116 | `dataflow/part_zero_extended` | VLX-DATAFLOW, 11.5.1, 11.6 | 3 | a short part select on the right side reads zeros above its bits when other bits are assigned later |
| DF-117 | `dataflow/latch_bits` | VLX-DATAFLOW, 9.2.2.3 | 3 | a latch warning names the bits; those next to each other are one warning; W-LATCH-INFERRED |
| DF-118 | `dataflow/crossing_data` | VLX-DATAFLOW, 9.4.2 | 3 | what one clock domain reads from another, bare, through a two-stage synchronizer and under an enable; gated and divided clocks stay in the domain of their source |
| DF-119 | `dataflow/crossing_reset` | VLX-DATAFLOW, 9.4.2.2 | 3 | an asynchronous reset made in one clock domain and used in another, bare and with a synchronous release |
| DF-120 | `dataflow/crossing_memory` | VLX-DATAFLOW, 7.4 | 3 | a memory written in one clock domain and read in another |
| DF-121 | `dataflow/scan_functional` | VLX-DATAFLOW, 9.4.2.2 | 3 | without test mode a scan test cannot control a gated and a divided clock and a reset made by a register, and there is no chain |
| DF-122 | `dataflow/scan_test_mode` | VLX-DATAFLOW, 9.4.2.2 | 3 | with test mode and scan enable held at 1 every clock and reset comes from an input and the chain is whole |
| DF-123 | `dataflow/blocking_race` | VLX-DATAFLOW, 10.4 | 3 | a blocking assignment that another block reads on the same clock edge; uses in the same block, on the other edge and of loop variables that both blocks assign are not reported; W-RACE |
| DF-124 | `dataflow/undriven_bits` | VLX-DATAFLOW, 11.5.1 | 3 | bits that are read although only other bits of the signal have a driver; bits that nobody reads and bits with an initial value are not reported; W-UNDRIVEN |
| DF-125 | `dataflow/value_shared_parts` | VLX-DATAFLOW, 12.7.1 | 3 | a value of more than 65536 terms is written with names for the parts it uses several times, a smaller one in full |
| DF-126 | `dataflow/write_indexed_narrows` | VLX-DATAFLOW, 11.6.1, 11.5.1 | 3 | a value wider than the bits it is assigned to at a run-time index loses its upper bits before the bits are put together |
| DF-127 | `dataflow/port_extends_sign` | VLX-DATAFLOW, 23.3.3, 11.6.1 | 3 | a port connection extends a narrower signed expression or output port with its sign, an unsigned one with zeros |
| DF-128 | `dataflow/sensitivity_selects` | VLX-DATAFLOW, 9.4.2.1 | 3 | a list with the whole vector or every element covers a run-time index into it; bits of a signal that something else drives count, although the block assigns other bits; W-SENSITIVITY |
| DF-129 | `dataflow/scan_resets` | VLX-DATAFLOW, 9.4.2.2 | 3 | resets that a scan test cannot control: made by a latch, a second one made by a register, and one that always holds behind an inverter; the inverse of 1 never does |
| DF-130 | `dataflow/scan_shifted` | VLX-DATAFLOW, 11.4.10 | 3 | scan chains and synchronizers that move their bits with a shift operator |
| DF-131 | `dataflow/crossing_enable` | VLX-DATAFLOW, 9.4.2 | 3 | an enable protects data only when registers of the receiving domain make it, not another domain or a top-level input |
| DF-132 | `dataflow/crossing_reset_chain` | VLX-DATAFLOW, 9.4.2.2 | 3 | a reset ends synchronously only when the whole chain has that reset, also through a port and an inverter, and a second reset crosses like the first |
| DF-133 | `dataflow/blocking_race_bits` | VLX-DATAFLOW, 10.4, 11.5.1 | 3 | blocks race for the bits that one assigns with = and another reads, not for the rest of the vector; W-RACE |
| DF-134 | `dataflow/constants_select` | VLX-DATAFLOW, 11.4.6, 11.5.1, 12.5.1 | 3 | fixed inputs settle wildcard patterns and run-time indexes, and only the fixed bits of a driver lose their source |
| DF-135 | `dataflow/undriven_through_port` | VLX-DATAFLOW, 23.3.3, 11.5.1 | 3 | bits without a driver that a module below reads, that wait as a clock and that address a memory; W-UNDRIVEN; bits that the module below does not read are not reported |
| DF-136 | `dataflow/case_item_widths` | VLX-DATAFLOW, 12.5, 12.5.1 | 3 | case labels are compared at the width of the widest, with their sign when all are signed; patterns of one item that overlap are not W-CASE-COVERED |
| DF-137 | `dataflow/casez_x_label` | VLX-DATAFLOW, 12.5.1 | 3 | an x in a label of a casez only matches an x, so the item is never taken; a casex ignores it |
| DF-138 | `dataflow/async_reset_else` | VLX-DATAFLOW, 9.4.2 | 3 | an asynchronous reset tested for its inactive level, with the reset value in the else branch, also below a set |
| DF-139 | `dataflow/fsm_flip_flop_module` | VLX-DATAFLOW, 23.3.3 | 3 | a state machine whose state is stored by nested flip-flop modules with an enable and a clear is found in the parent |
| DF-140 | `dataflow/register_nets` | VLX-DATAFLOW, 23.3.3 | 3 | the nets of registers in modules that only store an input, split over several nets, partly open, and of modules that do more |
| DF-141 | `dataflow/crossing_same_clock` | VLX-DATAFLOW, 9.4.2 | 3 | clocks given as the same make one domain, also with what they are gated or divided into and joined by a second group; others still cross |
| DF-142 | `dataflow/fsm_narrow_signed_constant` | VLX-DATAFLOW, 11.8.1, 11.8.2 | 3 | a signed constant with fewer bits than the state has zeros above it when the operator it is in is not signed, for a branch, a mask and a reset |
| DF-143 | `dataflow/loop_break_keeps_width` | VLX-DATAFLOW, 11.6.1, 12.8 | 3 | a value with fewer bits than the part of the variable it is assigned to keeps the zeros above it when a `break` rules out its other branch |
| DF-144 | `dataflow/crossing_same_gated_clock` | VLX-DATAFLOW, 9.4.2 | 3 | a gated clock given as the same as another one joins the clock it gates, also through a latch and a multiplexer |

### 8.6 Codegen

| ID | Fixture | LRM | Phase | Checks |
|---|---|---|---|---|
| CG-01 | `codegen/roundtrip_comments` | VLX-ROUNDTRIP, 5.4 | 3 | comments and spacing preserved |
| CG-02 | `codegen/roundtrip_directives` | VLX-ROUNDTRIP, 22.5.1, 22.6 | 3 | preprocessor directives preserved |
| CG-03 | `codegen/emit_nonansi_to_ansi` | VLX-EMIT, 23.2.2 | 3 | normalized emitter writes an ANSI header |
| CG-04 | `codegen/roundtrip_crlf_tabs` | VLX-ROUNDTRIP, 5.3 | 3 | CRLF and tabs preserved |
| CG-05 | `codegen/roundtrip_attributes` | VLX-ROUNDTRIP, 5.12 | 3 | attributes preserved |
| CG-06 | `codegen/roundtrip_skipped_regions` | VLX-ROUNDTRIP, VLX-VERIF-SKIP | 3 | skipped verification code reprinted verbatim; W-VERIF-SKIP |
| CG-07 | `codegen/roundtrip_error_file` | VLX-ROUNDTRIP, VLX-RECOVERY | 3 | file with a syntax error still round-trips; E-EXPECTED-TOKEN |
| CG-08 | `codegen/emit_expression_parens` | VLX-EMIT, 11.3 | 3 | minimal parentheses keep precedence |
| CG-09 | `codegen/emit_literals_preserved` | VLX-EMIT, 5.7.1 | 3 | literal size and base kept |
| CG-10 | `codegen/emit_generate_unrolled` | VLX-EMIT, 27.4 | 3 | elaborated emit flattens generates |
| CG-11 | `codegen/emit_specialized_modules` | VLX-EMIT, 23.10 | 3 | one module per specialization |
| CG-12 | `codegen/emit_escaped_identifiers` | VLX-EMIT, 5.6.1 | 3 | escaped names keep their trailing space |
| CG-13 | `codegen/emit_typedefs_preserved` | VLX-EMIT, 6.18 | 3 | typedefs kept in normalized output |
| CG-14 | `codegen/rtlil_operators` | VLX-RTLIL, 11.6.1, 11.8.2 | 3 | operator cells at context width and signedness |
| CG-15 | `codegen/rtlil_blocking` | VLX-RTLIL, 10.4.1, 12.4, 12.5 | 3 | blocking temporaries through if and case |
| CG-16 | `codegen/rtlil_register` | VLX-RTLIL, 9.4.2, 12.5.3 | 3 | async reset sync rules; unique case undefined default |
| CG-17 | `codegen/rtlil_memory` | VLX-RTLIL, 7.4.6, 11.5.1 | 3 | an array written and read at a variable index is a memory |
| CG-18 | `codegen/rtlil_hierarchy` | VLX-RTLIL, 23.3.2, 23.10 | 3 | specializations as modules, instances as cells |
| CG-19 | `codegen/rtlil_hierarchical_read` | VLX-RTLIL, 23.6 | 3 | downward reference through output ports |
| CG-20 | `codegen/rtlil_function` | VLX-RTLIL, 13.4, 13.4.1 | 3 | function calls inlined; return guards later statements |
| CG-21 | `codegen/rtlil_upward_reference` | VLX-RTLIL, 23.6, 23.8 | 3 | signals read or written up and across the hierarchy become ports named by their path, on each module below the common ancestor |
| CG-22 | `codegen/rtlil_select_after_index` | VLX-RTLIL, 7.4.5, 11.5.1 | 3 | member and bit selects after a run-time index, read and written |
| CG-23 | `codegen/rtlil_memory_write_mask` | VLX-RTLIL, 7.4.6, 10.4.2 | 3 | a memory with two ports, one writing part of a word |
| CG-24 | `codegen/rtlil_generate_instances` | VLX-RTLIL, 27.4, 23.6 | 3 | instances of a generate loop become cells with different names |
| CG-25 | `codegen/rtlil_reset_comparison` | VLX-RTLIL, 9.4.2, 11.4.5 | 3 | a reset compared with 0 stays a comparison of the reset alone, which Yosys recognizes |
| CG-26 | `codegen/rtlil_function_bound` | VLX-RTLIL, 13.4, 12.7.1 | 3 | a loop bounded by an argument unrolls for a call with a constant |
| CG-27 | `codegen/rtlil_loops` | VLX-RTLIL, 12.7.3, 12.7.4 | 3 | while and foreach loops become the cells of their iterations |
| CG-28 | `codegen/rtlil_error_loop` | VLX-RTLIL, 12.7.2 | 3 | a loop whose iterations are not known has no RTLIL form; E-RTLIL-UNSUPPORTED |
| CG-29 | `codegen/rtlil_cast` | VLX-RTLIL, 6.24.1, 11.6.1 | 3 | a cast in a wider expression is evaluated at its own width |
| CG-30 | `codegen/rtlil_write_past_end` | VLX-RTLIL, 11.5.1, 7.4.6 | 3 | run-time writes cut off at the end of the vector, element or memory word |
| CG-31 | `codegen/rtlil_call` | VLX-RTLIL, 13.3, 13.4, 13.5 | 3 | tasks and functions with outputs become part of the process; functions see what it assigned before |
| CG-32 | `codegen/rtlil_error_call` | VLX-RTLIL, 11.3.5, 13.5 | 3 | a call that assigns, where it may not be evaluated; E-RTLIL-UNSUPPORTED |
| CG-33 | `codegen/emit_port_default` | VLX-EMIT, 23.2.2.4, 6.7 | 3 | elaborated output keeps the default of a port and the value of a supply net |
| CG-34 | `codegen/rtlil_inside` | VLX-RTLIL, 11.4.13 | 3 | inside with a signal in the set is an equality; all items compare at the widest operand |
| CG-35 | `codegen/rtlil_initial_value` | VLX-RTLIL, 6.8 | 3 | initial values of variables become init rules, a constant where nothing else drives it, and memory contents |
| CG-36 | `codegen/emit_variable_initializer` | VLX-EMIT, 6.8 | 3 | elaborated output keeps variable initializers in the declarations |
| CG-37 | `codegen/rtlil_read_after_process` | VLX-RTLIL, 10.3, 9.2.2.4 | 3 | continuous assignments and port connections after a process read the variables, not the values inside the process |
| CG-38 | `codegen/rtlil_parallel_case_unchanged` | VLX-RTLIL, 12.5.3 | 3 | where unique case items overlap, bits that no matching item writes keep their value |
| CG-39 | `codegen/rtlil_blackbox_params` | VLX-RTLIL, 23.10, 5.9 | 3 | a black-box cell keeps the parameters written on it, strings as strings and unnamed ones by position; N-BLACKBOX |
| CG-40 | `codegen/rtlil_initial_condition` | VLX-RTLIL, 6.8, 11.6.1 | 3 | an initial block under a constant comparison of parameters is folded, so its value stays a constant |
| CG-41 | `codegen/rtlil_interface` | VLX-RTLIL, 25.3, 25.5 | 3 | an interface becomes wires and logic in the module that instantiates it, and one port per modport member in the modules it is passed to |
| CG-42 | `codegen/rtlil_interface_array` | VLX-RTLIL, 25.3 | 3 | each element of an interface array has its own wires, and an interface port without a modport carries every signal |
| CG-43 | `codegen/rtlil_streaming` | VLX-RTLIL, 11.4.14 | 3 | a streaming concatenation as a value: slices from the right for <<, left-aligned in a wider target |
| CG-44 | `codegen/rtlil_interface_function` | VLX-RTLIL, 25.3, 25.5, 13.4 | 3 | functions and tasks of an interface are inlined where they are called, and read its signals through the modport |
| CG-45 | `codegen/rtlil_let` | VLX-RTLIL, 11.12 | 3 | a typed let formal casts its actual, and the let's value takes the width of its context |
| CG-46 | `codegen/rtlil_loop_variable_bound` | VLX-RTLIL, 12.7.1 | 3 | a loop bounded by a signal unrolls until the widths of the operands decide the condition |
| CG-47 | `codegen/rtlil_recursive_function` | VLX-RTLIL, 13.4.2 | 3 | a recursive function is expanded until constant arguments decide where it ends |
| CG-48 | `codegen/rtlil_wide_variable_write` | VLX-RTLIL, 11.5.1 | 3 | a write at a run-time position in a very wide signal moves a mask and the value to that position |
| CG-49 | `codegen/rtlil_child_input_port` | VLX-RTLIL, 23.6 | 3 | reading an input port of an instance below reads the signal connected to it |
| CG-50 | `codegen/rtlil_readmem` | VLX-RTLIL, 21.4 | 3 | $readmemh and $readmemb set the starting contents from files next to the source, with addresses, comments and a descending range |
| CG-51 | `codegen/rtlil_child_input_expression` | VLX-RTLIL, 23.6, 23.3.2 | 3 | reading an input port of a child connected to an expression reads that expression at the width of the port |
| CG-52 | `codegen/rtlil_recursive_task` | VLX-RTLIL, 13.3, 13.4.2 | 3 | a recursive task is kept with its body and expanded until constant arguments end it, its output and inout arguments written back |
| CG-53 | `codegen/rtlil_tristate` | VLX-RTLIL, 6.6.1, 28.3 | 3 | continuous drivers that are z under a condition, nested `?:` and bufif gates become $tribuf cells sharing the net |
| CG-54 | `codegen/rtlil_tristate_inout` | VLX-RTLIL, 6.6.1, 23.2.2 | 3 | two instances drive and read an inout bus through their $tribuf cells |
| CG-55 | `codegen/rtlil_wired_net` | VLX-RTLIL, 6.6.3 | 3 | the drivers of wor and wand nets are combined with or and and, bit by bit where they drive parts |
| CG-56 | `codegen/rtlil_enum_methods` | VLX-RTLIL, 6.19.5 | 3 | enum next and prev become a chain of comparisons with the enum values; first, last and num are constants |
| CG-57 | `codegen/rtlil_array_reductions` | VLX-RTLIL, 7.12.3 | 3 | array reduction methods wrap at the element width, also inside a wider expression |
| CG-58 | `codegen/rtlil_bit_functions` | VLX-RTLIL, 20.8.1, 20.9 | 3 | $countones, $onehot, $onehot0, $clog2 and $isunknown of signals become cells |
| CG-59 | `codegen/rtlil_array_reductions_with` | VLX-RTLIL, 7.12.3, 7.12.4 | 3 | reductions with with clauses become cells over the mapped elements |
| CG-60 | `codegen/rtlil_deep_input_read` | VLX-RTLIL, 23.6 | 3 | an input port two or three levels down connected to an expression is read through ports on the way up |
| CG-61 | `codegen/rtlil_tagged_matches` | VLX-RTLIL, 7.3.2, 11.9, 12.6 | 3 | RTLIL of a 2-state tagged union with case, if and ?: pattern matching |
| CG-62 | `codegen/emit_local_types` | VLX-EMIT, 6.18, 27.6 | 3 | elaborated output declares types and localparams in source order and keeps the types of generate blocks, and writes out anonymous structs |
| CG-63 | `codegen/emit_unary_operands` | VLX-EMIT, 11.4, 27.4 | 3 | elaborated output parenthesizes a unary operand of a unary operator; a select of a genvar selects from a concatenation |
| CG-64 | `codegen/emit_generate_scopes` | VLX-EMIT, 27.4, 27.6, 23.9 | 3 | types, functions, constants and labels of generate blocks get hierarchical names; names a block or loop declares itself stay |
| CG-65 | `codegen/emit_generate_instances` | VLX-EMIT, 23.3.2.3, 23.3.2.4, 23.3.3.5, 23.6, 27.4 | 3 | the specialization of each loop iteration, implicit connections, and paths into instances and instance arrays |
| CG-66 | `codegen/emit_enum_types` | VLX-EMIT, 6.19, 6.19.3, 7.4.1 | 3 | enum parameter values are cast, constants of an unnamed enum are declared, packed arrays keep their element type |
| CG-67 | `codegen/emit_interface_order` | VLX-EMIT, 25.5, 13.4, 11.12 | 3 | modports and functions follow the signals they use; lets are kept |
| CG-68 | `codegen/emit_cast_parens` | VLX-EMIT, 6.24.1, 11.9, 12.6.2 | 3 | parentheses around the size of a cast, in tagged values and in pattern conditions |
| CG-69 | `codegen/emit_error_enum_type_param` | VLX-EMIT, 6.19.3, 6.19.5, 6.20.3, 6.22.2 | 3 | elaborated output reports a module's own enum or unpacked structure passed as a type parameter: an output driving the enum, an enum method and a structure port |
| CG-70 | `codegen/emit_tagged_union` | VLX-EMIT, 7.3.2, 11.9, 6.20.3 | 3 | elaborated output writes out a tagged union that has no name in reach, with its void member |
| CG-71 | `codegen/rtlil_udp` | VLX-RTLIL, 29.4, 29.5, 29.6 | 3 | rtlil of primitives: logic as cells, a register with an asynchronous reset and a latch as processes, one instance per bit of an array |
| CG-72 | `codegen/emit_udp` | VLX-EMIT, 29.3, 29.7, 29.8 | 3 | elaborated output has the primitives that the design uses, with their delays and initial values, and not the others |
| CG-73 | `codegen/emit_pulled_net` | VLX-EMIT, 6.6.5, 10.3.4, 10.11, 15.5.1 | 3 | elaborated output keeps the pull of tri0 and tri1 nets as an assignment that gives way to other drivers, and alias and event as written |
| CG-74 | `codegen/emit_error_copy_type` | VLX-EMIT, 6.19.3, 6.22.2, 7.2, 25.3 | 3 | elaborated output reports an enum variable that copies an interface signal typed by a parameter, and copies between signals of an unpacked structure without a type name; packed ones are fine |
| CG-75 | `codegen/rtlil_error_not_followed` | VLX-RTLIL, 9.4.2.3, 9.4.3, 10.6.2, 10.11, 28.8, 28.10, 29.6 | 3 | rtlil reports what the design does not follow: iff in a list of events, force, a wait in an always block, a pull on a driven net, tran, alias and a toggling primitive |
| CG-76 | `codegen/rtlil_clock_iff` | VLX-RTLIL, 9.4.2.3 | 3 | rtlil of a clock with iff loads the register only when the condition holds; an event control inside the block is a clock |
| CG-77 | `codegen/emit_udp_unnamed` | VLX-EMIT, 29.3, 29.8 | 3 | elaborated output keeps a primitive instance without a name, its strengths and its delays |
| CG-78 | `codegen/rtlil_port_widths` | VLX-RTLIL, 23.3.3, 11.6.1 | 3 | rtlil extends an output port that is narrower than its net with its sign or zeros, and computes a connected expression at the width of the port |
