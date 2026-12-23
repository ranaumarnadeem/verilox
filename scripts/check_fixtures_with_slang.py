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
VERILOX_ONLY_ERRORS = {
    "E-VERIF-SKIP",
    "E-REDECLARED",
    "E-VAR-DRIVERS",
    "E-NESTING-DEPTH",
    "E-NOT-EXPANDED",
    "E-EMIT-UNSUPPORTED",
    "E-RTLIL-UNSUPPORTED",
}

# Parse fixtures that instantiate cells defined elsewhere (no @blackbox there).
UNKNOWN_MODULES_OK = {"gate_level_netlist"}

DIRECTIVE = re.compile(r"^\s*//\s*@(\w+)\s*(?::\s*(.*))?$")


def header(src: str) -> dict:
    h = {"define": [], "include": [], "library": [], "diag": []}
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
    args = ["slang", str(path), "--std=1800-2023"]
    for f in TRANSLATE_OFF:
        args += ["--translate-off-format", f]
    for inc in h["include"]:
        args += ["-I", str(path.parent / inc)]
    for lib in h["library"]:
        args += ["-v", str(path.parent / lib)]
    if h["library"]:
        args += ["--single-unit", "--libraries-inherit-macros"]
    for d in h["define"]:
        args += ["-D", d]
    if h.get("top") not in (None, "auto"):
        args += ["--top", h["top"]]
    if path.stem in UNKNOWN_MODULES_OK or h.get("blackbox"):
        args.append("--ignore-unknown-modules")
    drv = Driver()
    drv.addStandardArgs()
    if not drv.parseCommandLine(" ".join(args)):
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
        h = header(path.read_text())
        expect = h.get("expect", "ok")
        errors = [d for d in h["diag"] if d.startswith("E-")]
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
