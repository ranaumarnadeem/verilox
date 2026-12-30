# SPDX-License-Identifier: Apache-2.0
"""Elaboration references from slang, for differential testing (TESTING.md, L7).

For every elab fixture that is expected to elaborate (not @expect: error),
elaborate it with slang and write a canonical JSON description to
tests/reference/elab/<name>.json:

  - every instance (modules and interfaces): path, definition, kind
  - resolved parameter values of each instance (genvars and generate-block
    parameters excluded)
  - ports with directions
  - every net and variable with its type, width and signedness, plus the
    unpacked dimension sizes for unpacked arrays, named relative to its
    instance (generate scopes included)
  - every instantiated generate scope, relative to its instance
  - black-box instances (with @blackbox)

`verilox elab --dump-json` must produce the same structure;
scripts/diff_elab_reference.py compares the two.

Usage:
  python3 scripts/slang_reference.py            # (re)write all references
  python3 scripts/slang_reference.py --check    # fail if any reference is stale
  python3 scripts/slang_reference.py FILE.sv    # print one reference
"""

import json
import re
import sys
from pathlib import Path

import pyslang
import pyslang.ast as ast
from pyslang.driver import Driver
from slang_paths import command_line, read_utf8, slang_path, write_utf8

# Selects outside a signal, legal in the LRM and errors in slang.
OUTSIDE = (pyslang.Diags.IndexOOB, pyslang.Diags.RangeOOB)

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

ROOT = Path(__file__).resolve().parent.parent
FIXTURES = ROOT / "tests" / "fixtures" / "elab"
OUT = ROOT / "tests" / "reference" / "elab"
SCHEMA_VERSION = 1

DIRECTIVE = re.compile(r"^\s*//\s*@(\w+)\s*(?::\s*(.*))?$")

DIRECTIONS = {"In": "input", "Out": "output", "InOut": "inout", "Ref": "ref"}


def header(src: str) -> dict:
    h = {"define": [], "parameter": [], "include": [], "library": []}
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
        if key in ("define", "parameter", "include", "library"):
            h[key].append(val)
        else:
            h[key] = val or True
    return h


def compile_fixture(path: Path, h: dict):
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
    if h.get("blackbox"):
        args.append("--ignore-unknown-modules")
    drv = Driver()
    drv.addStandardArgs()
    if not (drv.parseCommandLine(command_line(args)) and drv.processOptions() and drv.parseAllSources()):
        raise RuntimeError(f"{path}: slang could not load the fixture")
    comp = drv.createCompilation()
    allowed = OUTSIDE if h.get("diag") == "W-SELECT-RANGE" else ()
    errors = [d for d in comp.getAllDiagnostics() if d.isError() and d.code not in allowed]
    if errors:
        raise RuntimeError(f"{path}: slang reports {len(errors)} error(s); fix the fixture")
    return comp


def rel(sym, inst_path: str) -> str:
    p = sym.hierarchicalPath
    return p[len(inst_path) + 1:] if p.startswith(inst_path + ".") else p


def param_value(v) -> str:
    text = str(v)
    # str() abbreviates integers with more than 128 active bits ("...e22").
    if "..." in text and isinstance(v.value, pyslang.SVInt):
        text = v.value.toString(pyslang.LiteralBase.Hex, True)
    return text


def bit_width(t) -> int:
    # slang gives unpacked structures 0 bits.
    return int(t.bitstreamWidth if t.isUnpackedStruct else t.bitWidth)


def type_param(t) -> str:
    # verilox writes structures and enums without a name as a vector.
    shape = t.canonicalType
    if t.isAlias:
        return str(t)
    if shape.isStruct or shape.isEnum:
        return f"logic[{bit_width(shape) - 1}:0]"
    return str(t)


def type_info(sym) -> dict:
    t = sym.type
    # slang gives unpacked arrays 0 bits and no signedness, so describe the
    # packed element and list the unpacked dimensions separately.
    dims = []
    elem = t.canonicalType
    while elem.isUnpackedArray:
        if elem.kind != ast.SymbolKind.FixedSizeUnpackedArrayType:
            raise RuntimeError(f"{sym.hierarchicalPath}: unsupported unpacked array type {t}")
        dims.append(int(elem.range.width))
        elem = elem.elementType.canonicalType
    info = {"type": str(t), "width": bit_width(elem), "signed": bool(elem.isSigned)}
    if dims:
        info["unpacked"] = dims
    return info


def describe_instance(inst, instances: list) -> None:
    path = inst.hierarchicalPath
    kind = "interface" if inst.definition.definitionKind == ast.DefinitionKind.Interface else "module"
    rec = {
        "path": path,
        "definition": inst.definition.name,
        "kind": kind,
        "params": {},
        "ports": [],
        "scopes": [],
        "signals": [],
    }
    instances.append(rec)
    walk(inst.body, path, rec, instances)
    rec["ports"].sort(key=lambda p: p["name"])
    rec["signals"].sort(key=lambda s: s["name"])
    rec["scopes"].sort()


def walk_array(array, instances: list) -> None:
    """Instances of an instance array; a multidimensional array nests arrays."""
    for el in array:
        if el.kind == ast.SymbolKind.Instance:
            describe_instance(el, instances)
        elif el.kind == ast.SymbolKind.InstanceArray:
            walk_array(el, instances)


def walk(scope, inst_path: str, rec: dict, instances: list, in_generate: bool = False) -> None:
    K = ast.SymbolKind
    for m in scope:
        k = m.kind
        # Parameters declared in generate blocks, and the localparam slang
        # gives each loop iteration for its genvar, belong to the block, not
        # to the instance.
        if k == K.Parameter:
            if not in_generate:
                rec["params"][m.name] = param_value(m.value)
        elif k == K.TypeParameter:
            if not in_generate:
                rec["params"][m.name] = "type " + type_param(m.targetType.type)
        elif k == K.Port:
            rec["ports"].append({"name": m.name, "direction": DIRECTIONS[m.direction.name]})
        elif k == K.InterfacePort:
            rec["ports"].append({"name": m.name, "direction": "interface"})
        elif k in (K.Variable, K.Net):
            item = {"name": rel(m, inst_path), "kind": "net" if k == K.Net else "var"}
            item.update(type_info(m))
            rec["signals"].append(item)
        elif k == K.Instance:
            describe_instance(m, instances)
        elif k == K.InstanceArray:
            walk_array(m, instances)
        elif k == K.UninstantiatedDef:
            instances.append({
                "path": inst_path + "." + m.name,
                "definition": m.definitionName,
                "kind": "blackbox",
            })
        elif k == K.GenerateBlock:
            if not m.isUninstantiated:
                rec["scopes"].append(rel(m, inst_path))
                walk(m, inst_path, rec, instances, True)
        elif k == K.GenerateBlockArray:
            for blk in m:
                if blk.kind == K.GenerateBlock and not blk.isUninstantiated:
                    rec["scopes"].append(rel(blk, inst_path))
                    walk(blk, inst_path, rec, instances, True)


def reference(path: Path) -> dict:
    h = header(read_utf8(path))
    comp = compile_fixture(path, h)
    instances: list = []
    tops = []
    for top in comp.getRoot().topInstances:
        tops.append(top.name)
        describe_instance(top, instances)
    instances.sort(key=lambda i: i["path"])
    return {
        "schema": SCHEMA_VERSION,
        "fixture": f"elab/{path.stem}",
        "tops": sorted(tops),
        "instances": instances,
    }


def to_text(ref: dict) -> str:
    return json.dumps(ref, indent=2, sort_keys=True) + "\n"


def wanted() -> list:
    out = []
    for p in sorted(FIXTURES.glob("*.*v")):
        if p.suffix not in (".v", ".sv"):
            continue
        h = header(read_utf8(p))
        if h.get("expect", "ok") == "error" or h.get("unexpanded"):
            continue
        out.append(p)
    return out


def main(argv: list) -> int:
    if argv and argv[0] not in ("--check",):
        print(to_text(reference(Path(argv[0]))), end="")
        return 0
    check = bool(argv) and argv[0] == "--check"
    OUT.mkdir(parents=True, exist_ok=True)
    expected = {}
    for p in wanted():
        expected[OUT / f"{p.stem}.json"] = to_text(reference(p))

    problems = []
    for path, text in expected.items():
        if check:
            if not path.exists():
                problems.append(f"missing {path.relative_to(ROOT)}")
            elif read_utf8(path) != text:
                problems.append(f"stale {path.relative_to(ROOT)}")
        else:
            write_utf8(path, text)
    for path in OUT.glob("*.json"):
        if path not in expected:
            if check:
                problems.append(f"orphaned {path.relative_to(ROOT)}")
            else:
                path.unlink()

    if problems:
        print("slang references out of date (run scripts/slang_reference.py):")
        print("  " + "\n  ".join(problems))
        return 1
    verb = "checked" if check else "wrote"
    print(f"{verb} {len(expected)} references (pyslang {pyslang.__version__})")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
