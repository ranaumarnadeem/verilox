#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Build the gate-level netlist used by the benchmarks: PicoRV32 mapped to the
# cells in bench/cells.lib, so the output consists of cell instances. A plain
# `synth; write_verilog` would emit assign and always code instead.
# With N > 1, a wrapper with N independent PicoRV32 cores is synthesized
# flat instead (8 cores is about 140k cells).
# Requires: yosys, and corpus/picorv32 (scripts/fetch_corpus.sh).
#
# Usage: bench/make_netlist.sh [N]
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."

N=${1:-1}
SRC=corpus/picorv32/picorv32.v
LIB=bench/cells.lib

command -v yosys >/dev/null || { echo "missing yosys" >&2; exit 1; }
[[ -f "$SRC" ]] || { echo "missing $SRC; run scripts/fetch_corpus.sh" >&2; exit 1; }
[[ "$N" =~ ^[1-9][0-9]*$ ]] || { echo "N must be a positive number" >&2; exit 1; }
mkdir -p corpus/netlist

if [[ "$N" == 1 ]]; then
  OUT=corpus/netlist/picorv32_netlist.v
  TOP=picorv32
  READ="read_verilog $SRC"
else
  OUT=corpus/netlist/picorv32_x${N}_netlist.v
  TOP=picorv32_x$N
  WRAP=corpus/netlist/picorv32_x$N.v
  cat >"$WRAP" <<EOF
module $TOP (
  input clk, resetn,
  input [$N-1:0] mem_ready, input [32*$N-1:0] mem_rdata,
  output [$N-1:0] mem_valid, mem_instr, trap,
  output [32*$N-1:0] mem_addr, mem_wdata, output [4*$N-1:0] mem_wstrb
);
  genvar k;
  generate for (k = 0; k < $N; k = k + 1) begin : g
    picorv32 u (
      .clk(clk), .resetn(resetn), .mem_valid(mem_valid[k]), .mem_instr(mem_instr[k]),
      .mem_ready(mem_ready[k]), .mem_addr(mem_addr[k*32 +: 32]),
      .mem_wdata(mem_wdata[k*32 +: 32]), .mem_wstrb(mem_wstrb[k*4 +: 4]),
      .mem_rdata(mem_rdata[k*32 +: 32]), .trap(trap[k])
    );
  end endgenerate
endmodule
EOF
  READ="read_verilog $SRC $WRAP"
fi

yosys -q -p "$READ; synth -flatten -top $TOP; \
  dfflibmap -liberty $LIB; abc -liberty $LIB; opt_clean; \
  write_verilog -noattr $OUT"

if grep -qE '^ *always' "$OUT"; then
  echo "unmapped logic left in $OUT" >&2
  exit 1
fi
cells=$(grep -cE '^ *(BUF|NOT|NAND|NOR|DFF) ' "$OUT")
echo "[bench] $OUT: $(wc -l <"$OUT") lines, $cells cells"
