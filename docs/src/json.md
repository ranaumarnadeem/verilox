# JSON output

`elab::to_json` (`Design.to_json()` in Python) and `analysis::to_json`
(`Dataflow.to_json()`) write JSON documents. Each names its `format` and
its `schema` version; [Stability](stability.md#json) lists what may change
within a schema version.

## Elaborated design (`verilox-elab`, schema 1)

```json
{
  "format": "verilox-elab",
  "schema": 1,
  "tops": ["top"],
  "instances": [
    {
      "path": "top.u_named",            // hierarchical path
      "definition": "leaf",             // module or interface name
      "kind": "module",                 // module | interface | blackbox
      "params": { "W": "8", "D": "16" },// resolved values; type params as "type <T>"
      "ports": [ { "name": "y", "direction": "output" } ],  // input | output | inout | ref | interface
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

A design elaborated without expanding its instances (`Options::expand`
off) has `"expanded": false` at the top level. Its modules are the
instances whose `path` has no parent, and the instances inside them name
the one that holds their contents in `module`, as a `path`.

`params` lists the instance's parameters, localparams and type parameters.
Genvars are not parameters and never appear there, and neither do
parameters declared inside generate blocks, which belong to the block.

For a fixed-size unpacked array, `width` and `signed` describe the packed
element and `unpacked` lists the unpacked dimension sizes, outermost first:
`logic [7:0] mem [4]` has `width` 8 and `unpacked` [4], and
`logic signed [3:0] m [2][3]` has `width` 4, `signed` true and `unpacked`
[2, 3]. Signals without unpacked dimensions omit `unpacked`.

## Dataflow (`verilox-dataflow`, schema 1)

```json
{
  "format": "verilox-dataflow",
  "schema": 1,
  "signals": [
    { "name": "top.q", "kind": "var", "width": 4, "port": "output" }  // port only on ports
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
      "nets": ["top.state"],  // nets of the parent, only for a module that just stores its input
      "async_reset": { "when": "!top.rst_n", "value": "4'b0" },  // or sync_reset; both optional
      "other_resets": [ { "when": "top.set", "value": "4'b1" } ],  // further asynchronous ones, if any
      "enables": ["top.en"], "next": "top.d" }
  ],
  "latches": [ { "signal": "top.q", "value": "(top.en ? top.d : hold)", "intended": true } ],
  "memories": [
    { "signal": "top.mem",
      "writes": [ { "clock": "top.clk", "edge": "posedge", "enables": ["top.we"], "address": "top.waddr",
                    "lsb": 0, "width": 8, "data": "top.wdata" } ],  // bits of the word written
      "reads": [ { "address": "top.raddr", "target": "top.rdata", "synchronous": false } ] }
  ],
  "state_machines": [
    { "signal": "top.state", "states": ["IDLE", "RUN"], "reset": "IDLE",  // reset may be null
      "transitions": [ { "source": "IDLE", "target": "RUN", "when": ["top.start"] } ] }
  ]
}
```

States are named by their enum constants when the state register has an
enum type, otherwise by value. `when` lists conditions that must all hold
besides the current state; staying in a state is not a transition.

Values are written with signal names in full and `hold` where a driver
keeps the previous value. A range that is not the whole signal is shown
with declared indices (`top.y[7:4]`). A value of more than 65536 terms names
the parts it uses several times: `(let $1 = (top.a ^ top.b) in ...)`.

Every key path the fixtures produce is listed in `tests/json-keys.txt`,
and a test fails when one of them disappears.
