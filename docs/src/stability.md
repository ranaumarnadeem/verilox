# Stability

verilox follows semantic versioning on four surfaces:

1. the Rust API reachable from the `verilox` crate, including the stage
   crates it re-exports;
2. the Python names declared in the package's type stub
   (`verilox/__init__.pyi`);
3. the two JSON documents, under their `format` and `schema` keys
   ([JSON output](json.md));
4. the diagnostic codes ([Diagnostics](diagnostics.md)).

Everything else is outside the promise: items hidden from the API
documentation, the wording of diagnostic messages, the text and DOT
renderings (`to_text`, `to_dot`, `fsm_text`, `fsm_dot`), the command line's
output, and performance. Constructs that the elaborated IR models as
`ExprKind::Opaque`, or the dataflow as `Node::Unknown`, may get dedicated
variants in any release.

All crates and the Python package share one version number.

## What a release may change

Before 1.0, the second number is the major one: `0.5.z` releases are
compatible with each other, and `0.6.0` may break them.

| Release | May contain | Does not contain |
|---|---|---|
| 0.5.z | New items. New variants of non-exhaustive enums and new fields of non-exhaustive structs. New diagnostic codes. New JSON fields and new kind strings. Constructs that leave `Opaque` or `Unknown`. Deprecations. A higher minimum Rust version. Bug fixes that change output. Errors on input the LRM forbids. | Removals, renames, signature or type changes, a higher severity for an existing diagnostic code, new errors on input the LRM allows |
| 0.6.0 | Any of the above. Removal of items deprecated in 0.5.z. JSON schema 2. Major upgrades of public dependencies. | Reuse of a retired diagnostic code |

The public dependencies are rowan, whose types make up the syntax tree, and
num-bigint, which `LogicVec` converts to and from. A major upgrade of
either comes in a new `0.y` release.

Enums that grow with the language coverage, and structs that verilox fills
in, are `#[non_exhaustive]`: match them with a `_` arm, read their fields,
and build option structs from `Default`.

## Deprecation

A deprecated Rust item carries `#[deprecated(since, note)]`, and the note
names its replacement. A deprecated Python name emits `DeprecationWarning`
when used and is marked `@deprecated` in the stub, so type checkers report
it. Deprecated items are removed no earlier than the next `0.y` release.
Each release's changelog lists deprecations, removals, breaking changes and
behavior changes.

## Minimum Rust version

The crates declare the oldest Rust release they build with in
`rust-version`. It is raised only to a release at least six months old, in
a `0.5.z` release with a changelog entry.

## Python

The stub is the API: names it does not declare, and names that start with
an underscore, are private. Value classes may gain attributes, and kind
strings such as `Driver.kind` may gain values. A `Design`, and the
`Instance` and `Dataflow` objects made from it, must be used on the thread
that compiled it.

PyPI does not treat `0.y` as a major version, so pin compatible releases:

```sh
pip install "verilox~=0.5.0"
```

## JSON

Each document names its `format` (`verilox-elab` or `verilox-dataflow`)
and its `schema` version. Within a schema version:

- fields are only added, never removed or renamed, and a removed field
  name is never reused with another meaning;
- consumers must ignore fields they do not know;
- consumers must accept new strings in `kind`, `origin`, `direction`,
  `port` and `edge`;
- text fields that hold a type or an expression, such as `type`, `value`,
  `next` and `when`, keep their meaning but may change formatting.

A breaking change increments `schema`.

## Diagnostic codes

A diagnostic code is never reused for something else. A code verilox stops
emitting stays registered and is described as no longer emitted, and a
renamed code keeps its old name as an alias. New codes may appear in any
release. Raising the severity of an existing code waits for the next `0.y`
release.
