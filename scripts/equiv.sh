#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Checks that verilox's output is equivalent to its source, with Yosys's
# equivalence passes (equiv_make, equiv_simple, equiv_induct): emitted
# Verilog, normalized or elaborated, or the RTLIL of `emit --rtlil`.
#
# Usage: scripts/equiv.sh <file.v> <top> [normalized|elaborated|rtlil]
# Env:   VERILOX (default target/release/verilox), YOSYS (default yosys),
#        SLANG_PLUGIN: yosys-slang's slang.so, to read the source with slang
#        where Yosys cannot
set -euo pipefail

usage="usage: equiv.sh <file.v> <top> [normalized|elaborated|rtlil]"
file=${1:?$usage}
top=${2:?$usage}
mode=${3:-normalized}
verilox=${VERILOX:-target/release/verilox}
yosys=${YOSYS:-yosys}

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

case "$mode" in
  normalized)
    "$verilox" emit "$file" >"$work/gate.sv" 2>"$work/verilox.log"
    gate="read_verilog -sv $work/gate.sv" ;;
  elaborated)
    "$verilox" emit --elaborated --top "$top" "$file" >"$work/gate.sv" 2>"$work/verilox.log"
    gate="read_verilog -sv $work/gate.sv" ;;
  rtlil)
    "$verilox" emit --rtlil --top "$top" "$file" >"$work/gate.il" 2>"$work/verilox.log"
    gate="read_rtlil $work/gate.il" ;;
  *) echo "unknown mode '$mode'" >&2; exit 2 ;;
esac

prepare() {
  echo "$1; prep -top $top; memory_map; opt -full; async2sync;"
  echo "rename $top $2; design -stash $2;"
}

gold="read_verilog -sv $file"
plugin=()
if [ -n "${SLANG_PLUGIN:-}" ]; then
  gold="read_slang $file --top $top"
  plugin=(-m "$SLANG_PLUGIN")
fi

script="$(prepare "$gold" gold) $(prepare "$gate" gate)
design -copy-from gold -as gold gold
design -copy-from gate -as gate gate
equiv_make gold gate equiv
hierarchy -top equiv
equiv_simple -seq 2
equiv_induct -seq 2
equiv_status -assert"

if "$yosys" "${plugin[@]}" -q -l "$work/yosys.log" -p "$script" >/dev/null; then
  echo "equivalent: $file ($mode)"
else
  grep -E "unproven|ERROR" "$work/yosys.log" | head -20 >&2
  echo "not proven equivalent: $file ($mode)" >&2
  exit 1
fi
