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
a value on both sides and an N-cycle run from zero (`--bmc-seq`, default 8)
finds no output where yosys-slang's value is 0 or 1 and verilox's differs.
Power-up values are not compared.

Induction fails where some register differs in states that cannot be reached.
With `--engine both` such pairs, and pairs that time out, go to an unbounded
check on a 2-state miter: yosys-abc `dprove` (register correspondence and
induction), then `pdr` if that is undecided. Every x becomes 0 before any
optimization, so x and its negation cannot both read 0. Registers start at
zero, and with `--reset` the reset port is held active in the first cycle, so
the check covers every state reachable from reset. Such a pair is "ok-pdr"
when it is proved and the x-aware N-cycle run from reset agrees.

The equivalence commands step every flip-flop on one global clock, so they do
not see which clock or asynchronous reset drives a register. A structural
check covers that: after `proc; flatten`, every flip-flop, latch and memory
port is keyed by the name of its output, and its clock, reset, enable and
their polarities are compared by net name. A control net with no name on
either side is counted as unchecked.

Usage: python3 scripts/equiv_hier.py --top T --work DIR [--jobs N] [--limit S]
           [--mem GB] [--slang-opt X] [--clocks-only] [--only PATH] [--skip PATH] -- <files and options for both tools>
Env:   VERILOX (default target/release/verilox), YOSYS (default yosys),
       SLANG_PLUGIN: yosys-slang's slang.so (default: slang)
Exit status 1 when a pair is not proven or its clock nets differ.
"""
import argparse, hashlib, json, os, re, shutil, subprocess, sys, time
from concurrent.futures import ThreadPoolExecutor

PLUG = os.environ.get("SLANG_PLUGIN", "slang")
YOSYS = os.environ.get("YOSYS", "yosys")
ABC = os.environ.get("YOSYS_ABC", "yosys-abc")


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


CONTROLS = {"CLK": "CLK_POLARITY", "ARST": "ARST_POLARITY", "SET": "SET_POLARITY",
            "CLR": "CLR_POLARITY", "ALOAD": "ALOAD_POLARITY", "EN": "EN_POLARITY"}


def controls(mod):
    """{output bit name: sorted control description} of a flattened JSON module."""
    names = {}
    for n, net in mod["netnames"].items():
        if net.get("hide_name"):
            continue
        for i, b in enumerate(net["bits"]):
            names.setdefault(b, []).append(n if len(net["bits"]) == 1 else f"{n}[{i}]")
    ports = {b for p in mod["ports"].values() for b in p["bits"]}

    def net(b):
        if isinstance(b, str):
            return "const " + b
        ns = names.get(b)
        if not ns:
            return None
        return ("port " if b in ports else "") + "|".join(sorted(ns))

    out, unchecked = {}, 0
    for c in mod["cells"].values():
        ty, conn, par = c["type"], c["connections"], c["parameters"]
        if ty in ("$memwr_v2", "$memrd_v2"):
            if ty == "$memrd_v2" and not int(str(par.get("CLK_ENABLE", "0")), 2):
                continue
            outs, kind = [f"{ty} {par['MEMID']}"], ty
        elif ty.startswith(("$dff", "$adff", "$sdff", "$aldff", "$dlatch")):
            outs = [n for b in conn["Q"] for n in names.get(b, [])[:1]]
            kind = next(k for k in ("dffsr", "adff", "aldff", "dlatch", "dff") if k in ty)
            if kind == "aldff" and all(isinstance(b, str) for b in conn["AD"]):
                # A constant asynchronous load is an asynchronous reset; the proof compares the value.
                kind, conn = "adff", {("ARST" if p == "ALOAD" else p): v for p, v in conn.items()}
                par = {("ARST_POLARITY" if p == "ALOAD_POLARITY" else p): v for p, v in par.items()}
        else:
            continue
        desc = [kind]
        for p, pol in CONTROLS.items():
            if p in conn and (p != "EN" or kind == "dlatch"):
                for b in conn[p][:1]:
                    n = net(b)
                    if n is None:
                        unchecked += 1
                        n = "unnamed"
                    desc.append(f"{p}={n}/{int(str(par.get(pol, '1')), 2) & 1}")
        for o in outs:
            out.setdefault(o, set()).add(" ".join(desc))
    return out, unchecked


def clock_check(d, run):
    """Differences in clocking between gold and gate, or None when Yosys fails."""
    with open(os.path.join(d, "clk.ys"), "w") as f:
        f.write(f"read_rtlil {d}/pair.il\nproc\nflatten\nopt_clean\nwrite_json {d}/clk.json\n")
    if run("clk.ys", "clk.log") != 0:
        return None
    with open(os.path.join(d, "clk.json")) as f:
        mods = json.load(f)["modules"]
    (g, gu), (h, hu) = controls(mods["gold"]), controls(mods["gate"])
    diffs = [f"{k}: {sorted(g[k])} vs {sorted(h[k])}" for k in sorted(set(g) & set(h)) if g[k] != h[k]]
    with open(os.path.join(d, "clk.txt"), "w") as f:
        f.write(f"compared {len(set(g) & set(h))}, gold only {len(set(g) - set(h))}, "
                f"gate only {len(set(h) - set(g))}, unchecked controls {gu}/{hu}\n")
        f.write("\n".join(diffs) + "\n")
    return diffs


def reset_wrap(lines, port, level):
    """The pair with `port` of gold and gate held at `level` in the first cycle, or None."""
    out, mod, done = [], None, set()
    for l in lines:
        if l.startswith("module "):
            mod = l.split()[1]
        t = l.split()
        if mod in ("\\gold", "\\gate") and l.startswith("  wire ") and "input" in t and t[-1] == "\\" + port and "width" not in t:
            p = "\\" + port
            gate = "$and" if level == "0" else "$or"
            started = p + "__started" if level == "0" else p + "__first"
            out += [l.replace(p, p + "__raw"), f"  wire {p}", "  attribute \\init 1'0", f"  wire {p}__started",
                    f"  cell $ff ${port}__ff", "    parameter \\WIDTH 1", "    connect \\D 1'1",
                    f"    connect \\Q {p}__started", "  end"]
            if level != "0":
                out += [f"  wire {started}", f"  cell $not ${port}__not", "    parameter \\A_SIGNED 0",
                        "    parameter \\A_WIDTH 1", "    parameter \\Y_WIDTH 1",
                        f"    connect \\A {p}__started", f"    connect \\Y {started}", "  end"]
            out += [f"  cell {gate} ${port}__gate", "    parameter \\A_SIGNED 0", "    parameter \\B_SIGNED 0",
                    "    parameter \\A_WIDTH 1", "    parameter \\B_WIDTH 1", "    parameter \\Y_WIDTH 1",
                    f"    connect \\A {p}__raw", f"    connect \\B {started}", f"    connect \\Y {p}", "  end"]
            done.add(mod)
            continue
        out.append(l)
    return out if done == {"\\gold", "\\gate"} else None


def names_path(pattern, path):
    """Whether `path` contains the pattern, or ends with it when a `$` closes it."""
    return path.endswith(pattern[:-1]) if pattern.endswith("$") else pattern in path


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
    ap.add_argument("--only", default="", help="prove only instances whose path contains this; a final $ matches the end")
    ap.add_argument("--skip", action="append", default=[], help="leave out instances, matched as in --only")
    ap.add_argument("--gate-il", default="", help="use this RTLIL instead of running verilox")
    ap.add_argument("--dry", action="store_true", help="pair and count, prove nothing")
    ap.add_argument("--clocks-only", action="store_true", help="run only the clock wiring check")
    ap.add_argument("--engine", choices=("induct", "pdr", "both"), default="induct",
                    help="both: PDR where induction fails or times out")
    ap.add_argument("--reset", default="", help="PORT:LEVEL, the reset held active in the first PDR cycle")
    ap.add_argument("--bmc-seq", type=int, default=8, help="cycles of the x-aware run from zero or reset")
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
    # Newer versions write numbered names unless asked for readable ones.
    usage = subprocess.run([YOSYS, "-p", "help write_rtlil"], capture_output=True, text=True).stdout
    readable = "-readable" if "-readable" in usage else ""
    ys = f"read_slang --keep-hierarchy --no-proc {o.slang_opt} --top {o.top} {' '.join(sargs)}; write_rtlil {readable} {W('gold.il')}"
    r = subprocess.run([YOSYS, "-m", PLUG, "-q", "-l", W("gold.log"), "-p", ys], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    ts = time.time() - t0
    if r.returncode != 0:
        with open(W("gold.log"), errors="replace") as f:
            print("".join(f.readlines()[-20:]))
        print(f"SLANG-ERROR exit {r.returncode}, see {W('gold.log')}"); sys.exit(1)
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
        if (o.only and not names_path(o.only, path)) or any(names_path(x, path) for x in o.skip):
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

    def pdr(d, j, run, before):
        """Unbounded 2-state proof from reset by PDR, then the x-aware N-cycle check."""
        r_il = os.path.join(d, "pair_r.il")
        il, bmc = (r_il, "bmc_r.ys") if os.path.exists(r_il) else (os.path.join(d, "pair.il"), "bmc.ys")
        with open(os.path.join(d, "pdr.ys"), "w") as f:
            f.write(f"""read_rtlil {il}
proc; flatten; opt_clean; tribuf -formal; memory_collect; memory_map
setundef -undriven -zero; setundef -zero; opt -keepdc
async2sync; opt_clean
setundef -init -zero; setundef -undriven -zero
miter -equiv -flatten gold gate miter
hierarchy -top miter
flatten; setundef -zero; opt -fast; opt_clean
techmap; opt -fast -nodffe -nosdff; dffunmap; setundef -zero; aigmap; opt_clean
write_aiger -zinit {d}/m.aig
""")
        if run("pdr.ys", "pdr_y.log") != 0:
            return before + " PDR-ERROR"
        with open(os.path.join(d, "m.aig"), "rb") as f:
            latches = int(f.readline().split()[3])
        abc = lambda cmd: subprocess.run(f"ulimit -v {o.mem * 1000000}; timeout -k 30 {o.limit} {ABC} -c "
                                         f"'read_aiger {d}/m.aig; {cmd}' > {d}/pdr.log 2>&1", shell=True).returncode
        r = abc("dprove")
        out = open(os.path.join(d, "pdr.log")).read()
        decided = "Networks are equivalent" in out or "not equivalent" in out or "was asserted" in out or re.search(r"\b(UN)?SATISFIABLE\b", out)
        if not decided and latches:
            r = abc("fold; pdr")
            out = open(os.path.join(d, "pdr.log")).read()
        if "Networks are equivalent" in out or "Property proved" in out or re.search(r"\bUNSATISFIABLE\b", out):
            rb = run(bmc, "b.log")
            if rb == 0:
                return "ok-pdr"
            if "model found: FAIL" in open(os.path.join(d, "b.log"), errors="replace").read():
                return "DIFFERS (x-aware bmc)"
            return "PDR-PROVED X-BMC-" + ("TIMEOUT" if rb == 124 else f"ERROR rc {rb}")
        if "not equivalent" in out or "was asserted" in out or re.search(r"\bSATISFIABLE\b", out):
            return "DIFFERS (pdr counterexample)"
        return before + (" PDR-TIMEOUT" if r == 124 else " PDR-UNDECIDED")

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
sat -enable_undef -set-def-inputs -verify -prove trigger 0 -seq {o.bmc_seq} -set-init-zero miter
""")
        if o.reset:
            wrapped = reset_wrap(j["text"], *o.reset.split(":"))
            if wrapped:
                with open(os.path.join(d, "pair_r.il"), "w") as f:
                    f.write("\n".join(wrapped) + "\n")
                with open(os.path.join(d, "bmc_r.ys"), "w") as f:
                    f.write(open(os.path.join(d, "bmc.ys")).read().replace("pair.il", "pair_r.il"))
        run = lambda ys, log: subprocess.run(
            f"ulimit -v {o.mem * 1000000}; timeout -k 30 {o.limit} {YOSYS} -q -l {d}/{log} {d}/{ys} > /dev/null 2>&1",
            shell=True).returncode
        t = time.time()
        clk = clock_check(d, run)
        r = 1 if o.clocks_only or o.engine == "pdr" else run("eq.ys", "y.log")
        un = 0
        if o.clocks_only:
            st = "clocks"
        elif o.engine == "pdr":
            st = "-"
        elif r == 0:
            st = "ok"
        elif r == 124:
            st = "TIMEOUT"
        else:
            try:
                un = sum(1 for l in open(f"{d}/y.log") if "Unproven $equiv" in l)
            except OSError:
                pass
            st = f"DIFFERS ({un} unproven)" if un else "ERROR"
            if un and o.engine == "induct" and run("eq2.ys", "y2.log") == 0 and run("bmc.ys", "b.log") == 0:
                st = "ok-2state"
        if r != 0 and not o.clocks_only and o.engine != "induct":
            st = pdr(d, j, run, st)
        el = time.time() - t
        if j["bad"]:
            st += f" PORTS-DIFFER {j['bad']}"
        if clk is None:
            st += " CLOCK-CHECK-ERROR"
        elif clk:
            st += f" CLOCKS-DIFFER ({len(clk)}, see {d}/clk.txt)"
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
    print(f"SUMMARY {o.top}: {summary}; instances ok {count('ok')}, ok-2state {count('ok-2state')}, ok-pdr {count('ok-pdr')}, "
          f"of {sum(len(j['paths']) for j in res)}, {time.time() - start:.0f} s")
    with open(W("result.json"), "w") as f:
        json.dump([{k: v for k, v in j.items() if k != "text"} for j in res], f, indent=1)
    if any(j["status"] not in ("ok", "ok-2state", "ok-pdr", "clocks") for j in res):
        sys.exit(1)



if __name__ == "__main__":
    main()
