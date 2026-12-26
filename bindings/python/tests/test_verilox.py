# SPDX-License-Identifier: Apache-2.0
"""The bindings on repository fixtures, one test per stage. Run with the
extension importable as `verilox`: python -m unittest discover tests"""

import ast
import gc
import json
import unittest
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from tempfile import TemporaryDirectory

import verilox

FIXTURES = Path(__file__).resolve().parents[3] / "tests" / "fixtures"


def fixture(rel):
    return str(FIXTURES / rel)


BUS = """
module top (input [7:0] a, b, input clk, output [7:0] y, output logic [3:0] q, r);
  wire [15:0] bus = {b, a};
  assign y = bus[11:4];
  always_ff @(posedge clk) begin
    q <= bus[7:4];
    r <= q;
  end
endmodule
"""


class Compile(unittest.TestCase):
    def test_hierarchy_and_parameters(self):
        d = verilox.compile([fixture("elab/param_override.sv")])
        self.assertFalse(d.has_errors)
        self.assertEqual(d.tops, ["top"])
        paths = [i.path for i in d.instances()]
        self.assertEqual(paths[0], "top")
        u = d.instance("top.u_named")
        self.assertEqual(u.definition, "leaf")
        self.assertEqual(u.parent, "top")
        self.assertEqual(dict(u.parameters), {"W": "8", "D": "16"})
        self.assertIsNone(d.instance("top.nope"))

    def test_ports_and_signals(self):
        d = verilox.compile([fixture("dataflow/reg_with_reset.sv")], top=["top"])
        top = d.instance("top")
        ports = {p.name: (p.direction, p.width) for p in top.ports}
        self.assertEqual(ports["q"], ("output", 4))
        self.assertEqual(ports["clk"], ("input", 1))
        q = d.signal("top.q")
        self.assertEqual((q.width, q.signed), (4, False))
        with self.assertRaises(KeyError):
            d.signal("top.nope")

    def test_paths_lead_back(self):
        d = verilox.compile([fixture("elab/equal_instances.sv")], top=["top"])
        self.assertEqual(len(d.instances()), 7)
        for i in d.instances():
            self.assertEqual(d.instance(i.path).path, i.path)
            for s in i.signals:
                self.assertEqual(d.signal(s.path).path, s.path)
        self.assertEqual(d.signal("top.p1.g[1].t").name, "g[1].t")
        for path in ("top", "top.p1.t", "top.p1.g[1].u", "p1.y", ""):
            with self.assertRaises(KeyError):
                d.signal(path)

    def test_modules_without_expansion(self):
        src = [fixture("elab/unexpanded_modules.sv")]
        d = verilox.compile(src, top=["top"], expand=False)
        self.assertFalse(d.has_errors)
        self.assertEqual(d.tops, ["top"])
        modules = [i.path for i in d.instances() if i.parent is None]
        self.assertEqual(modules, ["top", "leaf", "pair", "leaf#2"])
        self.assertIsNone(d.instance("top").module)
        u = d.instance("top.u")
        self.assertEqual((u.module, u.children, u.drivers), ("leaf", [], []))
        self.assertEqual(u.signals[-1].path, "top.u.n")
        self.assertEqual(d.signal("top.u.n").width, 8)
        self.assertEqual(dict(u.parameters), {"W": "8"})
        self.assertEqual([(p.name, p.width) for p in u.ports], [("a", 8), ("y", 8)])
        self.assertEqual(d.signal("leaf.n").width, 8)
        self.assertEqual(d.signal("leaf#2.n").width, 4)
        self.assertEqual(d.instance("pair.g[1].u").module, "leaf#2")
        with self.assertRaisesRegex(ValueError, "expand=False"):
            d.dataflow()
        full = verilox.compile(src, top=["top"])
        self.assertEqual(d.emit_elaborated().text, full.emit_elaborated().text)
        self.assertIsNone(full.instance("top.u").module)

    def test_drivers_of_an_instance(self):
        src = [fixture("dataflow/reg_with_reset.sv")]
        for expand in (True, False):
            d = verilox.compile(src, top=["top"], expand=expand)
            [q] = d.instance("top").drivers
            self.assertEqual((q.signal, q.kind, q.origin), ("top.q", "register", "process"))
            self.assertIn("top.d", q.value)
        src = [fixture("elab/unexpanded_modules.sv")]
        d = verilox.compile(src, top=["top"], expand=False)
        drivers = [(x.signal, x.value) for x in d.instance("leaf#2").drivers]
        self.assertEqual(drivers, [("leaf#2.n", "~leaf#2.a"), ("leaf#2.y", "leaf#2.n")])
        full = verilox.compile(src, top=["top"])
        drivers = [(x.signal, x.value) for x in full.instance("top.p1.g[0].u").drivers]
        u = "top.p1.g[0].u"
        self.assertEqual(drivers, [(f"{u}.n", f"~{u}.a"), (f"{u}.y", f"{u}.n")])

    def test_hierarchical_names_without_expansion(self):
        src = [fixture("elab/hierarchical_reference_resolve.sv")]
        d = verilox.compile(src, top=["top"], expand=False)
        values = {x.signal: x.value for x in d.instance("top").drivers}
        self.assertEqual(values["top.y_down"], "top.u.inner")
        self.assertEqual(values["top.y_abs"], "top.u.inner")

    def test_connections(self):
        src = [fixture("elab/unexpanded_modules.sv")]
        for expand in (True, False):
            d = verilox.compile(src, top=["top"], expand=expand)
            pins = [(c.port, c.value) for c in d.instance("top.p1").connections]
            self.assertEqual(pins, [("a", "top.a[7:4]"), ("y", "top.w1")])
        d = verilox.compile([fixture("elab/unconnected_input.sv")])
        open_pins = [
            c.port
            for i in d.instances()
            for c in i.connections
            if c.value is None
        ]
        self.assertTrue(open_pins)

    def test_connections_of_black_boxes(self):
        src = [fixture("elab/netlist_blackbox.v")]
        d = verilox.compile(src, blackbox_unknown=True)
        cells = [i for i in d.instances() if i.kind == "blackbox"]
        self.assertTrue(cells)
        for cell in cells:
            self.assertTrue(all(c.value for c in cell.connections), cell)

    def test_instance_outlives_its_design(self):
        src = [fixture("elab/equal_instances.sv")]
        i = verilox.compile(src).instance("top.p1")
        gc.collect()
        self.assertEqual((i.name, i.definition, i.kind), ("p1", "pair", "module"))
        self.assertEqual(i.parent, "top")
        self.assertEqual(i.children, ["top.p1.g[0].u", "top.p1.g[1].u"])
        self.assertEqual([p.name for p in i.ports], ["a", "y"])
        self.assertEqual(i.signals[-1].path, "top.p1.g[1].t")
        self.assertEqual(repr(i), "<Instance top.p1 (pair)>")

    def test_locations(self):
        src = fixture("dataflow/reg_with_reset.sv")
        d = verilox.compile([src], top=["top"])
        lines = Path(src).read_text().splitlines()
        top = d.instance("top")
        self.assertIn("module top", lines[top.location.line - 1])
        q = d.signal("top.q").location
        self.assertEqual(lines[q.line - 1][q.column - 1 :], "output logic [3:0] q);")
        self.assertEqual(top.ports[-1].location, q)
        self.assertEqual(str(q), f"{q.file}:{q.line}:{q.column}")
        self.assertTrue(q.file.endswith("reg_with_reset.sv"))
        (drv,) = d.dataflow().drivers("top.q")
        self.assertIn("always_ff", "".join(lines[drv.location.line - 1 :]))
        self.assertEqual(d.dataflow().registers()[0].location, drv.location)

    def test_types(self):
        text = """
        package p;
          typedef enum logic [1:0] {IDLE, RUN = 2} state_t;
          typedef struct packed {state_t state; logic signed [3:0] n;} pair_t;
        endpackage
        module top (input p::pair_t [1:0] a [3], input bit b); endmodule
        """
        d = verilox.compile(texts={"types.sv": text})
        self.assertFalse(d.has_errors)
        a = d.signal("top.a").data_type
        self.assertEqual((a.kind, a.width, a.four_state), ("struct", 36, True))
        self.assertEqual((a.packed, a.unpacked), ([(1, 0)], [(0, 2)]))
        state, n = a.members
        self.assertEqual((state.name, state.lsb, n.name, n.lsb), ("state", 4, "n", 0))
        self.assertEqual((state.data_type.kind, state.data_type.name), ("enum", "p::state_t"))
        self.assertEqual(state.data_type.enum_values, {"IDLE": "2'b0", "RUN": "2'b10"})
        self.assertTrue(n.data_type.signed)
        b = d.instance("top").ports[1].data_type
        self.assertEqual((b.kind, b.four_state, str(b)), ("bit", False, "bit"))

    def test_file_lists(self):
        with TemporaryDirectory() as folder:
            Path(folder, "a.v").write_text("module top (output [`W-1:0] y); endmodule")
            Path(folder, "a.f").write_text("+define+W=3\na.v // the design\n")
            d = verilox.compile(file_lists=[Path(folder, "a.f")])
            self.assertEqual(d.signal("top.y").width, 3)
            with self.assertRaises(OSError):
                verilox.compile(file_lists=[Path(folder, "b.f")])

    def test_diagnostics(self):
        d = verilox.compile([fixture("preprocess/error_undefined_macro.sv")])
        self.assertTrue(d.has_errors)
        codes = [x.code for x in d.diagnostics]
        self.assertIn("E-MACRO-UNDEFINED", codes)
        x = d.diagnostics[codes.index("E-MACRO-UNDEFINED")]
        self.assertEqual(x.severity, "error")
        self.assertTrue(x.file.endswith("error_undefined_macro.sv"))
        self.assertGreater(x.line, 0)
        self.assertIn("E-MACRO-UNDEFINED", str(x))

    def test_bad_arguments(self):
        with self.assertRaises(OSError):
            verilox.compile([fixture("does/not/exist.sv")])
        with self.assertRaises(ValueError):
            verilox.compile([fixture("elab/param_override.sv")], keywords="1999")
        with self.assertRaises(TypeError):
            verilox.compile(fixture("elab/param_override.sv"))

    def test_defines(self):
        src = [fixture("preprocess/define_cmdline.sv")]
        self.assertEqual(verilox.compile(src).signal("m.y").width, 8)
        d = verilox.compile(src, defines={"W": "16"})
        self.assertFalse(d.has_errors)
        self.assertEqual(d.signal("m.y").width, 16)

    def test_json_and_text(self):
        d = verilox.compile([fixture("elab/param_override.sv")])
        self.assertEqual(json.loads(d.to_json())["schema"], 1)
        self.assertIn("top", d.to_text())


class Dataflow(unittest.TestCase):
    def test_json_names_directions_like_ports(self):
        d = verilox.compile([fixture("elab/param_override.sv")])
        ports = {i.path: {p.name: p.direction for p in i.ports} for i in d.instances()}
        for i in json.loads(d.to_json())["instances"]:
            self.assertEqual({p["name"]: p["direction"] for p in i["ports"]}, ports[i["path"]])
        d = verilox.compile([fixture("dataflow/reg_with_reset.sv")], top=["top"])
        signals = json.loads(d.dataflow().to_json())["signals"]
        found = {s["port"] for s in signals if "port" in s}
        self.assertEqual(found, {"input", "output"})

    def test_drivers_and_registers(self):
        d = verilox.compile([fixture("dataflow/reg_with_reset.sv")], top=["top"])
        df = d.dataflow()
        (drv,) = df.drivers("top.q")
        self.assertEqual(drv.kind, "register")
        self.assertEqual(drv.value, "(!top.rst_n ? 4'b0 : (top.en ? top.d : hold))")
        (reg,) = df.registers()
        self.assertEqual((reg.signal, reg.clock, reg.edge), ("top.q", "top.clk", "posedge"))
        self.assertEqual(reg.async_reset, ("!top.rst_n", "4'b0"))
        self.assertEqual(reg.enables, ["top.en"])
        self.assertEqual(reg.next, "top.d")
        self.assertEqual(df.diagnostics, [])

    def test_clock_is_a_bit_or_an_expression(self):
        def clocks(name):
            d = verilox.compile([fixture(f"dataflow/{name}.sv")], top=["top"])
            return {r.signal: (r.clock, r.edge) for r in d.dataflow().registers()}

        bits = clocks("clock_bit_select")
        self.assertEqual(bits["top.a"], ("top.ck[0]", "posedge"))
        self.assertEqual(bits["top.b"], ("top.ck[1]", "posedge"))
        self.assertEqual(clocks("clock_expression")["top.gated"][0], "(top.clk & top.en)")
        self.assertEqual(clocks("clock_async_set_reset")["top.unclear"], (None, None))

    def test_driver_ranges_and_reads(self):
        d = verilox.compile([fixture("dataflow/bit_range_drivers.sv")], top=["top"])
        df = d.dataflow()
        drivers = [(x.signal, x.path, x.lsb, x.width, x.reads) for x in df.drivers("top.y")]
        self.assertEqual(
            sorted(drivers),
            [
                ("top.y[3:0]", "top.y", 0, 4, ["top.a"]),
                ("top.y[7:4]", "top.y", 4, 4, ["top.b"]),
            ],
        )

    def test_readers(self):
        d = verilox.compile([fixture("dataflow/hierarchical_cone.sv")], top=["top"])
        df = d.dataflow()
        paths = [s.path for i in d.instances() for s in i.signals]
        for path in paths:
            for x in df.readers(path):
                self.assertIn(path, x.reads)
            for x in df.drivers(path):
                for read in x.reads:
                    self.assertIn(x.path, [r.path for r in df.readers(read)])
        self.assertTrue(df.readers("top.a"))
        self.assertEqual(df.readers("top.y"), [])
        with self.assertRaises(KeyError):
            df.readers("top.nope")

    def test_memory(self):
        d = verilox.compile([fixture("dataflow/memory_inference.sv")], top=["top"])
        (m,) = d.dataflow().memories()
        self.assertEqual(m.signal, "top.mem")
        (w,) = m.writes
        self.assertEqual((w.clock, w.edge, w.enables), ("top.clk", "posedge", ["top.we"]))
        self.assertEqual((w.address, w.data), ("top.waddr", "top.wdata"))
        (r,) = m.reads
        self.assertEqual((r.address, r.target, r.synchronous), ("top.raddr", "top.rdata", False))

    def test_memory_byte_enables(self):
        d = verilox.compile([fixture("dataflow/memory_byte_enable.sv")], top=["top"])
        (m,) = d.dataflow().memories()
        self.assertEqual([(w.lsb, w.width, w.enables) for w in m.writes], [(0, 8, ["top.be[0]"]), (8, 8, ["top.be[1]"])])

    def test_latches(self):
        for name, intended in (("latch_inferred", False), ("always_latch_no_warning", True)):
            d = verilox.compile([fixture(f"dataflow/{name}.sv")], top=["top"])
            (x,) = d.dataflow().latches()
            self.assertEqual((x.signal, x.intended), ("top.q", intended))
            self.assertEqual(x.location, d.dataflow().drivers("top.q")[0].location)

    def test_cones(self):
        d = verilox.compile([fixture("dataflow/hierarchical_cone.sv")], top=["top"])
        df = d.dataflow()
        self.assertEqual(df.fan_in("top.y"), ["top.a", "top.b"])
        self.assertIn("top.y", df.fan_out("top.a"))
        with self.assertRaises(KeyError):
            df.fan_in("top.nope")

    def test_queries_on_bits(self):
        d = verilox.compile(texts={"bus.sv": BUS})
        self.assertFalse(d.has_errors)
        df = d.dataflow()
        self.assertEqual(df.fan_in("top.y"), ["top.a", "top.b"])
        self.assertEqual(df.fan_in("top.y[3:0]"), ["top.a"])
        self.assertEqual(df.fan_in("top.y[4:3]", bits=True), ["top.a[7]", "top.b[0]"])
        self.assertEqual(df.fan_in("top.y[0]", stop=["top.bus"]), ["top.bus"])
        self.assertEqual(df.fan_out("top.a[4]", bits=True), ["top.y[0]", "top.q[0]"])
        self.assertEqual([x.signal for x in df.drivers("top.bus[3]")], ["top.bus"])
        self.assertEqual(df.readers("top.bus[3]"), [])
        self.assertEqual([x.signal for x in df.readers("top.bus[4]")], ["top.y", "top.q"])
        for wrong in ("top.y[8]", "top.y.v", "top.y[", ""):
            with self.assertRaises(KeyError):
                df.fan_in(wrong)

    def test_register_names_lead_back(self):
        d = verilox.compile([fixture("dataflow/fsm_struct_member.sv")], top=["top"])
        df = d.dataflow()
        for r in df.registers():
            self.assertIn(r.signal, [x.signal for x in df.drivers(r.signal)])

    def test_path(self):
        df = verilox.compile(texts={"bus.sv": BUS}).dataflow()
        self.assertEqual([x.signal for x in df.path("top.a", "top.y")], ["top.bus", "top.y"])
        self.assertIsNone(df.path("top.a[7]", "top.y[4]"))
        self.assertIsNone(df.path("top.a", "top.r"))
        steps = df.path("top.a", "top.r", registers=True)
        self.assertEqual([x.signal for x in steps], ["top.bus", "top.q", "top.r"])

    def test_state_machine(self):
        d = verilox.compile([fixture("dataflow/fsm_two_process.sv")], top=["top"])
        (m,) = d.dataflow().state_machines()
        self.assertEqual(m.signal, "top.state")
        self.assertEqual(m.states, ["IDLE", "RUN", "WAIT"])
        self.assertEqual(m.reset, "IDLE")
        t = m.transitions[0]
        self.assertEqual((t.source, t.target, t.when), ("IDLE", "RUN", ["top.start"]))

    def test_exports(self):
        d = verilox.compile([fixture("dataflow/fsm_two_process.sv")], top=["top"])
        df = d.dataflow()
        doc = json.loads(df.to_json())
        self.assertEqual(doc["state_machines"][0]["reset"], "IDLE")
        self.assertIn("-- state machines --", df.to_text())
        self.assertTrue(df.to_dot().startswith("digraph"))


class Emit(unittest.TestCase):
    def test_emit(self):
        d = verilox.compile([fixture("elab/param_override.sv")])
        self.assertIn("module top", d.emit())
        out = d.emit_elaborated()
        self.assertEqual(out.diagnostics, [])
        self.assertIn("module top", out.text)

    def test_elaborated_reports_what_it_cannot_write(self):
        d = verilox.compile([fixture("codegen/emit_error_enum_type_param.sv")], top=["top"])
        self.assertFalse(d.has_errors)
        found = d.emit_elaborated().diagnostics
        self.assertEqual({(x.code, x.severity) for x in found}, {("E-EMIT-UNSUPPORTED", "error")})

    def test_rtlil(self):
        src = [fixture("codegen/rtlil_hierarchy.sv")]
        d = verilox.compile(src, top=["top"])
        self.assertTrue(d.expanded)
        out = d.emit_rtlil()
        self.assertEqual(out.diagnostics, [])
        self.assertIn("module \\top\n", out.text)
        modules = verilox.compile(src, top=["top"], expand=False)
        self.assertFalse(modules.expanded)
        self.assertEqual(modules.emit_rtlil().text, out.text)

    def test_macros_reach_later_files(self):
        src, lib = fixture("elab/macro_across_files.v"), fixture("elab/lib/uses_macro.v")
        for kw in ({"libraries": [lib]}, {}):
            files = [src] if kw else [src, lib]
            d = verilox.compile(files, top=["top"], **kw)
            self.assertFalse(d.has_errors)
            self.assertEqual(d.signal("top.u.y").width, 8)

    def test_rtlil_reports_what_it_cannot_write(self):
        src = [fixture("codegen/rtlil_error_loop.sv")]
        d = verilox.compile(src, top=["top"])
        self.assertFalse(d.has_errors)
        (x,) = d.emit_rtlil().diagnostics
        self.assertEqual((x.code, x.severity), ("E-RTLIL-UNSUPPORTED", "error"))


class Threads(unittest.TestCase):
    def test_designs_compile_in_a_thread_pool(self):
        files = [
            "elab/param_override.sv",
            "dataflow/reg_with_reset.sv",
            "dataflow/fanout_multi_level.sv",
            "dataflow/sync_reset_register.sv",
        ]

        def outputs(rel):
            d = verilox.compile([fixture(rel)])
            return d, d.to_json(), d.emit_rtlil().text, d.dataflow().to_text()

        with ThreadPoolExecutor(4) as pool:
            results = list(pool.map(outputs, files))
        for rel, (d, *texts) in zip(files, results):
            self.assertEqual(texts, list(outputs(rel)[1:]), rel)
            self.assertEqual(d.instances()[0].path, d.tops[0])

    def test_threads_share_one_design(self):
        d = verilox.compile([fixture("dataflow/fanout_multi_level.sv")])
        df = d.dataflow()
        rewriter = verilox.Rewriter(d)
        paths = [s.path for i in d.instances() for s in i.signals]

        def query(_):
            return [
                (d.signal(p).width, df.fan_in(p), df.fan_out(p), len(df.drivers(p)))
                for p in paths
            ]

        with ThreadPoolExecutor(2) as pool:
            pool.submit(rewriter.insert, "top", "wire added;").result()
            first, second = pool.map(query, range(2))
        self.assertEqual(first, second)
        self.assertEqual(first, query(0))
        [(_, text)] = rewriter.finish()
        self.assertIn("wire added;", text)


class Expressions(unittest.TestCase):
    def test_tree(self):
        text = """
        module top (input [7:0] a, b, input [2:0] i, input clk, e,
                    output [7:0] y, output z, output logic [7:0] q);
          assign y = e ? a & b[3:0] : 8'hf0;
          assign z = a[i];
          always_ff @(posedge clk) if (e) q <= {a[3:0], b[7:4]};
        endmodule
        """
        df = verilox.compile(texts={"t.sv": text}).dataflow()
        (y,) = df.drivers("top.y")
        x = y.expr
        self.assertEqual((x.kind, str(x)), ("conditional", y.value))
        cond, then, other = x.operands
        self.assertEqual((cond.kind, cond.path, cond.width), ("signal", "top.e", 1))
        self.assertEqual((then.kind, then.operator, then.width), ("operator", "&", 8))
        self.assertEqual((other.kind, other.value, other.width), ("constant", 0xF0, 8))
        b = then.operands[1]
        self.assertEqual((b.signal, b.lsb, b.width), ("top.b[3:0]", 0, 4))
        (z,) = df.drivers("top.z")
        self.assertEqual((z.expr.kind, z.expr.path), ("element", "top.a"))
        self.assertEqual(z.expr.operands[0].signal, "top.i")
        (q,) = df.registers()
        self.assertEqual((str(q.clock_expr), q.next_expr.kind), ("top.clk", "concat"))
        self.assertEqual([str(e) for e in q.enable_exprs], q.enables)
        self.assertEqual([p.signal for p in q.next_expr.operands], ["top.a[3:0]", "top.b[7:4]"])

    def test_operators_say_how_they_extend(self):
        text = """
        module top (input signed [3:0] a, b, input [3:0] c, output [7:0] x, y, z);
          assign x = a + b, y = a + c, z = {2{c}};
        endmodule
        """
        df = verilox.compile(texts={"t.sv": text}).dataflow()
        x, y, z = (df.drivers(f"top.{n}")[0].expr for n in "xyz")
        self.assertEqual((x.width, x.signed, x.operands[0].width), (8, True, 4))
        self.assertEqual((y.width, y.signed), (8, False))
        self.assertEqual((z.kind, z.operator, z.width, str(z)), ("replicate", "{2{}}", 8, "{2{top.c}}"))

    def test_constants(self):
        text = """
        module leaf (input signed [69:0] a, input [3:0] b, input [79:0] c); endmodule
        module top; localparam signed [69:0] P = -3; leaf u (.a(P), .b(4'b1x0z), .c({80{1'b1}})); endmodule
        """
        d = verilox.compile(texts={"t.sv": text})
        a, b, c = (x.expr for x in d.instance("top.u").connections)
        self.assertEqual((a.value, b.value, c.value), (-3, None, (1 << 80) - 1))

    def test_a_part_that_is_used_often_is_one_key(self):
        text = """
        module top (input [7:0] a, output reg [7:0] y, output [7:0] z);
          integer i;
          always @* begin y = a; for (i = 0; i < 100; i = i + 1) y = (y << 1) ^ (y >> 3); end
          assign z = (a << 1) ^ (a >> 3);
        endmodule
        """
        df = verilox.compile(texts={"t.sv": text}).dataflow()
        self.assertEqual(df.diagnostics, [])
        y, z = (df.drivers(f"top.{n}")[0].expr for n in "yz")
        found = {}

        def value(x, a):
            if x not in found:
                if x.kind == "signal":
                    found[x] = a
                elif x.kind == "constant":
                    found[x] = x.value
                else:
                    left, right = (value(o, a) for o in x.operands)
                    found[x] = {"<<": left << right, ">>": left >> right, "^": left ^ right}[x.operator] & 0xFF
            return found[x]

        expected = 0xA5
        for _ in range(100):
            expected = (expected << 1 ^ expected >> 3) & 0xFF
        self.assertEqual(value(y, 0xA5), expected)
        self.assertLess(len(found), 310)
        self.assertIn(z, found)
        self.assertTrue(str(y).startswith("(let $1 = ((top.a << 1) ^ (top.a >> 3)), $2 = "))
        self.assertNotEqual(z, z.operands[0])
        self.assertNotEqual(z, "z")

    def test_a_register_in_a_flip_flop_module_has_the_net_it_drives(self):
        text = """
        module dff (input clk, input [1:0] d, output reg [1:0] q); always @(posedge clk) q <= d; endmodule
        module top (input clk, go, output reg [1:0] own);
          wire [1:0] state; reg [1:0] next;
          always @* case (state) 0: next = go ? 1 : 0; 1: next = 2; default: next = 0; endcase
          dff ff (.clk(clk), .d(next), .q(state));
          always @(posedge clk) own <= state + 1;
        endmodule
        """
        df = verilox.compile(texts={"t.v": text}).dataflow()
        nets = {r.signal: r.nets for r in df.registers()}
        self.assertEqual(nets, {"top.ff.q": ["top.state"], "top.own": ["top.own"]})
        (machine,) = df.state_machines()
        self.assertEqual((machine.signal, len(machine.states)), ("top.state", 3))

    def test_an_expression_outlives_its_design(self):
        x = verilox.compile(texts={"bus.sv": BUS}).dataflow().drivers("top.y")[0].expr
        gc.collect()
        self.assertEqual(str(x.operands), "[]")
        self.assertEqual(x.signal, "top.bus[11:4]")


class Clocks(unittest.TestCase):
    def test_crossings(self):
        df = verilox.compile([fixture("dataflow/crossing_data.sv")]).dataflow()
        a, b = df.clock_domains()
        self.assertEqual((a.clocks, b.clocks), (["top.ca"], ["top.cb"]))
        self.assertIn("top.slow", a.registers)
        self.assertIn("top.held", b.registers)
        found = {c.target[0]: (c.kind, c.source, c.protection) for c in df.clock_crossings()}
        self.assertEqual(found["top.u_sync.s[0]"], ("data", ["top.req"], "synchronizer"))
        self.assertEqual(found["top.held"], ("data", ["top.a"], "enable"))
        self.assertEqual(found["top.sum"], ("data", ["top.a"], "none"))
        same = [["top.ca", "top.cb"]]
        (both,) = df.clock_domains(same=same)
        self.assertEqual(both.clocks, ["top.ca", "top.cb"])
        self.assertEqual(sorted(both.registers), sorted(a.registers + b.registers))
        self.assertEqual(df.clock_crossings(same=same), [])
        with self.assertRaises(KeyError):
            df.clock_crossings(same=[["top.ca", "top.nope"]])

    def test_scan(self):
        df = verilox.compile([fixture("dataflow/scan_functional.sv")], top=["top"]).dataflow()
        issues = {(i.kind, i.source): i.registers for i in df.test_issues()}
        self.assertEqual(issues[("gated clock", "top.slow")], ["top.u_c.q"])
        self.assertFalse(df.scan_chain("top.so").complete)
        shift = df.with_constants({"top.tm": 1, "top.se": 1})
        self.assertEqual(shift.test_issues(), [])
        chain = shift.scan_chain("top.so")
        self.assertEqual((chain.start, chain.complete), ("top.si", True))
        self.assertEqual(chain.bits, ["top.u_a.q", "top.u_b.q", "top.lock", "top.u_c.q"])

    def test_constant_values(self):
        text = """
        module top (input [69:0] a, input signed [3:0] s, input e, output [69:0] y, output [7:0] z);
          assign y = e ? a : '0, z = s;
        endmodule
        """
        df = verilox.compile(texts={"t.sv": text}).dataflow()
        value = lambda given, name: df.with_constants(given).drivers(name)[0].expr
        self.assertEqual(value({"top.e": 1, "top.a": 1 << 69}, "top.y").value, 1 << 69)
        self.assertEqual(value({"top.e": 0}, "top.y").value, 0)
        self.assertEqual(value({"top.e": 1}, "top.y").signal, "top.a")
        self.assertEqual(value({"top.s": -2}, "top.z").value, 0xFE)
        self.assertEqual(value({"top.s[3]": 0, "top.s[2:0]": 5}, "top.z").value, 5)
        for bad in (16, -9, 1 << 80):
            with self.assertRaises(ValueError):
                df.with_constants({"top.s": bad})
        with self.assertRaises(KeyError):
            df.with_constants({"top.nope": 1})


class Stub(unittest.TestCase):
    def test_stub_names_exist(self):
        stub = ast.parse((Path(__file__).resolve().parents[1] / "python" / "verilox" / "__init__.pyi").read_text())
        for node in stub.body:
            if isinstance(node, ast.FunctionDef):
                self.assertTrue(hasattr(verilox, node.name), node.name)
            if isinstance(node, ast.ClassDef):
                cls = getattr(verilox, node.name)
                for member in node.body:
                    name = getattr(member, "name", None) or getattr(
                        getattr(member, "target", None), "id", None
                    )
                    if name is not None:
                        self.assertTrue(hasattr(cls, name), f"{node.name}.{name}")


if __name__ == "__main__":
    unittest.main()
