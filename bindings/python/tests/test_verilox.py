# SPDX-License-Identifier: Apache-2.0
"""The bindings on repository fixtures, one test per stage. Run with the
extension importable as `verilox`: python -m unittest discover tests"""

import ast
import errno
import gc
import inspect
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

    def test_attributes(self):
        d = verilox.compile([fixture("elab/attributes.sv")], top=["top"])
        self.assertEqual(d.signal("top.t").attributes, {"keep": "4"})
        (a,) = d.instance("top").ports
        self.assertEqual(a.attributes, {"pad": "3"})
        u = d.instance("top.u")
        self.assertEqual(u.attributes, {"mark": "1'b1"})
        self.assertEqual(u.module_attributes, {"of_module": '"yes"'})

    def test_paths_lead_back(self):
        d = verilox.compile([fixture("elab/equal_instances.sv")], top=["top"])
        self.assertEqual(len(d.instances()), 7)
        for i in d.instances():
            self.assertEqual(d.instance(i.path).path, i.path)
            for s in i.signals:
                self.assertEqual(d.signal(s.path).path, s.path)
        self.assertEqual(d.signal("top.p1.g[1].t").name, "g[1].t")
        for path in ("top", "top.p1.t", "top.p1.g[1].u", "p1.y", "", "top.p1.y\u00e9"):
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

    def test_connections_of_interface_ports(self):
        text = """
        interface bus; logic v; modport m (output v); modport s (input v); endinterface
        module tx (bus.m b, input d); assign b.v = d; endmodule
        module rx (bus.s b, output q); assign q = b.v; endmodule
        module pair (bus p [2], output [1:0] q);
          rx r0 (p[0], q[0]);
          rx r1 (.b(p[1].s), .q(q[1]));
        endmodule
        module top (input d, output q, output [1:0] r);
          bus x (), y [3:0] ();
          tx t (.b(x), .d);
          rx r (.b(x.s), .q);
          pair u (.p(y[2:1]), .q(r));
        endmodule
        """
        for expand in (True, False):
            d = verilox.compile(texts={"top.sv": text}, top=["top"], expand=expand)
            self.assertFalse(d.has_errors)

            def bound(path):
                c = d.instance(path).connections[0]
                return c.value, c.interfaces, c.modport

            self.assertEqual(bound("top.t"), ("top.x", ["top.x"], None))
            self.assertEqual(bound("top.r"), ("top.x.s", ["top.x"], "s"))
            ys = ["top.y[2]", "top.y[1]"]
            self.assertEqual(bound("top.u"), (", ".join(ys), ys, None))
            pin = d.instance("top.r").connections[1]
            self.assertEqual((pin.value, pin.interfaces, pin.modport), ("top.q", [], None))
        d = verilox.compile(texts={"top.sv": text}, top=["top"])
        inner = d.instance("top.u.r1").connections[0]
        self.assertEqual((inner.value, inner.modport), ("top.y[1].s", "s"))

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
            d = verilox.compile(file_lists=[Path(folder, "a.f")], defines={"W": "4"})
            self.assertEqual(d.signal("top.y").width, 4)
            with self.assertRaises(OSError):
                verilox.compile(file_lists=[Path(folder, "b.f")])

    def test_parameters(self):
        text = "module leaf #(parameter D = 1); endmodule module top #(parameter longint W = 4,"
        text += ' parameter S = "") (output [7:0] y); leaf u (); endmodule'
        given = {"W": 2**40, "S": '"ab"', "u.D": "3 * 4"}
        d = verilox.compile(texts={"t.sv": text}, parameters=given)
        self.assertEqual(d.diagnostics, [])
        self.assertEqual(d.instance("top").parameters["W"], "64'sh10000000000")
        self.assertEqual(d.instance("top").parameters["S"], "16'd24930")
        self.assertEqual(d.instance("top.u").parameters["D"], "12")
        for number in (-1, -(2**31), -(2**32), 2**31):
            d = verilox.compile(texts={"t.sv": text}, parameters={"W": number})
            expected = verilox.compile(texts={"t.sv": text.replace("W = 4", f"W = 64'd{number % 2**64}")})
            self.assertEqual(d.diagnostics, [])
            self.assertEqual(d.instance("top").parameters, expected.instance("top").parameters)
        d = verilox.compile(texts={"t.sv": text}, parameters={"X": 1})
        self.assertEqual([x.code for x in d.diagnostics], ["E-PARAM-UNKNOWN"])
        with self.assertRaises(TypeError):
            verilox.compile(texts={"t.sv": text}, parameters={"W": 1.5})

    def test_library_dirs(self):
        with TemporaryDirectory() as folder:
            Path(folder, "cell_x.vlib").write_text("module cell_x (output y); endmodule")
            text = {"t.v": "module top (output y); cell_x u (y); endmodule"}
            d = verilox.compile(texts=text, library_dirs=[folder])
            self.assertEqual([x.code for x in d.diagnostics if x.severity == "error"], ["E-UNKNOWN-MODULE"])
            d = verilox.compile(texts=text, library_dirs=[folder], library_extensions=[".vlib"])
            self.assertFalse(d.has_errors)
            self.assertEqual(d.instance("top.u").definition, "cell_x")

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
        missing = fixture("does/not/exist.sv")
        with self.assertRaises(FileNotFoundError) as raised:
            verilox.compile([missing])
        error = raised.exception
        self.assertEqual((error.errno, error.filename), (errno.ENOENT, missing))
        with self.assertRaisesRegex(ValueError, "'1999', known are 1364-1995, .* 1800-2023"):
            verilox.compile([fixture("elab/param_override.sv")], keywords="1999")
        with self.assertRaisesRegex(TypeError, "expected a list of paths"):
            verilox.compile(fixture("elab/param_override.sv"))
        with self.assertRaisesRegex(TypeError, "expected a list of strings"):
            verilox.compile([fixture("elab/param_override.sv")], top="top")

    def test_compile_rejects_strings_for_other_sequence_arguments(self):
        path_arguments = ("file_lists", "libraries", "library_dirs", "include_dirs")
        for name in path_arguments:
            with self.subTest(argument=name):
                with self.assertRaisesRegex(TypeError, "expected a list of paths"):
                    verilox.compile(**{name: "top.sv"})
        with self.assertRaisesRegex(TypeError, "expected a list of strings"):
            verilox.compile(library_extensions=".sv")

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
            self.assertEqual((x.path, x.lsb, x.width), ("top.q", 0, d.signal("top.q").width))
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

    def test_registers_have_the_width_they_store(self):
        text = """
        module top (input clk, output reg [7:0] n, input [3:0] d, output reg [3:0] mem [1:0]);
          always @(posedge clk) n <= n + 1;
          always @(posedge clk) begin mem[0] <= d; mem[1][3:2] <= d[1:0]; end
        endmodule
        """
        registers = verilox.compile(texts={"t.sv": text}).dataflow().registers()
        found = {r.signal: (r.path, r.lsb, r.width) for r in registers}
        self.assertEqual(
            found,
            {
                "top.n": ("top.n", 0, 8),
                "top.mem[0]": ("top.mem", 0, 4),
                "top.mem[1][3:2]": ("top.mem", 6, 2),
            },
        )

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
        placed = d.emit_rtlil(src=True).text
        self.assertIn('rtlil_hierarchy.sv:', placed)
        kept = [x for x in placed.splitlines() if "attribute \\src " not in x]
        self.assertEqual(kept, out.text.splitlines())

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
            ] + [(r.next, r.enables) for r in df.registers()]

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

    def test_registers_and_drivers_outlive_their_design(self):
        df = verilox.compile([fixture("dataflow/reg_with_reset.sv")], top=["top"]).dataflow()
        (reg,), (drv,) = df.registers(), df.drivers("top.q")
        del df
        gc.collect()

        def read():
            return reg.clock, reg.edge, reg.enables, reg.next, reg.async_reset, drv.value, drv.reads

        value = "(!top.rst_n ? 4'b0 : (top.en ? top.d : hold))"
        reset = ("!top.rst_n", "4'b0")
        reads = ["top.d", "top.en", "top.rst_n"]
        first = read()
        self.assertEqual(sorted(first[-1]), reads)
        self.assertEqual(first[:-1], ("top.clk", "posedge", ["top.en"], "top.d", reset, value))
        self.assertEqual((reg.other_resets, reg.sync_reset), ([], None))
        self.assertEqual(reg.location, drv.location)
        self.assertEqual(read(), first)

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
        with self.assertRaises(ValueError):
            df.with_constants({"top.s": 1, "top.s[1]": 1})
        with self.assertRaises(KeyError):
            df.with_constants({"top.nope": 1})


STUB = ast.parse(
    (Path(__file__).resolve().parents[1] / "python" / "verilox" / "__init__.pyi").read_text()
)


class Syntax(unittest.TestCase):
    def compile(self, **texts):
        texts = {f"{name}.sv": text for name, text in texts.items()}
        return verilox.compile(texts=texts)

    def test_nodes(self):
        text = "// top\nmodule m #(int N = 2) (input a, output y);\n  not  g (y, a /* in */);\nendmodule\n"
        [root] = self.compile(m=text).syntax()
        self.assertEqual((root.kind, root.parent, str(root.location)), ("SourceFile", None, "m.sv:1:1"))
        module = root.child("ModuleDecl")
        self.assertEqual((module.name, str(module.location), str(module.end)), ("m", "m.sv:2:1", "m.sv:4:10"))
        self.assertIsNone(module.child("FunctionDecl"))
        ports = [p.name for p in module.child("PortList").children]
        self.assertEqual(ports, ["a", "y"])
        gate = next(module.walk("GateInstantiation"))
        self.assertEqual(gate.text, "not g (y, a );")
        self.assertEqual([t.text for t in gate.tokens()], ["not", "g", "(", "y", ",", "a", ")", ";"])
        self.assertEqual(gate.parent, module)
        self.assertEqual(len({gate, *module.children}), len(module.children))
        self.assertNotEqual(gate, module)

    def test_walk(self):
        [root] = self.compile(m="module a; endmodule module b; wire w = 1 + 2; endmodule").syntax()
        self.assertEqual([m.name for m in root.walk("ModuleDecl")], ["a", "b"])
        kinds = [n.kind for n in root.walk("LiteralExpr", "BinaryExpr")]
        self.assertEqual(kinds, ["BinaryExpr", "LiteralExpr", "LiteralExpr"])
        every = list(root.walk())
        self.assertEqual(every[0], root)
        below = [n for m in root.children for n in m.walk()]
        self.assertEqual(every[1:], below)
        for use in (lambda: root.walk("AlwaysBlock"), lambda: root.child("module")):
            with self.assertRaises(ValueError):
                use()

    def test_tokens_have_the_whole_text(self):
        for text in [
            "// c\nmodule m;\n\n`ifdef X\n wire a;\n`endif\n initial $display(\"a\", 8'h f, \\b+ );\nendmodule\n",
            "module m; wire = ; é endmodule )",
            "",
        ]:
            [root] = self.compile(m=text).syntax()
            self.assertEqual("".join(t.text for t in root.tokens(trivia=True)), text)
        [root] = self.compile(m="// c\n`ifdef X\nwire a;\n`endif\nmodule m; initial $stop(1.5, \"s\"); endmodule").syntax()
        kinds = {t.text.strip(): t.kind for t in root.tokens(trivia=True)}
        for text, kind in [("// c", "comment"), ("wire", "inactive"), ("`endif", "directive"),
                           ("module", "keyword"), ("m", "identifier"), ("$stop", "system"),
                           ("(", "symbol"), ("1.5", "number"), ('"s"', "string"), ("", "space")]:
            self.assertEqual(kinds[text], kind, text)

    def test_macros(self):
        text = "`define ONE 1\n`define SUM(x) x + `ONE\nmodule m (input a, output y);\n  assign y = `SUM(a);\nendmodule"
        [root] = self.compile(m=text).syntax()
        [value] = root.walk("BinaryExpr")
        self.assertEqual(value.text, "a + 1")
        a, plus, one = value.tokens()
        self.assertEqual([str(t.location) for t in (a, plus, one)], ["m.sv:4:19", "m.sv:2:18", "m.sv:1:13"])
        for t in (a, plus, one):
            self.assertEqual((t.macro, str(t.macro_location)), ("SUM", "m.sv:4:14"))
        target = next(root.walk("AssignItem")).tokens()[0]
        self.assertEqual((target.macro, target.macro_location), (None, None))
        uses = [t.text for t in root.tokens(trivia=True) if t.kind == "macro"]
        self.assertEqual(uses, ["`SUM", "(", "a", ")", "`ONE"])

    def test_files(self):
        with TemporaryDirectory() as folder:
            Path(folder, "part.svh").write_text("wire w;\n")
            Path(folder, "lib.v").write_text("module cell_x; endmodule\n")
            top = Path(folder, "top.sv")
            top.write_text('module top;\n`include "part.svh"\ncell_x u ();\nendmodule\n')
            design = verilox.compile([top], libraries=[Path(folder, "lib.v")], parameters={"top.N": 1})
            files = [Path(r.location.file).name for r in design.syntax()]
            self.assertEqual(files, ["top.sv", "lib.v"])
            [wire] = design.syntax()[0].walk("NetDecl")
            self.assertEqual((Path(wire.location.file).name, wire.location.line), ("part.svh", 1))

    def test_broken_code_has_a_tree(self):
        design = self.compile(m="module m; assign y = ; wire w; endmodule")
        self.assertTrue(design.has_errors)
        [root] = design.syntax()
        self.assertEqual([n.kind for n in root.walk("NetDecl")], ["NetDecl"])
        for node in root.walk():
            self.assertEqual(node.location.file, "m.sv")
            self.assertGreaterEqual(node.end.column, node.location.column)

    def test_nodes_outlive_their_design(self):
        module = next(self.compile(m="module m; endmodule").syntax()[0].walk("ModuleDecl"))
        gc.collect()
        self.assertEqual(module.text, "module m; endmodule")

    def test_threads_share_a_tree(self):
        design = self.compile(m="module m; wire a; wire b; endmodule")
        with ThreadPoolExecutor(4) as pool:
            trees = list(pool.map(lambda _: list(design.syntax()[0].walk()), range(16)))
        self.assertTrue(all(tree == trees[0] for tree in trees))

    def test_deep_code(self):
        depth = 5000
        chain = "".join(f"if (a == {i}) y = 0; else " for i in range(depth))
        text = f"module m (input int a, output reg y); always @* {chain}y = 1; endmodule"
        [root] = self.compile(m=text).syntax()
        nodes = list(root.walk("IfStmt"))
        self.assertEqual(len(nodes), depth)
        self.assertEqual(nodes[-1].parent, nodes[-2])
        self.assertEqual(nodes[0].tokens()[-1].text, ";")


class Stub(unittest.TestCase):
    def test_docstrings_are_those_of_the_module(self):
        def check(node, name, owner):
            stub = ast.get_docstring(node)
            self.assertTrue(stub, f"{name} has no docstring in the stub")
            found = inspect.getdoc(getattr(owner, node.name))
            self.assertEqual((found or "").split(), stub.split(), name)

        for node in STUB.body:
            if isinstance(node, (ast.FunctionDef, ast.ClassDef)):
                check(node, node.name, verilox)
            if isinstance(node, ast.ClassDef):
                for member in node.body:
                    if not isinstance(member, ast.FunctionDef) or member.name.startswith("_"):
                        continue
                    if not any(isinstance(d, ast.Attribute) for d in member.decorator_list):
                        check(member, f"{node.name}.{member.name}", getattr(verilox, node.name))

    def test_stub_names_exist(self):
        for node in STUB.body:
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
