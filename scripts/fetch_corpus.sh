#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Fetch third-party designs used by corpus tests and benchmarks into corpus/.
# Commits are pinned so results are reproducible. Bump deliberately.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
CORPUS="$ROOT/corpus"
mkdir -p "$CORPUS"

# name|url|commit
REPOS=(
  "picorv32|https://github.com/YosysHQ/picorv32.git|ef203c2b0a3fb793280f5114941416c425c5b461"
  "ibex|https://github.com/lowRISC/ibex.git|741f02acd1a9dddf5d4ce04a7274b97a04b60264"
)

fetch() {
  local name=$1 url=$2 commit=$3 dir="$CORPUS/$1"
  if [[ -d "$dir/.git" ]] && [[ "$(git -C "$dir" rev-parse HEAD)" == "$commit" ]]; then
    echo "[corpus] $name already at ${commit:0:10}"
    return
  fi
  rm -rf "$dir"
  git init -q "$dir"
  git -C "$dir" remote add origin "$url"
  git -C "$dir" fetch -q --depth 1 origin "$commit"
  git -C "$dir" checkout -q FETCH_HEAD
  echo "[corpus] $name -> ${commit:0:10}"
}

for entry in "${REPOS[@]}"; do
  IFS='|' read -r name url commit <<<"$entry"
  fetch "$name" "$url" "$commit"
done
