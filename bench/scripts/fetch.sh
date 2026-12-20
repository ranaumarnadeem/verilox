#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Fetches open-source scripts built on Pyverilog, with their inputs, into
# corpus/scripts/. Commits are pinned; only the listed paths are checked out.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
DEST=${1:-$ROOT/corpus/scripts}
mkdir -p "$DEST"

fetch() {
  local name=$1 url=$2 commit=$3 dir="$DEST/$1"
  shift 3
  if [[ -d "$dir/.git" ]] && [[ "$(git -C "$dir" rev-parse HEAD)" == "$commit" ]]; then
    echo "[scripts] $name already at ${commit:0:10}"
    return
  fi
  rm -rf "$dir"
  git init -q "$dir"
  git -C "$dir" remote add origin "$url"
  git -C "$dir" sparse-checkout set --no-cone "$@"
  git -C "$dir" fetch -q --depth 1 --filter=blob:none origin "$commit"
  git -C "$dir" -c advice.detachedHead=false checkout -q FETCH_HEAD
  echo "[scripts] $name -> ${commit:0:10}"
}

fetch openfpga https://github.com/lnis-uofu/OpenFPGA.git \
  cd1c2f714496ad2fb256d6c484970c1c7eda2f7e \
  /LICENSE /openfpga_flow/scripts/ /openfpga_flow/benchmarks/vtr_benchmark/ \
  /openfpga_flow/tasks/basic_tests/bus_group/
fetch ubm https://github.com/tangxifan/ubm.git \
  4a4cccb1031d0df59eebc44735e6cbca52768e54 \
  /LICENSE /simple_registers/counters/
fetch fpga-tool-perf https://github.com/chipsalliance/fpga-tool-perf.git \
  a4b5daffd42c08714b2eb6ab0843d1c69bae91f8 /LICENSE /utils/wrapper.py
fetch clear https://github.com/efabless/clear.git \
  18c355592424a9c528098e15ccc6b1e72b17f96f \
  /LICENSE '/FPGA88_SC_HD_Verilog/*.py' /FPGA88_SC_HD_Verilog/SRC/
fetch toolbox https://github.com/fukatani/Pyverilog_toolbox.git \
  69726f9ba2a6c44cca98b6576a0cdb6a99f29f68 '/*'
fetch nldiff https://github.com/efabless/nldiff.git \
  70fed85992d63ff9ec6a45dbc74457502725fe50 '/*'
fetch gandalf https://github.com/RedDocMD/gandalf.git \
  dffd503d033794403fb3822b726030c8445382d7 /LICENSE '/netlist/*.py' '/netlist/*.v' /cells/verilog/
