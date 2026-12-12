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

## Schema (version 1)

```json
{
  "schema": 1,
  "fixture": "elab/param_override",
  "tops": ["top"],
  "instances": [
    {
      "path": "top.u_named",            // hierarchical path
      "definition": "leaf",             // module or interface name
      "kind": "module",                 // module | interface | blackbox
      "params": { "W": "8", "D": "16" },// resolved values; type params as "type <T>"
      "ports": [ { "name": "y", "direction": "Out" } ],  // In | Out | InOut | Ref | Interface
      "scopes": [ "g[0]", "g[0].even" ],// instantiated generate scopes, relative
      "signals": [                      // nets and variables, relative names
        { "name": "y", "kind": "var", "type": "logic[15:0]", "width": 16, "signed": false }
      ]
    }
  ]
}
```

Black-box instances carry only `path`, `definition` and `kind`.

Comparison rules (`diff_elab_reference.py`):

- instance sets, tops, definitions, kinds, ports and scopes must match exactly
- parameter values match after normalizing sized literals (`8'h10` equals `16`)
- signals match by name on `width`, `signed` and `kind`; the `type` string is
  informational, since tools print types differently
