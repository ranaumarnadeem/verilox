# SPDX-License-Identifier: Apache-2.0
"""Compare a verilox elaboration dump with the slang reference (TESTING.md, L7).

Usage:
  python3 scripts/diff_elab_reference.py ACTUAL.json tests/reference/elab/NAME.json

Exit status 0 when equal. Parameter values are compared after normalizing
sized literals (8'h10 == 16), so formatting differences between tools do not
count as mismatches. A signal's "unpacked" list must match when either side
has one.
"""

import json
import re
import sys

SIZED = re.compile(r"^(\d+)?'(s?)([bodhBODH])([0-9a-fA-F_xXzZ?]+)$")
BASES = {"b": 2, "o": 8, "d": 10, "h": 16}


def norm_value(v: str) -> str:
    m = SIZED.match(v.strip())
    if m and not re.search(r"[xXzZ?]", m.group(4)):
        return str(int(m.group(4).replace("_", ""), BASES[m.group(3).lower()]))
    return v.strip()


def index(ref: dict) -> dict:
    out = {}
    for inst in ref["instances"]:
        inst = dict(inst)
        if "params" in inst:
            inst["params"] = {k: norm_value(v) for k, v in inst["params"].items()}
        out[inst["path"]] = inst
    return out


def diff(actual: dict, expected: dict) -> list:
    problems = []
    if actual.get("tops") != expected.get("tops"):
        problems.append(f"tops: {actual.get('tops')} != {expected.get('tops')}")
    a, e = index(actual), index(expected)
    for path in sorted(set(e) - set(a)):
        problems.append(f"missing instance {path}")
    for path in sorted(set(a) - set(e)):
        problems.append(f"unexpected instance {path}")
    for path in sorted(set(a) & set(e)):
        ai, ei = a[path], e[path]
        for key in ("definition", "kind", "params", "ports", "scopes"):
            if ai.get(key) != ei.get(key):
                problems.append(f"{path}: {key} {ai.get(key)} != {ei.get(key)}")
        asig = {s["name"]: s for s in ai.get("signals", [])}
        esig = {s["name"]: s for s in ei.get("signals", [])}
        for name in sorted(set(esig) - set(asig)):
            problems.append(f"{path}: missing signal {name}")
        for name in sorted(set(asig) - set(esig)):
            problems.append(f"{path}: unexpected signal {name}")
        for name in sorted(set(asig) & set(esig)):
            for key in ("width", "signed", "kind", "unpacked"):
                if asig[name].get(key) != esig[name].get(key):
                    problems.append(
                        f"{path}.{name}: {key} {asig[name].get(key)} != {esig[name].get(key)}"
                    )
    return problems


def main(argv: list) -> int:
    if len(argv) != 2:
        print(__doc__)
        return 2
    with open(argv[0]) as fa, open(argv[1]) as fe:
        problems = diff(json.load(fa), json.load(fe))
    if problems:
        print(f"{len(problems)} difference(s):\n  " + "\n  ".join(problems))
        return 1
    print("match")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
