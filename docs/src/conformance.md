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
| chapter-6 | 71 | 62 | 7 | 2 |
| chapter-7 | 73 | 69 | 2 | 2 |
| chapter-8 | 9 | 7 | 2 | 0 |
| chapter-9 | 19 | 19 | 0 | 0 |
| chapter-10 | 10 | 9 | 1 | 0 |
| chapter-11 | 85 | 81 | 1 | 3 |
| chapter-12 | 25 | 20 | 0 | 5 |
| chapter-13 | 11 | 10 | 1 | 0 |
| chapter-15 | 2 | 2 | 0 | 0 |
| chapter-16 | 16 | 16 | 0 | 0 |
| chapter-18 | 46 | 38 | 8 | 0 |
| chapter-20 | 32 | 32 | 0 | 0 |
| chapter-21 | 13 | 13 | 0 | 0 |
| chapter-22 | 74 | 73 | 1 | 0 |
| chapter-23 | 3 | 3 | 0 | 0 |
| chapter-25 | 1 | 1 | 0 | 0 |
| chapter-26 | 2 | 2 | 0 | 0 |
| generic | 167 | 164 | 3 | 0 |
| sanity | 1 | 1 | 0 | 0 |
| **Total** | **708** | **669** | **27** | **12** |

Valid code rejected:

- Tagged unions and pattern matching (`tagged`, `matches`, LRM 7.3.2 and
  12.6): 10 tests.
- Comparison of types with `type()` (LRM 6.23): 1 test.
- User-defined nettypes (LRM 6.6.7): 1 test.

Invalid code accepted: rules that verilox does not check, such as
assignments to enum variables without a cast, a variable driven both by a
continuous and a procedural assignment, and the rules of constraints inside
skipped classes.

## Other tests

Of the 216 tests marked unsynthesizable, 190 get the correct verdict, 20
are accepted although invalid, and 6 valid ones are rejected: streaming of
a dynamic array slice with `with`, coverage macros, `$printtimescale` of a
module, an instance of a program, a nettype resolution function and an
event control on a sequence. The 104 tests of the UVM library need the
library, which the suite does not include.

No test panics or runs longer than 20 seconds.
