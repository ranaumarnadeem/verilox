#!/usr/bin/env bash
# Build the gate-level netlist used by the benchmarks: PicoRV32 mapped to the
# cells in bench/cells.lib, so the output consists of cell instances. A plain
# `synth; write_verilog` would emit assign and always code instead.
# Requires: yosys, and corpus/picorv32 (scripts/fetch_corpus.sh).
#
# Usage: bench/make_netlist.sh
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."

SRC=corpus/picorv32/picorv32.v
OUT=corpus/netlist/picorv32_netlist.v
LIB=bench/cells.lib

command -v yosys >/dev/null || { echo "missing yosys" >&2; exit 1; }
[[ -f "$SRC" ]] || { echo "missing $SRC; run scripts/fetch_corpus.sh" >&2; exit 1; }
mkdir -p "$(dirname "$OUT")"

yosys -q -p "read_verilog $SRC; synth -flatten -top picorv32; \
  dfflibmap -liberty $LIB; abc -liberty $LIB; opt_clean; \
  write_verilog -noattr $OUT"

if grep -qE '^ *always' "$OUT"; then
  echo "unmapped logic left in $OUT" >&2
  exit 1
fi
cells=$(grep -cE '^ *(BUF|NOT|NAND|NOR|DFF) ' "$OUT")
echo "[bench] $OUT: $(wc -l <"$OUT") lines, $cells cells"
