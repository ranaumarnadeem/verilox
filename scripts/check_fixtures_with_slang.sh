#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Sanity check: every parse/elab/dataflow fixture marked "@expect: ok" or
# "@expect: warning" must be accepted by slang (pip install pyslang).
# Catches fixtures that are not valid SystemVerilog before verilox exists.
# Fixtures that contain verification constructs or gate-level cells are
# checked with slang's permissive options.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
exec python3 "$ROOT/scripts/check_fixtures_with_slang.py" "$ROOT/tests/fixtures"
