#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Times verilox and Pyverilog on one input.
# Usage: bench/compare_pyverilog.sh <file.v> [top] [library.v ...]
#   top: also time dataflow from this module; library: extra sources it needs
# Env: PYTHON (has pyverilog), TIMEOUT (900 s per run), RUNS (5),
#      SLOW (300 s; slower tasks are timed from one run only)
# Needs hyperfine, iverilog (Pyverilog's preprocessor) and GNU time.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
FILE=${1:?usage: compare_pyverilog.sh <file.v> [top] [library.v ...]}
TOP=${2:-}
shift $(($# > 1 ? 2 : 1))
LIBS=("$@")
PYTHON=${PYTHON:-python3}
TIMEOUT=${TIMEOUT:-900}
RUNS=${RUNS:-5}
SLOW=${SLOW:-300}
OUT="$ROOT/bench/results"
NAME=$(basename "${FILE%.*}")

for tool in hyperfine iverilog "$PYTHON"; do
  command -v "$tool" >/dev/null || { echo "missing $tool" >&2; exit 1; }
done
[[ -x /usr/bin/time ]] || { echo "missing /usr/bin/time (GNU time)" >&2; exit 1; }
# Keep the symlink: resolving it would leave the virtual environment.
PYTHON=$(realpath -s "$(command -v "$PYTHON")")
"$PYTHON" -c 'import pyverilog' || { echo "pyverilog not installed for $PYTHON" >&2; exit 1; }

# Pyverilog writes parser tables into the working directory, and /mnt/c file
# I/O would skew the times, so everything runs from a temporary directory.
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
mkdir -p "$OUT"
# The scripts go along so Python finds the generated parser tables next to them.
cp "$FILE" "${LIBS[@]}" "$ROOT"/bench/pyverilog_{parse,dataflow}.py "$WORK/"
cd "$WORK"

input=$(basename "$FILE")
libs=()
for lib in "${LIBS[@]}"; do libs+=("$(basename "$lib")"); done

names=(pyverilog-parse)
cmds=("$(printf '%q ' "$PYTHON" pyverilog_parse.py "$input")")
if [[ -n "$TOP" ]]; then
  names+=(pyverilog-dataflow)
  cmds+=("$(printf '%q ' "$PYTHON" pyverilog_dataflow.py "$input" "$TOP" "${libs[@]}")")
fi

VERILOX_BIN="$ROOT/target/release/verilox"
if [[ -x "$VERILOX_BIN" ]] && "$VERILOX_BIN" parse --help >/dev/null 2>&1; then
  names+=(verilox-parse)
  cmds+=("$(printf '%q ' "$VERILOX_BIN" parse "$input")")
  if [[ -n "$TOP" ]]; then
    names+=(verilox-dataflow)
    cmds+=("$(printf '%q ' "$VERILOX_BIN" dataflow --top "$TOP" "$input" "${libs[@]}")")
  fi
else
  echo "[bench] no verilox binary with a parse command; timing Pyverilog only"
fi

# One trial run per task gives peak RSS, and a failing task is recorded
# instead of aborting the others.
timed=()
: >status.tsv
for i in "${!names[@]}"; do
  name=${names[$i]}
  status=0
  /usr/bin/time -o "$name.time" -f '%e %M' timeout "$TIMEOUT" bash -c "exec ${cmds[$i]}" \
    >"$name.log" 2>&1 || status=$?
  if ((status == 0)); then
    read -r seconds kib <<<"$(tail -n1 "$name.time")"
    echo "[bench] $name: $(tail -n1 "$name.log") (first run: $seconds s)"
    if ((${seconds%.*} >= SLOW)); then
      printf '%s\tsingle\t%s\t%s\n' "$name" "$kib" "$seconds" >>status.tsv
    else
      timed+=(-n "$name" "${cmds[$i]}")
      printf '%s\tok\t%s\n' "$name" "$kib" >>status.tsv
    fi
  else
    reason=$(tail -n1 "$name.log")
    if ((status == 124)); then reason="timed out after ${TIMEOUT}s"; fi
    printf '%s\tfailed\t%s\n' "$name" "$reason" >>status.tsv
    echo "[bench] $name failed (exit $status): $reason" >&2
    cp "$name.log" "$OUT/$NAME.$name.log"
  fi
done

if ((${#timed[@]})); then
  hyperfine --warmup 1 --runs "$RUNS" --export-json times.json "${timed[@]}"
else
  echo '{"results": []}' >times.json
fi
cp times.json "$OUT/$NAME.json"

echo
"$PYTHON" - "$OUT/$NAME.md" <<'EOF'
import json
import sys

with open("times.json") as f:
    times = {r["command"]: r for r in json.load(f)["results"]}
rows = [
    "| Task | Mean +/- sd | Median | Min | Peak RSS |",
    "|---|---|---|---|---|",
]
with open("status.tsv") as f:
    for line in f:
        name, state, value, *rest = line.rstrip("\n").split("\t")
        if state == "failed":
            reason = value.replace("|", "\\|")
            rows.append(f"| {name} | failed: {reason} | | | n/a |")
            continue
        if state == "single":
            stats = f"{float(rest[0]):.0f} s (single run) | | "
        else:
            t = times[name]
            stats = (
                f"{t['mean']:.3f} s +/- {t['stddev'] or 0.0:.3f} s"
                f" | {t['median']:.3f} s | {t['min']:.3f} s"
            )
        rows.append(f"| {name} | {stats} | {int(value) / 1024:.0f} MiB |")
table = "\n".join(rows) + "\n"
with open(sys.argv[1], "w") as f:
    f.write(table)
print(table, end="")
EOF
