# SPDX-License-Identifier: Apache-2.0
"""Cross-check fixtures against slang (pip install pyslang).

- Fixtures expecting ok/warning must compile cleanly in slang.
- Fixtures expecting error must also fail in slang, unless the error is
  verilox-specific (listed in VERILOX_ONLY_ERRORS).

This catches fixtures that are accidentally invalid (or accidentally valid)
SystemVerilog, independent of verilox's own progress.

Usage: python3 scripts/check_fixtures_with_slang.py tests/fixtures
"""

import os
import re
import sys
from pathlib import Path

from pyslang.driver import Driver
from slang_paths import command_line, read_utf8, slang_path

# The translate_off comment forms yosys-slang enables by default, which
# verilox skips the same way.
TRANSLATE_OFF = [
    "pragma,synthesis_off,synthesis_on",
    "pragma,translate_off,translate_on",
    "synopsys,synthesis_off,synthesis_on",
    "synopsys,translate_off,translate_on",
    "synthesis,translate_off,translate_on",
    "xilinx,translate_off,translate_on",
]

# Errors slang does not report as errors: verilox policy, and LRM errors that
# slang only warns about.
# slang 12.2 overflows its stack on the first and limits bounds to 32 bits.
SLANG_CANNOT = {"error_recursive_definitions", "index_extreme_bounds"}

VERILOX_ONLY_ERRORS = {
    "E-VERIF-SKIP",
    "E-ELAB-LIMIT",
    "E-REDECLARED",
    "E-VAR-DRIVERS",
    "E-NESTING-DEPTH",
    "E-NOT-EXPANDED",
    "E-EMIT-UNSUPPORTED",
    "E-RTLIL-UNSUPPORTED",
}

# Parse fixtures that instantiate cells defined elsewhere (no @blackbox there).
UNKNOWN_MODULES_OK = {"gate_level_netlist"}
# Constant functions that read and write elements outside of an array.
OUTSIDE_OK = {
    "const_function_locals",
    "const_function_targets",
    "constant_part_inside_element",
}

DIRECTIVE = re.compile(r"^\s*//\s*@(\w+)\s*(?::\s*(.*))?$")


def header(src: str) -> dict:
    h = {"define": [], "parameter": [], "include": [], "library": [], "diag": []}
    for line in src.splitlines():
        s = line.strip()
        if not s:
            continue
        if not s.startswith("//"):
            break
        m = DIRECTIVE.match(s)
        if not m:
            continue
        key, val = m.group(1), (m.group(2) or "").strip()
        if key in h and isinstance(h[key], list):
            h[key].append(val)
        else:
            h[key] = val or True
    return h


def slang_ok(path: Path, h: dict) -> bool:
    args = ["slang", slang_path(path), "--std=1800-2023"]
    for f in TRANSLATE_OFF:
        args += ["--translate-off-format", f]
    for inc in h["include"]:
        args += ["-I", slang_path(path.parent / inc)]
    for lib in h["library"]:
        args += ["-v", slang_path(path.parent / lib)]
    if h["library"]:
        args += ["--single-unit", "--libraries-inherit-macros"]
    for d in h["define"]:
        args += ["-D", d]
    for p in h["parameter"]:
        args += ["-G", re.sub(r"(['\"])", r"\\\1", p.replace(" ", ""))]
    if h.get("top") not in (None, "auto"):
        args += ["--top", h["top"]]
    if "W-SELECT-RANGE" in h["diag"] or path.stem in OUTSIDE_OK:
        args += ["-Wno-error=index-oob", "-Wno-error=range-oob"]
    if "W-PORT-WIDTH" in h["diag"]:
        args.append("-Wno-error=implicit-port-type-mismatch")
    if "W-MODULE-REDEFINED" in h["diag"]:
        args.append("-Wno-error=duplicate-definition")
    if "W-MULTI-DRIVER" in h["diag"]:
        args.append("-Wno-error=multiple-always-assigns")
    if path.stem in UNKNOWN_MODULES_OK or h.get("blackbox"):
        args.append("--ignore-unknown-modules")
    drv = Driver()
    drv.addStandardArgs()
    if not drv.parseCommandLine(command_line(args)):
        return False
    if not drv.processOptions():
        return False
    ok = drv.parseAllSources()
    return drv.runFullCompilation(quiet=True) and ok


def main(root: str) -> int:
    failures = []
    checked = 0
    for path in sorted(Path(root).glob("*/*.*v")):
        if path.suffix not in (".v", ".sv"):
            continue
        h = header(read_utf8(path))
        expect = h.get("expect", "ok")
        errors = [d for d in h["diag"] if d.startswith("E-")]
        if path.stem in SLANG_CANNOT:
            continue
        if expect == "error" and all(e in VERILOX_ONLY_ERRORS for e in errors):
            continue
        sys.stdout.flush()
        ok = slang_ok(path, h)
        checked += 1
        rel = path.relative_to(root)
        if expect == "error" and ok:
            failures.append(f"{rel}: expected an error but slang accepted it")
        elif expect != "error" and not ok:
            failures.append(f"{rel}: slang rejected a fixture marked @expect: {expect}")
    print(f"\nchecked {checked} fixtures with slang")
    if failures:
        print("FAILURES:\n  " + "\n  ".join(failures))
        return 1
    print("all consistent")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1] if len(sys.argv) > 1 else "tests/fixtures"))
