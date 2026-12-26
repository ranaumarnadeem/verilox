# Contributing to verilox

Thank you for helping. This file covers the development setup, the checks a
pull request must pass, and the rules for code, comments, diagnostics and
commits. Testing is described in [TESTING.md](TESTING.md), the fixture format
in [tests/fixtures/README.md](tests/fixtures/README.md). Everyone taking part
follows the [code of conduct](CODE_OF_CONDUCT.md). Commits need no
`Signed-off-by` line.

## Finding something to work on

Ask questions and float early ideas in
[Discussions](https://github.com/ranaumarnadeem/verilox/discussions). Bugs and
agreed work go in issues.

Issues labeled
[`help wanted`](https://github.com/ranaumarnadeem/verilox/labels/help%20wanted)
are open to anyone; those also labeled `good first issue` need no knowledge
of the parser or elaborator. Most of them build on the public API (the
`verilox` crate, the Python package or the JSON output) rather than change
the core.

- Comment on the issue before you start, so two people do not do the same
  work, and say how you plan to do it. For anything larger than a small fix,
  wait for a reply: the design is easier to change in the issue than in a
  finished pull request.
- If verilox gets a design wrong, an issue with the smallest input that
  shows it is a welcome contribution on its own. Include the command or
  script, what you expected and what you got.
- Changes to the parser, elaborator and dataflow analysis need a
  maintainer's agreement in an issue first.

## Building on the public API

Tools that use verilox, such as viewers, linters, exporters and reports,
build on the public API described in [Stability](docs/src/stability.md) and
must not reach into items hidden from the documentation.

- If the API lacks something your tool needs, open an issue that names
  the missing information and why you need it, instead of working around it.
  Such requests shape the API.
- A new crate in this repository depends only on crates earlier in the
  dependency order (see Code rules) and nothing in the core depends on it.
- New public API starts as an experimental surface, documented as outside
  the stability promise, until it has been used for a release or two.
- A tool with its own release cycle, or in another language such as a web
  viewer, may live in its own repository and depend on a released version
  of verilox. Link it from the issue so it can be listed in the docs.

## Pull requests

- Work on a branch of your fork and open the pull request against `main`.
- One topic per pull request. Small pull requests are reviewed faster.
- Describe what changed and why, link the issue, and explain every changed
  snapshot.
- CI must pass. A reviewer may ask for changes; push them as new commits.

## Development setup

Build and test on Linux or macOS; on Windows use WSL (Ubuntu), because the
scripts are written for a POSIX shell.

```sh
sudo apt-get install -y build-essential git python3 python3-venv
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh   # stable toolchain
rustup component add rustfmt clippy
cargo install cargo-insta

python3 -m venv .venv
. .venv/bin/activate
pip install pyslang==12.2.0
```

- Rust: the latest stable toolchain. verilox tracks stable and does not
  promise to build with older versions.
- Python: a virtual environment with `pyslang==12.2.0`, used by the fixture
  checks. CI pins the same version.
- Line endings are LF everywhere (`.gitattributes`). Fixtures are compared
  byte for byte, so do not let an editor convert them.

Optional tools:

| Tool | Used by |
|---|---|
| Yosys | `bench/make_netlist.sh` (gate-level netlist for the corpus tests) |
| Icarus Verilog (`iverilog`) | `bench/compare_pyverilog.sh` (Pyverilog's preprocessor; also needs `pip install pyverilog`) |
| hyperfine | `bench/compare_pyverilog.sh` (timing) |
| Valgrind | `scripts/instruction_counts.sh` (instruction counts) |

Corpus tests need the third-party designs: `scripts/fetch_corpus.sh`, then
`cargo test --workspace -- --ignored`. `scripts/corpus_stats.sh` prints time
and peak memory per design (the nightly job publishes it).
`scripts/instruction_counts.sh` fails when a design needs over 10% more
instructions than `bench/instructions.tsv` says; if a change is worth that,
run it with `--update`.

## Checks before a pull request

All of these must pass:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
python3 scripts/check_fixtures_with_slang.py
python3 scripts/slang_reference.py --check
python3 scripts/check_emitted_with_slang.py      # needs a release build
python3 scripts/check_spdx.py
```

CI runs the same checks, with the tests on Linux, macOS and Windows, and also
audits dependency licenses with `cargo deny check licenses` (allowed licenses
in `deny.toml`). Every Rust, Python and shell source starts with
`SPDX-License-Identifier: Apache-2.0`; `python3 scripts/check_spdx.py --fix`
adds missing lines.

Changes to the Python bindings also need these checks, which CI runs on
Linux, macOS and Windows. A change to the Python API updates the stub
`bindings/python/python/verilox/__init__.pyi` in the same commit; stubtest
fails otherwise.

```sh
pip install maturin==1.16.0 mypy==2.4.1
cargo fmt --manifest-path bindings/python/Cargo.toml --check
cargo clippy --manifest-path bindings/python/Cargo.toml --all-targets -- -D warnings
maturin build --manifest-path bindings/python/Cargo.toml --out dist
pip install --force-reinstall dist/*.whl
python -m unittest discover -s bindings/python/tests
python -m mypy.stubtest verilox
```

## Fixtures

Every bug fix and feature adds or updates a fixture in `tests/fixtures/`.
The format, naming and diagnostic code registry are in
[tests/fixtures/README.md](tests/fixtures/README.md).

1. Add a row for the fixture to the test-case catalogue in `TESTING.md`.
2. Write the fixture: one feature per file, as small as possible. Its `@lrm`
   header must match the LRM column of its catalogue row.
3. Run `python3 scripts/check_fixtures_with_slang.py`. Valid fixtures must
   compile in slang and error fixtures must fail there. After changing an
   `elab` fixture, also run `python3 scripts/slang_reference.py` to rewrite
   its reference.
4. Generate snapshots with `INSTA_UPDATE=always cargo test -p verilox-testkit`
   and review them with `cargo insta review`. Read every snapshot before
   accepting it; a snapshot only proves that output did not change, so the
   first version must be checked by hand. Explain each changed snapshot in
   the pull request.

## Code rules

- Crate dependencies only point downward, in this order: `span`, `diag`,
  `syntax`, `hir`, `const`, `elab`, `analysis`, `codegen`, `verilox`, `cli`.
  A crate may depend only on crates earlier in the list. `verilox-testkit`
  may depend on any of them.
- No `unwrap()`, `expect()` or `panic!` on paths reachable from user input.
  Report a diagnostic and recover. Tests may use them.
- Store IR in arenas (`la-arena`) addressed by typed IDs. No
  `Rc<RefCell<_>>` object graphs.
- Public API types carry no lifetimes. Return owned data or IDs.
- Every IR node carries a `Span`.
- Discuss a new dependency in an issue before adding it. Its license must be
  allowed by `deny.toml`.
- No `unsafe` without a `// SAFETY:` comment and maintainer approval.
- `rustfmt` defaults. New public items need doc comments.

## Comments

- As few comments as possible. A name that needs a comment should be renamed.
- Comment only a non-obvious why, or a language rule with its LRM clause:
  `// LRM 11.6.1: ...`.
- Comments describe the code as it is and must stay true. No history, status
  or future work (`for now`, `added`, `later`, `TODO`).
- No commented-out code.
- Every `#[allow]` gets a one-line reason, written so it stays true.
- No emojis or em dashes in comments and docs.

## Diagnostics

- Every diagnostic has a stable code: `E-` for errors, `W-` for warnings,
  `N-` for notes. Codes are defined in `verilox-diag` and listed in the
  registry in `tests/fixtures/README.md`.
- Messages are lowercase, have no trailing period, and name the construct:
  `undeclared identifier 'foo'`.
- Verification constructs (classes, assertions, covergroups) are skipped with
  `W-VERIF-SKIP`, never an error (`E-VERIF-SKIP` only in strict mode).

## Commits

- Conventional prefix, optionally scoped: `feat:`, `fix:`, `test:`, `docs:`,
  `ci:`, `refactor:`, `perf:`, `chore:`, for example `fix(syntax): ...`.
- 3 to 5 lines: a subject line and a short body.

## Releasing

The nine library crates and the Python package share one version. To
release X.Y.Z:

1. Set the version in `[workspace.package]`, in the `verilox-*` entries of
   `[workspace.dependencies]` and in `bindings/python/Cargo.toml`, then build
   once in the root, `bindings/python` and `fuzz` so the lockfiles follow.
2. Move the changelog's Unreleased entries under `## X.Y.Z - YYYY-MM-DD`.
3. Commit, push to `main` and wait for CI.
4. `git tag -a vX.Y.Z -m "verilox X.Y.Z"` and `git push origin vX.Y.Z`.

The Release workflow checks that the tag is on `main` and matches the
workspace version, the Python package version and the changelog, then
publishes the crates in dependency order. It also builds abi3 wheels (Linux
x86_64 and aarch64, macOS x86_64 and arm64, Windows x64) and an sdist, installs
them on each runner OS, and publishes them to PyPI once the crates are out.
Running the workflow by hand builds and tests the wheels without publishing.

Both registries use trusted publishing, so no API token is stored anywhere:
each crate on crates.io and the `verilox` project on PyPI list this
repository, the `release.yml` workflow and the `release` environment as their
trusted publisher. A new crate needs one manual publish before it can be
added; on PyPI a pending publisher creates the project on the first release.

## License

verilox is licensed under the [Apache License, Version 2.0](LICENSE). As
stated in the [README](README.md#license), unless you explicitly state
otherwise, any contribution you intentionally submit for inclusion in verilox
is licensed under Apache-2.0, on the same terms, without any additional terms
or conditions.

Code adapted from another project must be under a license compatible with
Apache-2.0 and keep its original notice in the file header.

Every publishable crate directory holds a copy of `LICENSE` and `NOTICE`,
because crates.io packages only contain files from the crate directory. The
copies must stay identical to the root files; CI compares them.
