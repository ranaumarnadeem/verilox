#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Proves verilox's RTLIL equal to yosys-slang's reading of the same sources
for a whole design, one instance at a time.

Both netlists keep their hierarchy and instances are paired by name. Each pair
is proven on its own with its child instances cut: a child's outputs become
inputs shared by both sides, its inputs become outputs proven like any other
signal. The proofs of all pairs together cover the design, which has no
combinational loop through instance ports. An instance found on one side only
stays inside its parent and is flattened.

yosys-slang reads with --no-proc, so processes on both sides go through
Yosys's `proc` and resolve don't-cares (`unique` overlaps) the same way. Where
no item of a `unique` or `priority` case matches (LRM 12.5.3), verilox writes
an x default and `proc` takes the last item for yosys-slang's switch; that
default is removed from verilox's side. The preparation has no `wreduce`: it
trims a wire on one side only, and wires of different widths do not pair.
Identical cells of both sides are merged (`opt_merge`), so a wide multiplier
fed the same operands needs no SAT proof.

A pair is "ok" when proven with x modelled, "ok-2state" when proven with x as
a value on both sides and an 8-cycle run from zero finds no output where
yosys-slang's value is 0 or 1 and verilox's differs. Power-up values are not
compared.

Usage: python3 scripts/equiv_hier.py --top T --work DIR [--jobs N] [--limit S]
           [--mem GB] [--slang-opt X] -- <files and options for both tools>
Env:   VERILOX (default target/release/verilox), YOSYS (default yosys),
       SLANG_PLUGIN: yosys-slang's slang.so (default: slang)
"""
import argparse, hashlib, json, os, re, shutil, subprocess, sys, time
from concurrent.futures import ThreadPoolExecutor

PLUG = os.environ.get("SLANG_PLUGIN", "slang")
YOSYS = os.environ.get("YOSYS", "yosys")


class Module:
    def __init__(self, name, attrs, body):
        self.name, self.attrs, self.body = name, attrs, body
        self.ports = {}
        # (type, name, first line, last line, {port: signal})
        self.cells = []
        i = 0
        while i < len(body):
            l = body[i]
            if l.startswith("  wire "):
                t = l.split()
                d = next((x for x in ("input", "output", "inout") if x in t), None)
                if d:
                    w = int(t[t.index("width") + 1]) if "width" in t else 1
                    self.ports[t[-1]] = (d, w)
            elif l.startswith("  cell "):
                _, ty, nm = l.split()[:3]
                j, conns = i + 1, {}
                while body[j] != "  end":
                    if body[j].startswith("    connect "):
                        _, p, sig = body[j].strip().split(" ", 2)
                        conns[p] = sig
                    j += 1
                a = i
                while a > 0 and body[a - 1].startswith("  attribute "):
                    a -= 1
                if not ty.startswith("$"):
                    self.cells.append((ty, nm, a, j, conns))
                i = j
            i += 1


def parse(path):
    mods, attrs, cur = {}, [], None
    for l in open(path):
        l = l.rstrip("\n")
        if cur is None:
            if l.startswith("attribute "):
                attrs.append(l)
            elif l.startswith("module "):
                cur, body = l.split()[1], []
            continue
        if l == "end":
            mods[cur] = Module(cur, attrs, body)
            cur, attrs = None, []
        else:
            body.append(l)
    return mods


X_ASSIGN = re.compile(r"^assign .+ [0-9]+'x+$")


def drop_x_defaults(lines):
    """Removes the all-x default case of full_case switches."""
    out, i, n = [], 0, 0
    drop = set()
    while i < len(lines):
        if lines[i].strip() == "attribute \\full_case 1":
            j = i + 1
            while j < len(lines) and not lines[j].strip().startswith("switch"):
                j += 1
            if j < len(lines):
                ind = len(lines[j]) - len(lines[j].lstrip())
                k, last = j + 1, None
                while k < len(lines) and not (lines[k].strip() == "end" and len(lines[k]) - len(lines[k].lstrip()) == ind):
                    if lines[k].strip().startswith("case") and len(lines[k]) - len(lines[k].lstrip()) == ind + 2:
                        last = k
                    k += 1
                if last is not None and lines[last].strip() == "case":
                    body = [l.strip() for l in lines[last + 1:k]]
                    if body and all(X_ASSIGN.match(b) for b in body):
                        drop.update(range(last, k))
                        n += 1
        i += 1
    return [l for i, l in enumerate(lines) if i not in drop], n


def cut_name(cell, port):
    return "\\" + cell[1:] + "::" + port[1:]


def render(m, new_name, cut, child_ports, rename_types):
    """Module text with the cells in `cut` replaced by ports."""
    drop = set()
    for ty, nm, a, b, _ in m.cells:
        if nm in cut:
            drop.update(range(a, b + 1))
    out = [f"module {new_name}"]
    for i, l in enumerate(m.body):
        if i in drop:
            continue
        if l.startswith("  cell ") and rename_types:
            t = l.split()
            if t[1] in rename_types:
                l = f"  cell {rename_types[t[1]]} {t[2]}"
        out.append(l)
    k = 1000000
    for ty, nm, a, b, conns in m.cells:
        if nm not in cut:
            continue
        for p, (d, w) in child_ports[nm].items():
            k += 1
            n = cut_name(nm, p)
            if d == "output":
                out.append(f"  wire width {w} input {k} {n}")
                if p in conns:
                    out.append(f"  connect {conns[p]} {n}")
            else:
                out.append(f"  wire width {w} output {k} {n}")
                if p in conns:
                    out.append(f"  connect {n} {conns[p]}")
    out.append("end")
    return out


def closure(mods, name, seen):
    if name in seen or name not in mods:
        return
    seen.add(name)
    for ty, *_ in mods[name].cells:
        closure(mods, ty, seen)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--top", required=True)
    ap.add_argument("--work", required=True)
    ap.add_argument("--jobs", type=int, default=4)
    ap.add_argument("--limit", type=int, default=1200)
    ap.add_argument("--slang-opt", default="")
    ap.add_argument("--mem", type=int, default=6, help="memory limit of one proof, in GB")
    ap.add_argument("--verilox", default=os.environ.get("VERILOX", "target/release/verilox"))
    ap.add_argument("--only", default="", help="prove only instances whose path contains this")
    ap.add_argument("--gate-il", default="", help="use this RTLIL instead of running verilox")
    ap.add_argument("--dry", action="store_true", help="pair and count, prove nothing")
    ap.add_argument("args", nargs=argparse.REMAINDER)
    o = ap.parse_args()
    start = time.time()
    args = o.args[1:] if o.args[:1] == ["--"] else o.args
    os.makedirs(o.work, exist_ok=True)
    W = lambda *p: os.path.join(o.work, *p)

    t0 = time.time()
    if o.gate_il:
        shutil.copy(o.gate_il, W("gate.raw.il"))
    else:
        with open(W("gate.raw.il"), "w") as f, open(W("verilox.log"), "w") as e:
            r = subprocess.run([o.verilox, "emit", "--rtlil", "--top", o.top] + args, stdout=f, stderr=e)
        if r.returncode != 0:
            print(f"VERILOX-ERROR exit {r.returncode}, see {W('verilox.log')}")
    tg = time.time() - t0
    with open(W("gate.raw.il")) as f:
        lines, dropped = drop_x_defaults(f.read().split("\n"))
    with open(W("gate.il"), "w") as f:
        f.write("\n".join(lines))
    sargs, i = [], 0
    while i < len(args):
        if args[i] == "-v":
            sargs.append(args[i + 1]); i += 2
        else:
            sargs.append(args[i]); i += 1
    t0 = time.time()
    ys = f"read_slang --keep-hierarchy --no-proc {o.slang_opt} --top {o.top} {' '.join(sargs)}; write_rtlil {W('gold.il')}"
    r = subprocess.run([YOSYS, "-m", PLUG, "-q", "-l", W("gold.log"), "-p", ys], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    ts = time.time() - t0
    if r.returncode != 0:
        print(f"SLANG-ERROR, see {W('gold.log')}"); sys.exit(1)
    gold, gate = parse(W("gold.il")), parse(W("gate.il"))
    top = "\\" + o.top

    # Pair instances by name from the top.
    pairs, unpaired = [], []
    def walk(gm, hm, path):
        hc = {c[1]: c for c in gate[hm].cells}
        gc = {c[1]: c for c in gold[gm].cells}
        cut = {}
        for ty, nm, a, b, conns in gold[gm].cells:
            if nm in hc and ty in gold and hc[nm][0] in gate:
                cut[nm] = (ty, hc[nm][0])
        for nm in set(gc) | set(hc):
            if nm not in cut:
                unpaired.append((path, nm, gc.get(nm, [None])[0], hc.get(nm, [None])[0]))
        pairs.append((path, gm, hm, cut))
        for nm, (gt, ht) in cut.items():
            walk(gt, ht, path + "." + nm[1:])
    walk(top, top, o.top)

    # One proof per distinct (gold body, gate module).
    jobs, order = {}, []
    for path, gm, hm, cut in pairs:
        if o.only and o.only not in path:
            continue
        gports = {nm: gold[gt].ports for nm, (gt, ht) in cut.items()}
        hports = {nm: gate[ht].ports for nm, (gt, ht) in cut.items()}
        bad = [nm for nm in cut if gports[nm] != hports[nm]]
        names = {gt: ht for gt, ht in cut.values()}
        gtext = render(gold[gm], "\\gold", set(cut) - set(bad), gports, None)
        key = hashlib.sha1(("\n".join(l for l in gtext if not l.startswith("  attribute \\src")) + hm + repr(sorted(names.items()))).encode()).hexdigest()[:12]
        if key not in jobs:
            htext = render(gate[hm], "\\gate", set(cut) - set(bad), hports, None)
            extra = []
            for side, mods, text, keepset in (("gold", gold, gtext, [c for c in gold[gm].cells if c[1] not in cut or c[1] in bad]),
                                              ("gate", gate, htext, [c for c in gate[hm].cells if c[1] not in cut or c[1] in bad])):
                need = set()
                for c in keepset:
                    closure(mods, c[0], need)
                ren = {n: "\\" + side + "." + n[1:] for n in need}
                for i, l in enumerate(text):
                    if l.startswith("  cell "):
                        t = l.split()
                        if t[1] in ren:
                            text[i] = f"  cell {ren[t[1]]} {t[2]}"
                for n in sorted(need):
                    extra += render(mods[n], ren[n], set(), {}, ren)
            jobs[key] = dict(key=key, paths=[], gate=hm, text=gtext + htext + extra,
                             bad=bad, kept=len(extra) > 0)
            order.append(key)
        jobs[key]["paths"].append(path)

    def prove(key):
        j = jobs[key]
        d = W("pairs", key)
        os.makedirs(d, exist_ok=True)
        with open(os.path.join(d, "pair.il"), "w") as f:
            f.write("\n".join(j["text"]) + "\n")
        prep = f"""read_rtlil {d}/pair.il
proc
flatten
opt_clean; tribuf -formal
opt_clean; opt -noff -keepdc; opt_clean; memory_collect; opt -noff -keepdc -fast
memory_map; opt; async2sync; opt_clean
equiv_make gold gate equiv
hierarchy -top equiv
equiv_struct
opt_merge -share_all
equiv_struct
"""
        with open(os.path.join(d, "eq.ys"), "w") as f:
            f.write(prep + "equiv_simple -undef -seq 2\nequiv_induct -undef -seq 3\nequiv_status -assert\n")
        with open(os.path.join(d, "eq2.ys"), "w") as f:
            f.write(prep + "equiv_simple -seq 2\nequiv_induct -seq 3\nequiv_status -assert\n")
        with open(os.path.join(d, "bmc.ys"), "w") as f:
            f.write(f"""read_rtlil {d}/pair.il
proc; flatten; opt_clean; tribuf -formal; memory_map; setundef -init -zero; setundef -undriven -zero; opt; async2sync; opt_clean
miter -equiv -flatten -make_outputs -ignore_gold_x gold gate miter
hierarchy -top miter
sat -enable_undef -set-def-inputs -verify -prove trigger 0 -seq 8 -set-init-zero miter
""")
        run = lambda ys, log: subprocess.run(
            f"ulimit -v {o.mem * 1000000}; timeout -k 30 {o.limit} {YOSYS} -q -l {d}/{log} {d}/{ys} > /dev/null 2>&1",
            shell=True).returncode
        t = time.time()
        r = run("eq.ys", "y.log")
        if r == 0:
            st = "ok"
        elif r == 124:
            st = "TIMEOUT"
        else:
            un = 0
            try:
                un = sum(1 for l in open(f"{d}/y.log") if "Unproven $equiv" in l)
            except OSError:
                pass
            st = f"DIFFERS ({un} unproven)" if un else "ERROR"
            if un and run("eq2.ys", "y2.log") == 0 and run("bmc.ys", "b.log") == 0:
                st = "ok-2state"
        el = time.time() - t
        if j["bad"]:
            st += f" PORTS-DIFFER {j['bad']}"
        j.update(status=st, seconds=round(el, 1))
        print(f"{st:24} {el:7.1f}s {j['gate'][1:]:50} {j['paths'][0]}{' +%d' % (len(j['paths']) - 1) if len(j['paths']) > 1 else ''}", flush=True)
        return j

    print(f"verilox {tg:.1f}s, yosys-slang {ts:.1f}s, {dropped} x defaults of unique cases removed, "
          f"{len(pairs)} instances, {len(order)} proofs, {len(unpaired)} unpaired", flush=True)
    for u in unpaired:
        print("UNPAIRED", *u)
    if o.dry:
        return
    big = sorted(order, key=lambda k: -len("\n".join(jobs[k]["text"])))
    with ThreadPoolExecutor(o.jobs) as ex:
        res = list(ex.map(prove, big))
    summary = {}
    for j in res:
        summary[j["status"].split()[0]] = summary.get(j["status"].split()[0], 0) + 1
    count = lambda st: sum(len(j["paths"]) for j in res if j["status"] == st)
    print(f"SUMMARY {o.top}: {summary}; instances ok {count('ok')}, ok-2state {count('ok-2state')}, "
          f"of {sum(len(j['paths']) for j in res)}, {time.time() - start:.0f} s")
    with open(W("result.json"), "w") as f:
        json.dump([{k: v for k, v in j.items() if k != "text"} for j in res], f, indent=1)



if __name__ == "__main__":
    main()
