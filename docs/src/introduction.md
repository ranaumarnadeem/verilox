# Introduction

verilox reads synthesizable Verilog and SystemVerilog and answers questions
about the design: which modules are instantiated with which parameters, how
wide every signal is, what drives a signal and what it feeds, which
registers, latches and memories the code describes. It can also write the
design back out, either exactly as written or normalized.

It works in stages, each usable on its own:

1. **Preprocess**: macros, includes and conditional compilation, with a
   source map from every token back to where it came from.
2. **Parse**: a lossless syntax tree; printing it gives back the file byte
   for byte, comments and errors included.
3. **Elaborate**: parameters resolved, generate blocks unrolled, one
   instance tree with the width and signedness of every signal.
4. **Analyze**: dataflow per signal, registers, latches, memories and state
   machines, cones, and lint for multiple drivers, latches, loops, undriven
   and unused signals.
5. **Emit**: the source normalized, or the elaborated design with one module
   per parameter set and generate blocks flattened.

Verification constructs (classes, assertions, covergroups) are skipped with
a warning, so testbench code in the same files does not stop analysis.
