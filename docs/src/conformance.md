# Conformance

verilox is measured against [sv-tests](https://github.com/chipsalliance/sv-tests),
a suite of small SystemVerilog files tagged by LRM clause, at commit
`f0c58e9` (2026-12-18). Each test is preprocessed and parsed, and also
elaborated when its `:type:` names elaboration or simulation. A test passes
when verilox reports no error, and a test marked `:should_fail_because:`
passes when verilox reports one. Verification constructs give
`W-VERIF-SKIP`, which is not an error.

```sh
SV_TESTS=path/to/sv-tests cargo test --release -p verilox-testkit \
  --test sv_tests -- --ignored --nocapture
```

## Tests not marked unsynthesizable

| Directory | Tests | Correct | Invalid code accepted | Valid code rejected |
|-----------|------:|--------:|----------------------:|--------------------:|
| chapter-5 | 48 | 47 | 1 | 0 |
| chapter-6 | 71 | 70 | 1 | 0 |
| chapter-7 | 73 | 71 | 2 | 0 |
| chapter-8 | 9 | 7 | 2 | 0 |
| chapter-9 | 19 | 19 | 0 | 0 |
| chapter-10 | 10 | 10 | 0 | 0 |
| chapter-11 | 85 | 83 | 2 | 0 |
| chapter-12 | 25 | 25 | 0 | 0 |
| chapter-13 | 11 | 11 | 0 | 0 |
| chapter-15 | 2 | 2 | 0 | 0 |
| chapter-16 | 16 | 16 | 0 | 0 |
| chapter-18 | 46 | 38 | 8 | 0 |
| chapter-20 | 32 | 32 | 0 | 0 |
| chapter-21 | 13 | 13 | 0 | 0 |
| chapter-22 | 74 | 74 | 0 | 0 |
| chapter-23 | 3 | 3 | 0 | 0 |
| chapter-25 | 1 | 1 | 0 | 0 |
| chapter-26 | 2 | 2 | 0 | 0 |
| generic | 167 | 164 | 3 | 0 |
| sanity | 1 | 1 | 0 | 0 |
| **Total** | **708** | **689** | **19** | **0** |

Invalid code accepted: rules that verilox does not check, such as the rules
of constraints inside skipped classes, typedef misuse, a default value in a
packed structure and a zero-width variable slice. One test reads the wrong
member of a tagged union, which is an error only when the design runs.

## Other tests

Of the 216 tests marked unsynthesizable, 192 get the correct verdict, 19
are accepted although invalid, and 5 valid ones are rejected: streaming of
a dynamic array slice with `with`, coverage macros, `$printtimescale` of a
module, an instance of a program and an event control on a sequence. The
104 tests of the UVM library need the library, which the suite does not
include.

No test panics or runs longer than 20 seconds.
