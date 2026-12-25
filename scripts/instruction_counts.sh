#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Instructions verilox runs on corpus designs, compared with
# bench/instructions.tsv. Counts repeat to within 0.1% and do not depend on
# how busy the machine is, so a design more than 10% above its line fails.
# Needs the release CLI, valgrind, scripts/fetch_corpus.sh and
# bench/make_netlist.sh.
#
# Usage: scripts/instruction_counts.sh [--update]
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."
V=target/release/verilox
BASE=bench/instructions.tsv
LIMIT=10
[[ -x $V ]] || { echo "missing $V; run cargo build --release -p verilox-cli" >&2; exit 1; }
command -v valgrind > /dev/null || { echo "missing valgrind" >&2; exit 1; }

I=corpus/ibex
PRIM=$I/vendor/lowrisc_ip/ip/prim/rtl
ibex=(--top ibex_top -I "$PRIM" -I "$I/vendor/lowrisc_ip/dv/sv/dv_utils"
  "$I/rtl/ibex_pkg.sv" "$I/rtl/ibex_cheriot_pkg.sv")
for f in "$I"/rtl/*.sv; do
  case $f in *_pkg.sv | *trac*) ;; *) ibex+=("$f") ;; esac
done
for f in "$PRIM"/*.sv "$I"/vendor/lowrisc_ip/ip/prim_generic/rtl/*.sv; do ibex+=(-v "$f"); done

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
count() {
  local name=$1
  shift
  if ! valgrind --tool=callgrind --callgrind-out-file=/dev/null "$V" "$@" \
    > /dev/null 2> "$tmp/$name.err"; then
    tail -20 "$tmp/$name.err" >&2
    return 1
  fi
  sed -nE 's/^==[0-9]+== Collected : ([0-9]+).*/\1/p' "$tmp/$name.err" > "$tmp/$name"
}

names=(picorv32 serv ibex netlist)
pids=()
count picorv32 dataflow --top picorv32 corpus/picorv32/picorv32.v & pids+=($!)
count serv dataflow --top serv_rf_top -D SYNTHESIS corpus/serv/rtl/*.v & pids+=($!)
count ibex elab "${ibex[@]}" & pids+=($!)
count netlist dataflow --blackbox-unknown corpus/netlist/picorv32_netlist.v & pids+=($!)
for p in "${pids[@]}"; do wait "$p"; done

if [[ ${1:-} == --update ]]; then
  for n in "${names[@]}"; do printf '%s\t%s\n' "$n" "$(< "$tmp/$n")"; done > "$BASE"
  cat "$BASE"
  exit
fi

failed=0
echo "| Design | Instructions (millions) | Expected | Change |"
echo "|---|---|---|---|"
for n in "${names[@]}"; do
  now=$(< "$tmp/$n")
  was=$(awk -v n="$n" '$1 == n { print $2 }' "$BASE")
  [[ -n $was ]] || { echo "no line for $n in $BASE" >&2; exit 1; }
  awk -v n="$n" -v now="$now" -v was="$was" -v limit=$LIMIT 'BEGIN {
    change = 100 * (now - was) / was
    printf "| %s | %.0f | %.0f | %+.1f%% |\n", n, now / 1e6, was / 1e6, change
    exit change > limit }' || failed=1
done
if [[ $failed == 1 ]]; then
  echo "A design needs over $LIMIT% more instructions. If that is intended, run" >&2
  echo "scripts/instruction_counts.sh --update and commit $BASE." >&2
fi
exit $failed
