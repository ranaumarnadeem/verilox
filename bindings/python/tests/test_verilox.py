# SPDX-License-Identifier: Apache-2.0
"""The bindings on repository fixtures, one test per stage. Run with the
extension importable as `verilox`: python -m unittest discover tests"""

import ast
import gc
import json
import unittest
from pathlib import Path

import verilox

FIXTURES = Path(__file__).resolve().parents[3] / "tests" / "fixtures"


def fixture(rel):
    return str(FIXTURES / rel)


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

    def test_cones(self):
        d = verilox.compile([fixture("dataflow/hierarchical_cone.sv")], top=["top"])
        df = d.dataflow()
        self.assertEqual(df.fan_in("top.y"), ["top.a", "top.b"])
        self.assertIn("top.y", df.fan_out("top.a"))
        with self.assertRaises(KeyError):
            df.fan_in("top.nope")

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
        self.assertIn("module", d.emit(elaborated=True))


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
