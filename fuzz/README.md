# Fuzzing

cargo-fuzz targets for the frontend. Each target takes arbitrary bytes,
converts them to UTF-8 lossily and checks that nothing panics, that the
output rebuilds the input exactly, and that two runs give the same output.

- `lex`: the lexer alone.
- `preprocess`: the preprocessor.
- `parse`: the preprocessor, then the parser in default and strict mode.
- `elab`: parsing, elaboration from every uninstantiated module, the
  dataflow analysis and both emitters; checks only that nothing panics and
  that two runs agree.

This crate has its own `[workspace]`, so the main workspace does not build it.

## Setup

With cargo-fuzz, libFuzzer needs a nightly toolchain:

```sh
rustup toolchain install nightly
cargo install cargo-fuzz
```

On stable, build the targets directly with the coverage passes libFuzzer
uses, then run the binaries:

```sh
cd fuzz
RUSTFLAGS="-Cpasses=sancov-module -Cllvm-args=-sanitizer-coverage-level=4 \
  -Cllvm-args=-sanitizer-coverage-inline-8bit-counters \
  -Cllvm-args=-sanitizer-coverage-pc-table \
  -Cllvm-args=-sanitizer-coverage-trace-compares --cfg fuzzing \
  -Cdebug-assertions -Coverflow-checks" \
  cargo build --release --target x86_64-unknown-linux-gnu
target/x86_64-unknown-linux-gnu/release/elab corpus/elab -max_len=4096 -timeout=10
```

## Seeding the corpus

Copy the test fixtures into each target's corpus once. File names are made
unique by flattening the fixture path.

```sh
for target in lex preprocess parse; do
  mkdir -p fuzz/corpus/$target
  find tests/fixtures -type f \( -name '*.sv' -o -name '*.svh' -o -name '*.v' -o -name '*.vh' \) |
    while read -r f; do
      cp "$f" "fuzz/corpus/$target/$(printf '%s' "${f#tests/fixtures/}" | tr / _)"
    done
done
```

## Running

From the repository root:

```sh
cargo +nightly fuzz run parse
cargo +nightly fuzz run preprocess -- -max_len=16384 -timeout=10
cargo +nightly fuzz run lex -- -max_total_time=600
```

Arguments after `--` go to libFuzzer. `-timeout` turns a slow input into a
failure, which is how hangs show up.

Built without a sanitizer runtime, as on stable above, a job can hang after
it reports a timeout, and with `-fork` the parent then waits for it forever.
Jobs run for at most 300 seconds, so a long fork-mode run should kill any job
older than about ten minutes. Such a job does not save its input.

A failing input is saved under `fuzz/artifacts/<target>/`. To reproduce and
minimize it:

```sh
cargo +nightly fuzz run parse fuzz/artifacts/parse/crash-<hash>
cargo +nightly fuzz tmin parse fuzz/artifacts/parse/crash-<hash>
```

To shrink a grown corpus: `cargo +nightly fuzz cmin parse`.

`fuzz/corpus/`, `fuzz/artifacts/` and `fuzz/target/` are ignored by git.
