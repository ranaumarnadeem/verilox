"""Elaboration references from slang, for differential testing (TESTING.md, L7).

For every elab fixture that is expected to elaborate (not @expect: error),
elaborate it with slang and write a canonical JSON description to
tests/reference/elab/<name>.json:

  - every instance (modules and interfaces): path, definition, kind
  - resolved parameter values
  - ports with directions
  - every net and variable with its type, width and signedness,
    named relative to its instance (generate scopes included)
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

ROOT = Path(__file__).resolve().parent.parent
FIXTURES = ROOT / "tests" / "fixtures" / "elab"
OUT = ROOT / "tests" / "reference" / "elab"
SCHEMA_VERSION = 1

DIRECTIVE = re.compile(r"^\s*//\s*@(\w+)\s*(?::\s*(.*))?$")


def header(src: str) -> dict:
    h = {"define": [], "include": []}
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
        if key in ("define", "include"):
            h[key].append(val)
        else:
            h[key] = val or True
    return h


def compile_fixture(path: Path, h: dict):
    args = ["slang", str(path), "--std=1800-2023"]
    for inc in h["include"]:
        args += ["-I", str(path.parent / inc)]
    for d in h["define"]:
        args += ["-D", d]
    if h.get("top") not in (None, "auto"):
        args += ["--top", h["top"]]
    if h.get("blackbox"):
        args.append("--ignore-unknown-modules")
    drv = Driver()
    drv.addStandardArgs()
    if not (drv.parseCommandLine(" ".join(args)) and drv.processOptions() and drv.parseAllSources()):
        raise RuntimeError(f"{path}: slang could not load the fixture")
    comp = drv.createCompilation()
    errors = [d for d in comp.getAllDiagnostics() if d.isError()]
    if errors:
        raise RuntimeError(f"{path}: slang reports {len(errors)} error(s); fix the fixture")
    return comp


def rel(sym, inst_path: str) -> str:
    p = sym.hierarchicalPath
    return p[len(inst_path) + 1:] if p.startswith(inst_path + ".") else p


def type_info(t) -> dict:
    return {"type": str(t), "width": int(t.bitWidth), "signed": bool(t.isSigned)}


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


def walk(scope, inst_path: str, rec: dict, instances: list) -> None:
    K = ast.SymbolKind
    for m in scope:
        k = m.kind
        if k == K.Parameter:
            rec["params"][m.name] = str(m.value)
        elif k == K.TypeParameter:
            rec["params"][m.name] = "type " + str(m.targetType.type)
        elif k == K.Port:
            rec["ports"].append({"name": m.name, "direction": str(m.direction).split(".")[-1]})
        elif k == K.InterfacePort:
            rec["ports"].append({"name": m.name, "direction": "Interface"})
        elif k in (K.Variable, K.Net):
            item = {"name": rel(m, inst_path), "kind": "net" if k == K.Net else "var"}
            item.update(type_info(m.type))
            rec["signals"].append(item)
        elif k == K.Instance:
            describe_instance(m, instances)
        elif k == K.InstanceArray:
            for el in m:
                if el.kind == K.Instance:
                    describe_instance(el, instances)
        elif k == K.UninstantiatedDef:
            instances.append({
                "path": inst_path + "." + m.name,
                "definition": m.definitionName,
                "kind": "blackbox",
            })
        elif k == K.GenerateBlock:
            if not m.isUninstantiated:
                rec["scopes"].append(rel(m, inst_path))
                walk(m, inst_path, rec, instances)
        elif k == K.GenerateBlockArray:
            for blk in m:
                if blk.kind == K.GenerateBlock and not blk.isUninstantiated:
                    rec["scopes"].append(rel(blk, inst_path))
                    walk(blk, inst_path, rec, instances)


def reference(path: Path) -> dict:
    h = header(path.read_text())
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
        if header(p.read_text()).get("expect", "ok") == "error":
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
            elif path.read_text() != text:
                problems.append(f"stale {path.relative_to(ROOT)}")
        else:
            path.write_text(text)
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
