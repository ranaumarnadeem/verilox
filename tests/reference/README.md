# Elaboration references

`elab/<name>.json` is slang's elaboration of `tests/fixtures/elab/<name>.*`,
written by `scripts/slang_reference.py`. `verilox elab --dump-json` must
produce the same structure, checked with `scripts/diff_elab_reference.py`.
Error fixtures have no reference.

Do not edit these files by hand. Regenerate after changing an elab fixture:

```sh
python3 scripts/slang_reference.py          # rewrite
python3 scripts/slang_reference.py --check  # CI: fail if stale
```

The references use the `verilox-elab` schema described in the guide
(`docs/src/json.md`), with a `fixture` key naming their fixture. Dynamic
arrays, queues and associative arrays are not supported; the generator
stops with an error on them.

Comparison rules (`diff_elab_reference.py`):

- instance sets, tops, definitions, kinds, ports and scopes must match exactly
- parameter values match after normalizing sized literals (`8'h10` equals `16`)
- signals match by name on `width`, `signed`, `kind` and `unpacked` (a signal
  with `unpacked` on one side only is a mismatch); the `type` string is
  informational, since tools print types differently
