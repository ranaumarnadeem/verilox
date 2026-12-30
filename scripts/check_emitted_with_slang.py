# SPDX-License-Identifier: Apache-2.0
"""Checks that slang accepts the elaborated Verilog verilox writes
(pip install pyslang).

Without files, every valid elaboration, dataflow and codegen fixture is
elaborated and written out; with files, those are checked as they are.

Usage: python3 scripts/check_emitted_with_slang.py [emitted.sv ...]
Env:   VERILOX (default target/release/verilox)
"""

import os
import subprocess
import sys
import tempfile
from pathlib import Path

from check_fixtures_with_slang import OUTSIDE_OK, SLANG_CANNOT, header, slang_ok
from slang_paths import read_utf8

VERILOX = os.environ.get("VERILOX", "target/release/verilox")

# Fixtures for RTLIL with a name or type that elaborated Verilog reports as an
# error.
RTLIL_ONLY = {"rtlil_name_clash", "rtlil_type_specializations", "specialization_types"}


def emit(path: Path, h: dict, out: Path) -> bool:
    args = [VERILOX, "emit", "--elaborated", str(path)]
    for inc in h["include"]:
        args += ["-I", str(path.parent / inc)]
    for lib in h["library"]:
        args += ["-v", str(path.parent / lib)]
    for d in h["define"]:
        args += ["-D", d]
    if h.get("top") not in (None, "auto"):
        args += ["--top", h["top"]]
    if h.get("blackbox"):
        args.append("--blackbox-unknown")
    with open(out, "w") as f:
        return subprocess.run(args, stdout=f, stderr=subprocess.DEVNULL).returncode == 0


def main(files: list[str]) -> int:
    failures = []
    checked = 0
    with tempfile.TemporaryDirectory() as work:
        todo = [(Path(f), Path(f), header("")) for f in files]
        if not files:
            for stage in ("elab", "dataflow", "codegen"):
                for path in sorted(Path("tests/fixtures", stage).glob("*.*v")):
                    h = header(read_utf8(path))
                    if h.get("expect", "ok") == "error" or path.stem in RTLIL_ONLY | SLANG_CANNOT:
                        continue
                    out = Path(work, f"{stage}_{path.stem}.sv")
                    if emit(path, h, out):
                        todo.append((path, out, h))
                    else:
                        failures.append(f"{path}: verilox does not write it")
        for path, out, h in todo:
            sys.stdout.flush()
            checked += 1
            own = {**header(""), "blackbox": h.get("blackbox"), "diag": h["diag"]}
            if path.stem in OUTSIDE_OK:
                own["diag"] = own["diag"] + ["W-SELECT-RANGE"]
            if not slang_ok(out, own):
                failures.append(f"{path}: slang rejects the elaborated Verilog")
    print(f"\nchecked {checked} files with slang")
    if failures:
        print("FAILURES:\n  " + "\n  ".join(failures))
        return 1
    print("all accepted")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
