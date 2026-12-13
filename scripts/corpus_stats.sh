#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Time and peak memory of `verilox dataflow` on each corpus design, as a
# Markdown table. Fails when a design has errors or verilox crashes. Needs the
# release CLI, GNU time and scripts/fetch_corpus.sh (netlists also need
# bench/make_netlist.sh).
#
# Usage: scripts/corpus_stats.sh > corpus-stats.md
set -uo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."
V=target/release/verilox
[[ -x $V ]] || { echo "missing $V; run cargo build --release -p verilox-cli" >&2; exit 1; }

failed=0
run() {
  local name=$1
  shift
  local tmp secs kb errors status
  tmp=$(mktemp -d)
  /usr/bin/time -o "$tmp/time" -f "%e %M" "$V" dataflow "$@" > /dev/null 2> "$tmp/err"
  status=$?
  read -r secs kb < <(tail -1 "$tmp/time")
  errors=$(grep -c 'error\[' "$tmp/err")
  rm -rf "$tmp"
  [[ $status == 0 ]] || failed=1
  printf '| %s | %s | %s | %s | %s |\n' "$name" "$secs" "$((${kb:-0} / 1024))" "$errors" "$status"
}

echo "| Design | Seconds | Peak MiB | Errors | Exit |"
echo "|---|---|---|---|---|"
if [[ -f corpus/picorv32/picorv32.v ]]; then
  run PicoRV32 --top picorv32 corpus/picorv32/picorv32.v
fi
for n in corpus/netlist/picorv32*_netlist.v; do
  [[ -f $n ]] && run "$(basename "$n" .v)" --blackbox-unknown "$n"
done
I=corpus/ibex
if [[ -d $I/rtl ]]; then
  PRIM=$I/vendor/lowrisc_ip/ip/prim/rtl
  libs=()
  for f in "$PRIM"/*.sv "$I"/vendor/lowrisc_ip/ip/prim_generic/rtl/*.sv; do libs+=(-v "$f"); done
  srcs=("$I/rtl/ibex_pkg.sv" "$I/rtl/ibex_cheriot_pkg.sv")
  for f in "$I"/rtl/*.sv; do
    case $f in *_pkg.sv | *trac*) ;; *) srcs+=("$f") ;; esac
  done
  run Ibex --top ibex_top -I "$PRIM" -I "$I/vendor/lowrisc_ip/dv/sv/dv_utils" "${srcs[@]}" "${libs[@]}"
fi
exit $failed
