# SPDX-License-Identifier: Apache-2.0
"""Netlists from Python: reading, editing and what is refused."""

import tempfile
import threading
import unittest
from pathlib import Path

import verilox

DESIGN = """\
module top (input clk, input [1:0] a, output [1:0] q, output z);
  wire [4:7] n;
  half u0 (.a(a[0]), .y(n[7]));
  half u1 (.a(a[1]), .y(n[6]));
  DFF #(.INIT(1'b0)) r0 (.C(clk), .D(n[7]), .Q(q[0]));
  DFF r1 (.C(clk), .D(n[6]), .Q(q[1]));
  (* keep *) nand g (z, n[7], n[6], 1'b1);
  assign n[4:5] = {1'bx, a[0]};
endmodule
module half (input a, output y);
  not i (y, a);
endmodule
module logic_inside (input a, output y);
  assign y = ~a;
endmodule
"""


def netlist(text=DESIGN):
    design = verilox.compile(texts={"top.v": text}, blackbox_unknown=True)
    assert not design.has_errors, design.diagnostics
    return design.netlist()


def names(items):
    return sorted(str(i) for i in items)


class Logic(unittest.TestCase):
    TEXT = """\
module top (input clk, input [1:0] d, output reg q, output [1:0] y);
  wire n;
  INV u (.A(d[0]), .Y(n));
  BUF b[1:0] (.A(d), .Y(y));
  always @(posedge clk) q <= n & d[1];
endmodule
"""

    def test_terminals_and_edits_reach_logic(self):
        top = netlist(self.TEXT).module("top")
        (load,) = top.net("n").loads
        self.assertEqual((load.kind, load.logic, load.assign, load.bit), ("logic", 0, None, 0))
        self.assertEqual(str(load), "logic 0")
        self.assertIsNone(load.instance)
        top.net("n").name = "x"
        self.assertEqual(top.logic, ["always @(posedge clk) q <= x & d[1];"])
        with self.assertRaisesRegex(ValueError, "still connected"):
            top.net("x").remove()

    def test_an_array_of_cells_has_a_range(self):
        top = netlist(self.TEXT).module("top")
        array = top.instance("b")
        self.assertEqual(array.range, (1, 0))
        self.assertIsNone(top.instance("u").range)
        self.assertEqual(names(array.pin("A").bits), ["d[0]", "d[1]"])
        with self.assertRaisesRegex(ValueError, "array of instances"):
            array.cell = "buf"

    def test_a_module_with_a_default_port_is_text(self):
        text = "module top (input logic a = 1'b1, output y); assign y = a; endmodule"
        top = netlist(text).module("top")
        self.assertTrue(top.is_text)
        self.assertIsNone(top.ports[0].net)
        self.assertEqual((top.nets, top.logic), ([], []))
        with self.assertRaisesRegex(ValueError, "held as text"):
            top.add_net("x")


class Reading(unittest.TestCase):
    def test_modules_nets_and_instances(self):
        n = netlist()
        self.assertEqual(sorted(m.name for m in n.modules), ["half", "logic_inside", "top"])
        self.assertEqual({m.name for m in n.tops}, {"top", "logic_inside"})
        inside = n.module("logic_inside")
        self.assertFalse(inside.is_text)
        self.assertEqual(inside.logic, ["assign y = ~a;"])
        self.assertEqual(n.module("top").logic, [])
        self.assertEqual(n.diagnostics, [])
        top = n.module("top")
        self.assertEqual(
            [(p.name, p.direction, p.width) for p in top.ports],
            [("clk", "input", 1), ("a", "input", 2), ("q", "output", 2), ("z", "output", 1)],
        )
        self.assertEqual(top.ports[0].net, top.net("clk"))
        self.assertEqual([i.name for i in top.instances("DFF")], ["r0", "r1"])
        self.assertEqual([i.name for i in top.instances("half")], ["u0", "u1"])
        self.assertEqual([i.cell for i in top.instances("nand")], ["nand"])
        self.assertEqual(len(top.instances()), 5)
        r0 = top.instance("r0")
        self.assertEqual((r0.cell, r0.module, r0.parent), ("DFF", None, top))
        self.assertEqual(r0.parameters, {"INIT": "1'b0"})
        self.assertEqual(top.instance("u0").module, n.module("half"))
        self.assertIn("keep", top.instance("g").attributes)

    def test_bits_count_from_the_lowest(self):
        top = netlist().module("top")
        n = top.net("n")
        self.assertEqual((n.width, len(n)), (4, 4))
        self.assertEqual([str(b) for b in n], ["n[7]", "n[6]", "n[5]", "n[4]"])
        self.assertEqual((n[0].index, n[0].net), (0, n))
        self.assertEqual(n[-1], n[3])
        self.assertEqual(n[1:3], [n[1], n[2]])
        self.assertEqual(n[::-1], list(n)[::-1])
        self.assertEqual(str(top.net("clk")[0]), "clk")
        for index in (4, -5):
            with self.assertRaises(IndexError):
                n[index]

    def test_pins_and_assigns(self):
        top = netlist().module("top")
        n, a = top.net("n"), top.net("a")
        g = top.instance("g")
        self.assertEqual([p.name for p in g.pins], ["0", "1", "2", "3"])
        self.assertEqual(g.pin("0").direction, "output")
        self.assertEqual(g.pin("1").bits, [n[0]])
        self.assertEqual(g.pin("3").bits, ["1"])
        self.assertIsNone(top.instance("r0").pin("D").direction)
        self.assertEqual(top.assigns, [([n[2], n[3]], [a[0], "x"])])

    def test_drivers_and_loads(self):
        n = netlist()
        bit = n.module("top").net("n")[0]
        self.assertEqual(names(bit.drivers), ["u0.y"])
        self.assertEqual(names(bit.loads), ["g.1"])
        self.assertEqual(names(bit.unknown), ["r0.D"])
        n.set_direction("DFF", "D", "input")
        self.assertEqual(names(bit.loads), ["g.1", "r0.D"])
        a = n.module("top").net("a")
        self.assertEqual({t.kind for t in a.drivers}, {"port"})
        self.assertEqual({t.kind for t in a.loads}, {"pin", "assign"})
        (assign,) = [t for t in a.loads if t.kind == "assign"]
        self.assertEqual((assign.assign, assign.bit), (0, 0))
        self.assertEqual((assign.name, assign.instance), (None, None))

    def test_directions_from_a_liberty_file(self):
        n = netlist()
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder, "cells.lib")
            with self.assertRaises(FileNotFoundError) as missing:
                n.read_liberty(path)
            self.assertEqual(missing.exception.filename, str(path))
            path.write_text("library (x) {\n  cell (DFF {\n")
            with self.assertRaisesRegex(ValueError, r"cells\.lib: line 2: expected '\)'"):
                n.read_liberty(path)
            path.write_text(
                "library (x) { cell (DFF) {"
                " pin (C, D) { direction : input; } pin (Q) { direction : output; } } }"
            )
            n.read_liberty(str(path))
        bit = n.module("top").net("n")[0]
        self.assertEqual(names(bit.loads), ["g.1", "r0.D"])
        self.assertEqual(names(n.module("top").net("q")[0].drivers), ["r0.Q"])
        self.assertEqual(bit.unknown, [])

    def test_missing_names(self):
        n = netlist()
        top = n.module("top")
        for look in (
            lambda: n.module("none"),
            lambda: top.net("none"),
            lambda: top.instance("none"),
            lambda: top.instance("g").pin("9"),
        ):
            with self.assertRaisesRegex(KeyError, "no .* in "):
                look()

    def test_a_design_with_errors_has_no_netlist(self):
        design = verilox.compile(texts={"a.v": "module m; assign x_y = zz; endmodule"})
        with self.assertRaisesRegex(ValueError, "the design has errors"):
            design.netlist()

    def test_handles_are_equal_when_they_are_the_same_thing(self):
        n = netlist()
        top = n.module("top")
        self.assertEqual(len({top, n.module("top"), *(m for m in n.tops if m.name == "top")}), 1)
        self.assertEqual(len({top.net("a"), top.net("a"), top.net("q")}), 2)
        self.assertNotEqual(top, n.copy().module("top"))


class Editing(unittest.TestCase):
    def test_cells_nets_and_names(self):
        n = netlist()
        top = n.module("top")
        for r in top.instances("DFF"):
            r.cell = "DFF_X2"
        r0 = top.instance("r0")
        r0.name = "state_0"
        r0.set_parameter("SIZE", 3)
        r0.set_parameter("INIT", None)
        new = top.add_net("spare", 2)
        r0.connect("D", new[1])
        r0.connect("SE", 0)
        r0.connect("BUS", [new, "z", None, 1])
        r0.disconnect("C")
        self.assertEqual(r0.pin("BUS").bits, [new[0], new[1], "z", None, "1"])
        half = n.module("half")
        half.rename_port("a", "in")
        half.name = "inverter"
        self.assertEqual(top.instance("u0").cell, "inverter")
        top.add_assign(new[0], "0")
        top.net("n").name = "state"
        text = n.verilog()
        for line in (
            "  DFF_X2 #(.SIZE(3)) state_0(",
            "    .D(spare[1]),",
            "    .SE(1'b0),",
            "  assign spare[0] = 1'b0;",
            "  inverter u0(\n    .in(a[0]),",
            "  wire [4:7] state;",
        ):
            self.assertIn(line, text)
        self.assertFalse(
            verilox.compile(texts={"out.v": text}, blackbox_unknown=True).has_errors
        )

    def test_a_netlist_from_nothing(self):
        n = verilox.Netlist()
        m = n.add_module("m")
        a, y = m.add_port("a", "input", 2), m.add_port("y", "output")
        g = m.add_instance("and", "g")
        for pin, value in (("0", y), ("1", a[0]), ("2", a[1])):
            g.connect(pin, value)
        self.assertEqual(
            n.verilog(),
            "module m(\n  input [1:0] a,\n  output y\n);\n  and g(y, a[0], a[1]);\nendmodule\n",
        )
        g.remove()
        m.remove_port("y")
        y.remove()
        self.assertEqual([net.name for net in m.nets], ["a"])
        m.remove()
        self.assertEqual(n.modules, [])

    def test_buffers(self):
        n = netlist()
        top = n.module("top")
        before = n.verilog()
        bit = top.net("n")[0]
        buffer = top.add_instance("BUF", "fix")
        with self.assertRaisesRegex(ValueError, "direction of 'r0.D' is not known"):
            bit.insert_buffer(buffer, "A", "Y")
        new = bit.insert_buffer(buffer, "A", "Y", loads=bit.unknown)
        self.assertEqual(new.name, "fix_Y")
        self.assertEqual(top.instance("r0").pin("D").bits, [new[0]])
        self.assertEqual(top.instance("g").pin("1").bits, [bit])
        buffer.remove_buffer("A", "Y")
        self.assertEqual(n.verilog(), before)
        n.set_direction("DFF", "D", "input")
        buffer = top.add_instance("BUF", "fix")
        new = bit.insert_buffer(buffer, "A", "Y")
        self.assertEqual(names(new.unknown), ["fix.Y"])
        self.assertEqual(names(new.loads), ["g.1", "r0.D"])
        with self.assertRaisesRegex(ValueError, "has 4 bits"):
            top.net("n").insert_buffer(buffer, "A", "Y")
        other = top.add_instance("BUF", "other")
        with self.assertRaisesRegex(ValueError, "'g.1' is not on the same net"):
            bit.insert_buffer(other, "A", "Y", loads=new.loads)
        with self.assertRaisesRegex(ValueError, "nothing reads"):
            top.add_net("alone").insert_buffer(other, "A", "Y")

    def test_flatten_and_uniquify(self):
        n = netlist()
        top, half = n.module("top"), n.module("half")
        flat, one = n.copy(), n.copy()
        top.uniquify()
        self.assertEqual([top.instance(u).cell for u in ("u0", "u1")], ["half", "half_1"])
        self.assertEqual(len(n.modules), 4)
        flat_top = flat.module("top")
        flat_top.flatten()
        flat.keep_only([flat_top])
        self.assertEqual([m.name for m in flat.modules], ["top"])
        self.assertEqual({i.name for i in flat_top.instances("not")}, {"u0.i", "u1.i"})
        u1 = one.module("top").instance("u1")
        own = u1.make_unique()
        self.assertNotEqual(own, one.module("half"))
        self.assertEqual(u1.module, own)
        u1.flatten()
        self.assertEqual(one.module("top").instance("u1.i").cell, "not")
        self.assertEqual(half.name, "half")

    def test_what_is_refused_changes_nothing(self):
        n = netlist()
        top, half = n.module("top"), n.module("half")
        u0, g, r0, r1 = (top.instance(name) for name in ("u0", "g", "r0", "r1"))
        other = netlist().module("top")
        before = n.verilog()
        for error, message, edit in (
            (ValueError, "already in use", lambda: top.add_net("a")),
            (ValueError, "already in use", lambda: setattr(u0, "name", "g")),
            (ValueError, "still connected", lambda: top.net("n").remove()),
            (ValueError, "still connected", half.remove),
            (ValueError, "2 bits given for 1", lambda: u0.connect("a", top.net("a"))),
            (ValueError, "only a net can be driven", lambda: g.connect("0", 1)),
            (ValueError, "no port 'C'", lambda: setattr(r1, "cell", "nand")),
            (ValueError, "contain itself", lambda: half.add_instance("top", "x")),
            (ValueError, "not a value", lambda: r0.set_parameter("P", "1)")),
            (ValueError, "another netlist", lambda: u0.connect("a", other.net("clk"))),
            (ValueError, "another netlist", lambda: n.keep_only([other])),
            (ValueError, "another module", lambda: u0.connect("a", half.net("a"))),
            (ValueError, "one bit, 0 or 1", lambda: u0.connect("a", 2)),
            (ValueError, "'input', 'output' or 'inout'", lambda: top.add_port("p", "in")),
            (ValueError, "not an instance of a module", g.flatten),
            (TypeError, "expected a net", lambda: u0.connect("a", "clk")),
            (TypeError, "expected a net", lambda: u0.connect("a", True)),
            (TypeError, "expected a net", lambda: u0.connect("a", 1.5)),
        ):
            with self.subTest(message), self.assertRaisesRegex(error, message):
                edit()
        self.assertEqual(n.verilog(), before)
        g.remove()
        with self.assertRaisesRegex(ValueError, "not in the netlist"):
            g.connect("1", 0)
        self.assertEqual(g.name, "g")

    def test_threads_can_share_a_netlist(self):
        n = netlist()
        top = n.module("top")

        def work(k):
            for i in range(50):
                top.add_instance("BUF", f"b{k}_{i}").connect("A", top.net("clk"))
                n.verilog()

        threads = [threading.Thread(target=work, args=(k,)) for k in range(4)]
        for t in threads:
            t.start()
        for t in threads:
            t.join()
        self.assertEqual(len(top.instances("BUF")), 200)
        self.assertEqual(len(top.net("clk").unknown), 202)


if __name__ == "__main__":
    unittest.main()
