#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Rewrite PicoRV32 into the subset Pyverilog 1.3.0 can parse, so there is
# something to time. Pyverilog rejects all three constructs although they are
# legal Verilog; the rewrites do not change what the design computes.
#   1. white space between a base and its digits: 32'h 0000_0000
#   2. attributes: (* parallel_case *)
#   3. the `assert macro of picorv32.v, which expands to a task call
#
# Usage: bench/normalize_for_pyverilog.sh <in.v> <out.v>
set -euo pipefail

usage="usage: normalize_for_pyverilog.sh <in.v> <out.v>"
in=${1:?$usage}
out=${2:?$usage}
mkdir -p "$(dirname "$out")"

sed -E \
  -e "s/('[sS]?[bBoOdDhH])[[:space:]]+([0-9a-fA-FxXzZ?_])/\1\2/g" \
  -e 's/\(\*[[:space:]]*[A-Za-z_][^*]*\*\)//g' \
  -e 's/(`define assert\(assert_expr\)) empty_statement$/\1 begin end/' \
  "$in" >"$out"
echo "[bench] $out: $(diff "$in" "$out" | grep -c '^>') lines rewritten"
