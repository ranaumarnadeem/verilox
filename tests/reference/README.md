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
        { "name": "y", "kind": "var", "type": "logic[15:0]", "width": 16, "signed": false },
        { "name": "mem", "kind": "var", "type": "logic[7:0]$[0:3]", "width": 8, "signed": false,
          "unpacked": [4] }             // only on unpacked arrays
      ]
    }
  ]
}
```

Black-box instances carry only `path`, `definition` and `kind`.

`params` lists the instance's parameters, localparams and type parameters.
Genvars are not parameters and never appear there, and neither do
parameters declared inside generate blocks, which belong to the block.

For a fixed-size unpacked array, `width` and `signed` describe the packed
element and `unpacked` lists the unpacked dimension sizes, outermost first:
`logic [7:0] mem [4]` has `width` 8 and `unpacked` [4], and
`logic signed [3:0] m [2][3]` has `width` 4, `signed` true and `unpacked`
[2, 3]. Signals without unpacked dimensions omit `unpacked`. Dynamic arrays,
queues and associative arrays are not supported; the generator stops with an
error on them. `unpacked` was added without changing the schema version:
version 1 readers that ignore unknown fields keep working.

Comparison rules (`diff_elab_reference.py`):

- instance sets, tops, definitions, kinds, ports and scopes must match exactly
- parameter values match after normalizing sized literals (`8'h10` equals `16`)
- signals match by name on `width`, `signed`, `kind` and `unpacked` (a signal
  with `unpacked` on one side only is a mismatch); the `type` string is
  informational, since tools print types differently

## Dataflow JSON (schema version 1)

`verilox dataflow --json` writes:

```json
{
  "schema": 1,
  "signals": [
    { "name": "top.q", "kind": "var", "width": 4, "port": "Out" }  // port only on ports
  ],
  "drivers": [
    {
      "signal": "top.q", "lsb": 0, "width": 4,      // driven bit range, flat
      "kind": "register",                           // comb | register | latch | memory | initial
      "origin": "always_ff",                        // assign, always*, initial, final,
                                                    // port <inst>.<port>, cell <inst>.<port>,
                                                    // memory write, input
      "location": "top.sv:6:3",
      "value": "(!top.rst_n ? 4'b0 : (top.en ? top.d : hold))",
      "reads": ["top.d", "top.en", "top.rst_n"]
    }
  ],
  "registers": [
    { "signal": "top.q", "clock": "top.clk", "edge": "posedge",
      "async_reset": { "when": "!top.rst_n", "value": "4'b0" },  // or sync_reset; both optional
      "enables": ["top.en"], "next": "top.d" }
  ],
  "latches": [ { "signal": "top.q", "value": "(top.en ? top.d : hold)", "intended": true } ],
  "memories": [
    { "signal": "top.mem",
      "writes": [ { "clock": "top.clk", "enables": ["top.we"], "address": "top.waddr", "data": "top.wdata" } ],
      "reads": [ { "address": "top.raddr", "dest": "top.rdata", "synchronous": false } ] }
  ],
  "state_machines": [
    { "signal": "top.state", "states": ["IDLE", "RUN"], "reset": "IDLE",  // reset may be null
      "transitions": [ { "from": "IDLE", "to": "RUN", "when": ["top.start"] } ] }
  ]
}
```

States are named by their enum constants when the state register has an
enum type, otherwise by value. `when` lists conditions that must all hold
besides the current state; staying in a state is not a transition.

Values are written with signal names in full and `hold` where a driver
keeps the previous value. A range that is not the whole signal is shown
with declared indices (`top.y[7:4]`). New fields may be added without a
version change; a changed or removed field bumps `schema`.
